//! Inter-Integrated Circuit bus (I2C), as the master
//!
//! | Driver          | `embedded-hal` traits | Needs                                                              |
//! |-----------------|-----------------------|--------------------------------------------------------------------|
//! | [`I2cBlocking`] | blocking              |                                                                    |
//! | `I2c`           | blocking and async    | the interrupt of the I2C, and one of the `efemb-timdrv-*` features |
//! | `dma::I2c`      | blocking and async    | the same, and two DMA channels                                     |
//!
//! ```rust,ignore
//! use embedded_hal::i2c::I2c as _;
//!
//! // SCL comes first, then SDA
//! let mut i2c = I2cBlocking::new(p.I2c0, &clocks, p.PC11, p.PC10, &i2c::Config::new(i2c::Speed::Fast));
//!
//! let mut register = [0];
//! i2c.write_read(0x40, &[0xE7], &mut register)?;
//! ```
//!
//! # Pull-up resistors
//!
//! Both lines need a pull-up resistor. The ones of the chip are weak (about 40 kOhm): they are only enough for short
//! wires at [`Speed::Standard`], see [`Config::with_pull_ups`].
//!
//! # Limits of the driver
//!
//! - It has to be the only master on the bus. The hardware can't share it reliably (errata I2C_E203).
//! - The addresses have 7 bits, without the read/write bit.
//! - A device can't be read without taking at least one byte ([`Error::EmptyRead`]). An empty write is possible, and tells
//!   whether there is a device at an address.
//!
//! # Errors and cancelled transfers
//!
//! After an error, or if a future is dropped before it's done, a device may still be waiting for the rest of a byte, or hold
//! SDA low. The next transfer frees the bus first, which takes about 40 us, or up to 140 us if a device holds SDA. So does the
//! first transfer of a new driver, since the chip may have been reset in the middle of a transfer.
//!
//! A device never gets a byte which isn't complete: it drops the part which it has received.
//!
//! # DMA
//!
//! `I2c` wakes its task for each byte or two. `I2c::with_dma` turns it into a `dma::I2c`, whose task only wakes up a few
//! times for each operation. The bus isn't faster with it, and operations with less than 8 bytes don't use the DMA. The
//! bus waits while the DMA is busy with other channels: the documentation of `dma::I2c` tells what that means for a read.

mod bulk;
#[cfg(feature = "_efemb")]
pub mod dma;
#[cfg(feature = "_efemb")]
mod efemb;

#[cfg(feature = "_efemb")]
pub use efemb::{I2c, InterruptHandler};
pub use embedded_hal::i2c::NoAcknowledgeSource;

use crate::{
    Registers,
    cmu::{Clocks, PeripheralClock},
    gpio::{Drive, Flex, Pin},
    interrupt,
    pac::i2c::{
        regs::{Ien, Ifs},
        vals::{Bito, Clhr, Clto, Sclloc, Sdaloc, State},
    },
};
use bulk::{Bulk, NoBulk};
use core::{task::Poll, time::Duration};
use cortex_m::asm::delay;
use embassy_hal_internal::Peri;
use embedded_hal::i2c::{ErrorKind, ErrorType, Operation, SevenBitAddress};

pub(crate) trait SealedInstance: Registers<Block = crate::pac::i2c::I2c> {
    /// Number of this I2C
    const INDEX: usize;
    /// DMA request for the next byte to send
    #[cfg(feature = "_efemb")]
    const TX_REQUEST: crate::dma::ChReqSel;
    /// DMA request to take a received byte
    #[cfg(feature = "_efemb")]
    const RX_REQUEST: crate::dma::ChReqSel;
}

/// An I2C peripheral instance usable by the HAL I2C drivers.
#[allow(private_bounds)]
pub trait Instance: SealedInstance {
    /// Interrupt of this I2C instance
    type Interrupt: interrupt::typelevel::Interrupt;
}

/// Implement [`Instance`] for the I2Cs of the chip: singleton, registers, number, interrupt, and TX and RX DMA requests
macro_rules! impl_instances {
    ($($i2c:ident: $regs:ident, $index:literal, $interrupt:ident, $tx:ident, $rx:ident;)+) => {
        $(
            $crate::impl_registers!($i2c: $crate::pac::i2c::I2c = $regs);
            impl $crate::i2c::SealedInstance for $crate::peripherals::$i2c {
                const INDEX: usize = $index;
                #[cfg(feature = "_efemb")]
                const TX_REQUEST: $crate::dma::ChReqSel = $crate::dma::ChReqSel::$tx;
                #[cfg(feature = "_efemb")]
                const RX_REQUEST: $crate::dma::ChReqSel = $crate::dma::ChReqSel::$rx;
            }
            impl $crate::i2c::Instance for $crate::peripherals::$i2c {
                type Interrupt = $crate::interrupt::typelevel::$interrupt;
            }
        )+

        /// Number of I2Cs
        #[cfg(feature = "_efemb")]
        pub(crate) const I2C_COUNT: usize = [$($index),+].len();
    };
}
pub(crate) use impl_instances;

/// Speed mode of the bus, which every device on it has to support
///
/// The bus never gets faster than the maximum of the mode, but can be a bit slower: the driver rounds the divider of the
/// clock, and the edges of the lines take some time. `frequency()` of the driver returns the calculated frequency.
///
/// Each mode needs a minimum frequency of the `HFPERCLK` (RM 15.3.7). If it's slower, the driver uses the next slower mode:
/// for example, [`Speed::FastPlus`] is the same as [`Speed::Fast`] with the default clock of 19 MHz. There is none below
/// [`Speed::Standard`], which the driver uses with any clock.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Speed {
    /// Up to 100 kHz (Standard-mode). The manual asks for an `HFPERCLK` of more than 2 MHz
    #[default]
    Standard,
    /// Up to 400 kHz (Fast-mode), if the `HFPERCLK` is faster than 9 MHz
    Fast,
    /// Up to 1 MHz (Fast-mode Plus), if the `HFPERCLK` is faster than 20 MHz
    FastPlus,
}

/// Division of the `HFPERCLK` for the clock of the bus
#[derive(Debug, Clone, Copy)]
struct Timing {
    /// Number of `HFPERCLK` cycles in a prescaled clock cycle: `DIV + 1`
    prescaler: u32,
    ratio: Clhr,
    /// Number of prescaled clock cycles in a period of SCL: `Nlow + Nhigh`
    period: u32,
}

impl Timing {
    /// Cycles of the `HFPERCLK` which the synchronization of SCL adds to each period (RM 15.3.4)
    const SYNC: u32 = 8;

    /// Fastest timing which `speed` allows for this frequency of the `HFPERCLK`
    fn new(speed: Speed, clock: u32) -> Self {
        // The ratio of `Clhr::Asymmetric` is 6:3, which meets the longer minimum of the low period at the higher speeds
        let (max, ratio, period) = match speed {
            Speed::FastPlus if clock > 20_000_000 => (1_000_000, Clhr::Asymmetric, 9),
            Speed::FastPlus | Speed::Fast if clock > 9_000_000 => (400_000, Clhr::Asymmetric, 9),
            _ => (100_000, Clhr::Standard, 8),
        };
        let prescaler = clock
            .div_ceil(max)
            .saturating_sub(Self::SYNC)
            .div_ceil(period)
            .clamp(1, 512);
        Self {
            prescaler,
            ratio,
            period,
        }
    }

    /// Frequency of SCL
    fn frequency(&self, clock: u32) -> u32 {
        clock / (self.period * self.prescaler + Self::SYNC)
    }
}

/// Configuration of the I2C drivers
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    speed: Speed,
    pull_ups: bool,
    timeout: Duration,
}

impl Default for Config {
    /// [`Speed::Standard`], without the pull-up resistors of the chip, and a timeout of 1 s
    fn default() -> Self {
        Self {
            speed: Speed::Standard,
            pull_ups: false,
            timeout: Duration::from_secs(1),
        }
    }
}

impl Config {
    /// Configuration with the given speed, and the other settings of [`Config::default`]
    pub fn new(speed: Speed) -> Self {
        Self {
            speed,
            ..Self::default()
        }
    }

    /// Set the speed of the bus
    #[must_use]
    pub fn with_speed(mut self, speed: Speed) -> Self {
        self.speed = speed;
        self
    }

    /// Enable or disable the pull-up resistors of the chip
    ///
    /// They are too weak for most buses, which should have their own ones.
    #[must_use]
    pub fn with_pull_ups(mut self, enabled: bool) -> Self {
        self.pull_ups = enabled;
        self
    }

    /// Set how long the bus may stand still, before the transfer fails with [`Error::Timeout`]
    ///
    /// This is not a limit for the whole transfer. A device may hold SCL low while it isn't ready (clock stretching), and
    /// some sensors do so for a whole measurement.
    ///
    /// The time is measured by the I2C, in steps of about 1.3 ms at [`Speed::Standard`], and of less than that at the higher
    /// speeds. The timeout is never shorter than one step, also if it's zero. It can take twice as long, since the driver
    /// doesn't notice each byte.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

#[cfg(feature = "defmt")]
impl defmt::Format for Config {
    fn format(&self, f: defmt::Formatter) {
        defmt::write!(
            f,
            "Config {{ speed: {}, pull_ups: {}, timeout: {} ms }}",
            self.speed,
            self.pull_ups,
            u64::try_from(self.timeout.as_millis()).unwrap_or(u64::MAX)
        )
    }
}

/// I2C errors
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    /// The device didn't acknowledge its address (there is no such device, or it's busy), or a byte which was written to it
    NoAcknowledge(NoAcknowledgeSource),
    /// Something else pulled SDA low while the driver released it
    ArbitrationLoss,
    /// A device holds SCL or SDA low, so the transfer can't start, or there was a START or STOP condition in the middle of a
    /// byte
    Bus,
    /// The bus stood still for longer than [`Config::with_timeout`] during the transfer: a device holds SCL or SDA low
    Timeout,
    /// The address has more than 7 bits. It doesn't include the read/write bit.
    AddressOutOfRange,
    /// Nothing to read. The device would already send its first byte, and prevent the end of the transfer.
    EmptyRead,
    /// The DMA can't access the bytes. This only comes from `dma::I2c`.
    Dma(crate::dma::Error),
    /// The hardware has stored a byte of a read twice, or has dropped a byte of a write. Repeat the transfer.
    ///
    /// A read of `dma::I2c` can end like this if its DMA channel is served late, in the very cycle in which the next byte
    /// arrives (errata I2C_E207): its documentation tells how to avoid that. No case of a dropped byte is known.
    Overrun,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::NoAcknowledge(NoAcknowledgeSource::Address) => "address not acknowledged",
            Self::NoAcknowledge(NoAcknowledgeSource::Data) => "data not acknowledged",
            Self::NoAcknowledge(NoAcknowledgeSource::Unknown) => "not acknowledged",
            Self::ArbitrationLoss => "arbitration lost",
            Self::Bus => "bus error",
            Self::Timeout => "timeout",
            Self::AddressOutOfRange => "address out of range",
            Self::EmptyRead => "empty read",
            Self::Dma(_) => "DMA error",
            Self::Overrun => "byte stored twice or dropped",
        })
    }
}

impl core::error::Error for Error {}

impl embedded_hal::i2c::Error for Error {
    fn kind(&self) -> ErrorKind {
        match *self {
            Self::NoAcknowledge(source) => ErrorKind::NoAcknowledge(source),
            Self::ArbitrationLoss => ErrorKind::ArbitrationLoss,
            Self::Bus => ErrorKind::Bus,
            Self::Overrun => ErrorKind::Overrun,
            Self::Timeout | Self::AddressOutOfRange | Self::EmptyRead | Self::Dma(_) => {
                ErrorKind::Other
            }
        }
    }
}

/// Blocking I2C master
///
/// Use it with the trait [`embedded_hal::i2c::I2c`], see the [module documentation](self).
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct I2cBlocking<'d, T: Instance> {
    low_level: LowLevel<'d, T>,
}

impl<'d, T: Instance> I2cBlocking<'d, T> {
    /// New blocking I2C master
    ///
    /// The I2C is clocked by the `HFPERCLK`, whose frequency must not change afterwards. Dropping the driver disconnects the
    /// pins.
    pub fn new(
        peri: Peri<'d, T>,
        clocks: &Clocks,
        scl: Peri<'d, impl SclPin<T>>,
        sda: Peri<'d, impl SdaPin<T>>,
        config: &Config,
    ) -> Self {
        Self {
            low_level: LowLevel::new(peri, clocks, scl, sda, config),
        }
    }

    /// Change the configuration
    pub fn set_config(&mut self, config: &Config) {
        self.low_level.set_config(config);
    }

    /// Frequency of SCL in Hz, without the time which its edges take
    pub fn frequency(&self) -> u32 {
        self.low_level.frequency
    }
}

impl<T: Instance> ErrorType for I2cBlocking<'_, T> {
    type Error = Error;
}

impl<T: Instance> embedded_hal::i2c::I2c for I2cBlocking<'_, T> {
    fn transaction(
        &mut self,
        address: SevenBitAddress,
        operations: &mut [Operation<'_>],
    ) -> Result<(), Self::Error> {
        self.low_level.transaction_blocking(address, operations)
    }
}

/// What the I2C drivers have in common
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
struct LowLevel<'d, T: Instance> {
    peri: Peri<'d, T>,
    scl: Flex<'d>,
    sda: Flex<'d>,
    /// Frequency of the `HFPERCLK`, in Hz
    clock: u32,
    /// Core clock cycles in half a period of SCL, when the driver generates it itself
    half_period: u32,
    /// Frequency of SCL, in Hz
    frequency: u32,
    /// [`Config::with_timeout`], in prescaled clock cycles
    timeout: u32,
    /// The I2C is enabled, and the last transfer has ended with a STOP condition
    ready: bool,
}

impl<'d, T: Instance> LowLevel<'d, T> {
    fn new(
        peri: Peri<'d, T>,
        clocks: &Clocks,
        scl: Peri<'d, impl SclPin<T>>,
        sda: Peri<'d, impl SdaPin<T>>,
        config: &Config,
    ) -> Self {
        PeripheralClock::I2c(T::INDEX).enable();

        // Read the routing locations before erasing the pins, since the location traits are only implemented for the pin
        // singletons
        let (scl_loc, sda_loc) = (scl.loc(), sda.loc());
        let mut instance = Self {
            peri,
            scl: Flex::new(scl),
            sda: Flex::new(sda),
            clock: clocks.hf_per_clk(),
            // The minimum of the slowest mode is 4.7 us
            half_period: clocks.hf_core_clk() / 200_000,
            frequency: 0,
            timeout: 0,
            ready: false,
        };
        instance.disable();
        instance.peri.regs().routeloc0().write(|w| {
            w.set_sclloc(Sclloc::from_bits(scl_loc));
            w.set_sdaloc(Sdaloc::from_bits(sda_loc));
        });
        instance.set_config(config);
        instance
    }

    fn set_config(&mut self, config: &Config) {
        self.disable();

        let timing = Timing::new(config.speed, self.clock);
        self.frequency = timing.frequency(self.clock);
        // Prescaled clock cycles per second
        let rate = self.clock / timing.prescaler;
        self.timeout = u32::try_from(config.timeout.as_secs())
            .unwrap_or(u32::MAX)
            .saturating_mul(rate)
            .saturating_add(
                (u64::from(config.timeout.subsec_micros()) * u64::from(rate) / 1_000_000) as u32,
            )
            // Not 0, with which a transfer would be over before the I2C has measured any time
            .max(1);

        let p = self.peri.regs();
        p.clkdiv()
            .write(|w| w.set_div((timing.prescaler - 1) as u16));
        p.ctrl().write(|w| {
            w.set_clhr(timing.ratio);
            // These only set the flags which `Transaction::count_timeouts` adds up
            w.set_clto(Clto::_1024pcc);
            w.set_bito(Bito::_160pcc);
        });

        // Release the lines before they are connected
        for pin in [&mut self.scl, &mut self.sda] {
            pin.set_high();
            pin.set_as_output_open_drain(Drive::Primary, config.pull_ups, true);
        }
    }

    /// Stop the I2C, and release the lines
    fn disable(&mut self) {
        self.ready = false;
        let p = self.peri.regs();
        p.ien().write(|_| {});
        p.cmd().write(|w| {
            w.set_clearpc(true);
            w.set_cleartx(true);
        });
        // This also ends a transfer which is underway. The command `ABORT` can hang (errata I2C_E201)
        p.ctrl().modify(|w| w.set_en(false));
    }

    /// Free the bus, and enable the I2C
    fn enable(&mut self) {
        self.disable();

        let p = self.peri.regs();
        // The GPIO controls the lines meanwhile
        p.routepen().write(|_| {});
        self.free_bus();
        p.routepen().write(|w| {
            w.set_sclpen(true);
            w.set_sdapen(true);
        });

        p.ctrl().modify(|w| w.set_en(true));
        // The buffers and the pending commands can outlive the time when the I2C is disabled
        p.cmd().write(|w| {
            w.set_clearpc(true);
            w.set_cleartx(true);
        });
        for _ in 0..RX_CAPACITY {
            p.rxdata().read();
        }
        // The I2C assumes that the bus is busy (RM 15.3.7.4)
        p.cmd().write(|w| w.set_abort(true));
    }

    /// Make every device wait for the next transfer
    ///
    /// This does nothing while a device holds SCL low.
    fn free_bus(&mut self) {
        if !self.stop_devices() {
            return;
        }
        // A device which was sending can put one more bit on the bus in the next low period of SCL (seen with the Si7021). It
        // would collide with the next address.
        self.pulse();
        self.stop_devices();
    }

    /// Generate a START and a STOP condition, as soon as no device holds SDA low
    ///
    /// Without a clock pulse in between, a device which was receiving a byte drops it, while more pulses could complete it.
    ///
    /// A device which was sending a byte releases SDA after a few clock pulses, at the latest for the acknowledge bit.
    ///
    /// `false` if that isn't possible, since a device holds a line low.
    fn stop_devices(&mut self) -> bool {
        for _ in 0..=9 {
            // The edges are slow with the pull-up resistors of the chip
            for _ in 0..10 {
                delay(self.half_period);
                if self.scl.is_high() {
                    break;
                }
            }
            if self.scl.is_low() {
                return false;
            }
            if self.sda.is_high() {
                self.sda.set_low();
                delay(self.half_period);
                self.sda.set_high();
                delay(self.half_period);
                return true;
            }
            self.pulse();
        }
        false
    }

    /// Generate a low period of SCL
    fn pulse(&mut self) {
        self.scl.set_low();
        delay(self.half_period);
        self.scl.set_high();
    }

    /// Whether nothing holds the lines low
    fn is_free(&self) -> bool {
        self.scl.is_high() && self.sda.is_high()
    }

    fn transaction_blocking(
        &mut self,
        address: SevenBitAddress,
        operations: &mut [Operation<'_>],
    ) -> Result<(), Error> {
        let mut transaction = Transaction::start(self, NoBulk, address, operations)?;
        loop {
            if let Poll::Ready(result) = transaction.poll() {
                return result;
            }
        }
    }
}

impl<T: Instance> Drop for LowLevel<'_, T> {
    fn drop(&mut self) {
        self.disable();
        // While they are still connected to the I2C, which has released them, so that they don't glitch to the output level
        // of the GPIO
        self.scl.set_as_disconnected();
        self.sda.set_as_disconnected();
        let p = self.peri.regs();
        p.routepen().write(|_| {});
        PeripheralClock::I2c(T::INDEX).disable();
    }
}

/// Number of bytes which fit in the RX buffer and its shift register (RM 15.3.6.2)
const RX_CAPACITY: usize = 3;
/// Number of bytes which fit in the TX buffer (RM 15.3.6.1)
const TX_CAPACITY: usize = 2;

/// Direction of an operation
#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Write,
    Read,
}

impl Direction {
    fn of(operation: &Operation<'_>) -> Self {
        match operation {
            Operation::Write(_) => Self::Write,
            Operation::Read(_) => Self::Read,
        }
    }
}

/// What the bus is doing
#[derive(Clone, Copy)]
enum Phase {
    /// Sending the address or the bytes of the current operations, which have the same direction
    Transfer(Direction),
    /// Sending the STOP condition, after which this is the result
    Stop(Result<(), Error>),
    /// Nothing
    Done,
}

/// Result of [`Transaction::step`]
enum Step {
    /// The transfer has moved on, and may be ready for the next step
    Moved,
    /// The bus isn't ready for the next step
    Waiting,
    /// The transfer is complete
    Done(Result<(), Error>),
}

/// A transfer: a START condition, the operations, and a STOP condition
///
/// If it's dropped before it's done, it leaves the driver in a state in which the next one frees the bus.
struct Transaction<'t, 'd, 'o, T: Instance, B: Bulk> {
    bus: &'t mut LowLevel<'d, T>,
    bulk: B,
    address: SevenBitAddress,
    operations: &'t mut [Operation<'o>],
    /// The current operation
    index: usize,
    /// The next byte of the current operation, after the ones which `bulk` moves
    position: usize,
    phase: Phase,
    /// How long the bus may still stand still, in prescaled clock cycles
    remaining: u32,
}

impl<'t, 'd, 'o, T: Instance, B: Bulk> Transaction<'t, 'd, 'o, T, B> {
    fn start(
        bus: &'t mut LowLevel<'d, T>,
        bulk: B,
        address: SevenBitAddress,
        operations: &'t mut [Operation<'o>],
    ) -> Result<Self, Error> {
        if address > 0x7F {
            return Err(Error::AddressOutOfRange);
        }
        // Adjacent operations with the same direction are a single one on the bus
        if operations
            .chunk_by(|a, b| Direction::of(a) == Direction::of(b))
            .any(|chunk| {
                chunk.iter().all(
                    |operation| matches!(operation, Operation::Read(bytes) if bytes.is_empty()),
                )
            })
        {
            return Err(Error::EmptyRead);
        }

        let mut transaction = Self {
            remaining: bus.timeout,
            bus,
            bulk,
            address,
            operations,
            index: 0,
            position: 0,
            phase: Phase::Done,
        };
        let Some(direction) = transaction.operations.first().map(Direction::of) else {
            return Ok(transaction);
        };

        if !(transaction.bus.ready && transaction.bus.is_free()) {
            transaction.bus.enable();
            if !transaction.bus.is_free() {
                transaction.bus.disable();
                return Err(Error::Bus);
            }
        }
        transaction.bus.ready = false;
        transaction.bus.peri.regs().ifc().write_value(Ifs(u32::MAX));
        transaction.start_condition(direction, false);
        Ok(transaction)
    }

    /// Send a START condition, and the address
    ///
    /// If the last byte was received, `nack` tells the device that it was the last one.
    fn start_condition(&mut self, direction: Direction, nack: bool) {
        self.phase = Phase::Transfer(direction);
        let p = self.bus.peri.regs();
        if direction == Direction::Read && self.start_bulk(direction) {
            p.ctrl().modify(|w| w.set_autoack(true));
        }
        // The command has to come first: the address would be sent as data otherwise
        p.cmd().write(|w| {
            w.set_nack(nack);
            w.set_start(true);
        });
        p.txdata()
            .write(|w| w.set_txdata(self.address << 1 | u8::from(direction == Direction::Read)));
        // After the address, which comes first
        if direction == Direction::Write {
            self.start_bulk(direction);
        }
    }

    /// Have the next bytes moved without the CPU. `false` if they are too few.
    fn start_bulk(&mut self, direction: Direction) -> bool {
        if !self.next_byte(direction) {
            return false;
        }
        let regs = self.bus.peri.regs();
        let count = match self.operations.get_mut(self.index) {
            Some(Operation::Write(bytes)) => bytes
                .get(self.position..)
                .map_or(0, |bytes| self.bulk.write(regs, bytes)),
            Some(Operation::Read(bytes)) => bytes
                .get_mut(self.position..)
                .map_or(0, |bytes| self.bulk.read(regs, bytes)),
            None => 0,
        };
        self.position += count;
        count > 0
    }

    /// The CPU takes over again, after an error
    fn stop_bulk(&mut self) {
        self.bulk.stop();
        self.bus.peri.regs().ctrl().modify(|w| w.set_autoack(false));
    }

    /// Send a STOP condition, see [`Self::start_condition`] for `nack`
    fn stop_condition(&mut self, result: Result<(), Error>, nack: bool) {
        let p = self.bus.peri.regs();
        if result.is_err() {
            self.stop_bulk();
        }
        p.cmd().write(|w| {
            w.set_nack(nack);
            w.set_stop(true);
            // The bytes which the device hasn't acknowledged
            w.set_cleartx(result.is_err());
        });
        self.phase = Phase::Stop(result);
    }

    /// Start the next part of the transfer, after all the bytes with the same direction
    fn next_part(&mut self, nack: bool) {
        match self.operations.get(self.index).map(Direction::of) {
            Some(direction) => self.start_condition(direction, nack),
            None => self.stop_condition(Ok(()), nack),
        }
    }

    /// Go to the next byte with the given direction, skipping the operations which are complete
    ///
    /// `false` if there is none before the next part of the transfer.
    fn next_byte(&mut self, direction: Direction) -> bool {
        while let Some(operation) = self.operations.get(self.index) {
            let length = match operation {
                Operation::Write(bytes) => bytes.len(),
                Operation::Read(bytes) => bytes.len(),
            };
            if Direction::of(operation) != direction {
                return false;
            }
            if self.position < length {
                return true;
            }
            self.index += 1;
            self.position = 0;
        }
        false
    }

    /// Do whatever the bus is ready for, until the transfer is complete or has to wait
    ///
    /// It then waits for one of [`Self::interrupts`].
    fn poll(&mut self) -> Poll<Result<(), Error>> {
        loop {
            match self.step() {
                Ok(Step::Moved) => {
                    self.remaining = self.bus.timeout;
                    self.bus.peri.regs().ifc().write(|w| {
                        w.set_clto(true);
                        w.set_bito(true);
                    });
                }
                // Only now, since the time can also be over while other code keeps the driver from moving on
                Ok(Step::Waiting) if !self.is_timed_out() => return Poll::Pending,
                Ok(Step::Waiting) => return self.end(Err(Error::Timeout)),
                Ok(Step::Done(result)) => return self.end(result),
                Err(error) => return self.end(Err(error)),
            }
        }
    }

    /// The transfer is over, with this result
    fn end(&mut self, result: Result<(), Error>) -> Poll<Result<(), Error>> {
        self.phase = Phase::Done;
        Poll::Ready(result)
    }

    /// Interrupts which tell that [`Self::poll`] can do something again
    #[cfg_attr(not(feature = "_efemb"), expect(dead_code))]
    fn interrupts(&mut self) -> Ien {
        let is_busy = matches!(self.bulk.is_busy(), Ok(true));
        let mut ien = Ien(0);
        ien.set_arblost(true);
        ien.set_buserr(true);
        ien.set_clerr(true);
        ien.set_clto(true);
        ien.set_bito(true);
        match self.phase {
            Phase::Transfer(direction) => {
                ien.set_sstop(true);
                // Not while the DMA moves the bytes. The I2C then only holds the bus for a device which doesn't acknowledge,
                // which has its own flag, or for a DMA channel which is served late. `BUSHOLD` is set again at once as long
                // as the bus is held, so the task would be polled without a pause until the channel is served. The DMA
                // wakes the task when it's done.
                ien.set_bushold(!is_busy);
                ien.set_nack(is_busy);
                if direction == Direction::Write {
                    ien.set_txbl(!is_busy && self.next_byte(direction));
                }
            }
            Phase::Stop(_) | Phase::Done => ien.set_mstop(true),
        }
        ien
    }

    fn step(&mut self) -> Result<Step, Error> {
        // Nothing was started, so the flags are the ones of an earlier transfer
        if matches!(self.phase, Phase::Done) {
            return Ok(Step::Done(Ok(())));
        }

        // Ask the DMA before reading the registers of the I2C, which are then never older than its answer. A channel which is
        // served late can move its last bytes at any moment. Registers from before that moment, together with a DMA which has
        // nothing left, would look like the end of a write whose last bytes are still on their way, or like a byte to read which
        // the DMA has already taken. `TXC` and `RXDATAV` change with the access to the buffer itself, and `STATE` one access
        // later (measured with peripheral clocks of 1/1 to 1/16 of the core clock), so it isn't the first register here.
        let is_busy = self.bulk.is_busy();

        let p = self.bus.peri.regs();
        // Clear this flag before looking at the state which it announces, so that no change gets lost
        p.ifc().write(|w| w.set_bushold(true));
        let flags = p.if_().read();
        let state = p.state().read();
        let status = p.status().read();

        if flags.arblost() {
            return Err(Error::ArbitrationLoss);
        }
        // `CLERR`: SCL went low in the middle of a START or STOP condition
        if flags.buserr() || flags.clerr() {
            return Err(Error::Bus);
        }
        // The RX buffer was read while it was empty. The driver only reads a byte which is there, so it was the DMA: it has
        // read in the cycle in which a byte arrived, and then the byte before once more, which it has stored too (errata
        // I2C_E207). Its other bytes are one place too far, and the device has sent one byte less than the caller gets.
        if flags.rxuf() {
            return Err(Error::Overrun);
        }
        // A byte was written to the TX buffer while it was full, and is lost. The driver only writes to an empty buffer, and
        // the DMA only when both of its places are free, so nothing is known to cause this. A DMA which also wrote when one
        // place was free did, with a peripheral clock of a third of the core clock, and the write looked fine.
        if flags.txof() {
            return Err(Error::Overrun);
        }
        self.count_timeouts(flags.clto(), flags.bito());

        let direction = match self.phase {
            // While the I2C receives, a STOP condition in the middle of a byte doesn't set `BUSERR`. The I2C goes idle, which
            // also stops the timeouts.
            Phase::Transfer(_) if flags.sstop() => return Err(Error::Bus),
            Phase::Transfer(direction) => direction,
            Phase::Stop(result) if flags.mstop() => {
                self.bus.ready = true;
                return Ok(Step::Done(result));
            }
            Phase::Stop(_) => return Ok(Step::Waiting),
            Phase::Done => return Ok(Step::Done(Ok(()))),
        };

        // The I2C holds the bus until the next command or byte, and only then is the state valid (RM 15.3.8)
        let hold = state.bushold();
        if hold && state.nacked() {
            let source = match state.state() {
                State::Addrack => NoAcknowledgeSource::Address,
                _ => NoAcknowledgeSource::Data,
            };
            self.stop_condition(Err(Error::NoAcknowledge(source)), false);
            return Ok(Step::Moved);
        }

        let is_busy = is_busy?;
        match direction {
            Direction::Write => {
                if is_busy {
                    return Ok(Step::Waiting);
                } else if self.next_byte(direction) {
                    // The TX buffer is empty (`TXBIL` is 0). Fill it, although the device may still not acknowledge the byte
                    // before: the I2C keeps the next ones back then.
                    if !status.txbl() {
                        return Ok(Step::Waiting);
                    }
                    if self.start_bulk(direction) {
                        return Ok(Step::Moved);
                    }
                    for _ in 0..TX_CAPACITY {
                        if !self.next_byte(direction) {
                            break;
                        }
                        if let Some(Operation::Write(bytes)) = self.operations.get(self.index)
                            && let Some(&byte) = bytes.get(self.position)
                        {
                            p.txdata().write(|w| w.set_txdata(byte));
                        }
                        self.position += 1;
                    }
                } else {
                    // `TXC` is cleared by each byte, and tells that `hold` comes from the last one
                    if !(status.txc() && hold) {
                        return Ok(Step::Waiting);
                    }
                    self.next_part(false);
                }
            }
            Direction::Read => {
                // Only the DMA reads the RX buffer until it's done: a read of the CPU in between would take one of its bytes
                if is_busy {
                    return Ok(Step::Waiting);
                }
                // Reading the RX buffer at the wrong moment makes it full and empty at the same time, until it's read once
                // more (errata I2C_E207). That read finds no byte, hence the flag.
                if status.rxfull() && !status.rxdatav() {
                    p.rxdata().read();
                    p.ifc().write(|w| w.set_rxuf(true));
                    return Ok(Step::Moved);
                }
                // Each byte is acknowledged after it was read, except the ones which are read without the CPU
                if !(hold && status.rxdatav()) {
                    return Ok(Step::Waiting);
                }
                let received = p.rxdata().read().rxdata();
                if self.next_byte(direction)
                    && let Some(Operation::Read(bytes)) = self.operations.get_mut(self.index)
                    && let Some(byte) = bytes.get_mut(self.position)
                {
                    *byte = received;
                    self.position += 1;
                }
                // The I2C waits for the acknowledge bit of the last byte in the buffer
                if p.status().read().rxdatav() {
                    return Ok(Step::Moved);
                }
                if !self.next_byte(direction) {
                    self.next_part(true);
                } else if self.start_bulk(direction) {
                    // This byte still needs a command. The next one must not arrive before the automatic acknowledges are on.
                    critical_section::with(|_| {
                        p.cmd().write(|w| w.set_ack(true));
                        p.ctrl().modify(|w| w.set_autoack(true));
                    });
                } else {
                    p.cmd().write(|w| w.set_ack(true));
                }
            }
        }
        Ok(Step::Moved)
    }

    /// Add up how long the bus has been standing still
    ///
    /// `CLTO` is set each time when SCL has been low for 1024 prescaled clock cycles, and `BITO` when it has been high for 160.
    /// This works without a timer. The edges of SCL restart both counters.
    fn count_timeouts(&mut self, clto: bool, bito: bool) {
        if clto || bito {
            self.bus.peri.regs().ifc().write(|w| {
                w.set_clto(clto);
                w.set_bito(bito);
            });
            self.remaining = subtract_timeouts(self.remaining, clto, bito);
        }
    }

    /// Whether the bus has been standing still for too long
    ///
    /// The driver doesn't notice each byte: the DMA moves some, and others wait in the TX buffer. It only looks for them when the
    /// time is over, which can thus take twice as long.
    fn is_timed_out(&mut self) -> bool {
        if self.remaining == 0 {
            let p = self.bus.peri.regs();
            // Set for each byte which the device receives
            let has_sent = p.if_().read().ack();
            p.ifc().write(|w| w.set_ack(true));
            if self.bulk.has_received() || has_sent {
                self.remaining = self.bus.timeout;
            }
        }
        self.remaining == 0
    }
}

impl<T: Instance, B: Bulk> Drop for Transaction<'_, '_, '_, T, B> {
    fn drop(&mut self) {
        if !self.bus.ready {
            // First, since it may still write to `CTRL`
            self.stop_bulk();
            self.bus.disable();
        }
    }
}

/// Subtract the prescaled clock cycles which the flags `CLTO` and `BITO` stand for
fn subtract_timeouts(remaining: u32, clto: bool, bito: bool) -> u32 {
    remaining.saturating_sub(u32::from(clto) * 1024 + u32::from(bito) * 160)
}

/// Pins which can be used as the clock line (SCL) of the I2C `T`
///
/// See the alternate functions `I2C0_SCL`, etc. in the datasheet.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as the SCL pin of `{T}`",
    label = "this pin can't be routed to the SCL signal of the I2C"
)]
pub trait SclPin<T: Instance>: Pin {
    /// `I2Cn_ROUTELOC0` value which selects this pin
    fn loc(&self) -> u8;
}

/// Pins which can be used as the data line (SDA) of the I2C `T`
///
/// See the alternate functions `I2C0_SDA`, etc. in the datasheet.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as the SDA pin of `{T}`",
    label = "this pin can't be routed to the SDA signal of the I2C"
)]
pub trait SdaPin<T: Instance>: Pin {
    /// `I2Cn_ROUTELOC0` value which selects this pin
    fn loc(&self) -> u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The frequencies with the clocks of the kits, and with the one after a reset
    #[test]
    fn timing_of_the_kits() {
        for (speed, clock, frequency) in [
            (Speed::Standard, 19_000_000, 98_958),
            (Speed::Fast, 19_000_000, 358_490),
            (Speed::Standard, 40_000_000, 100_000),
            (Speed::Fast, 40_000_000, 373_831),
            (Speed::FastPlus, 40_000_000, 909_090),
            (Speed::Standard, 50_000_000, 99_206),
            (Speed::Fast, 50_000_000, 400_000),
            (Speed::FastPlus, 50_000_000, 943_396),
        ] {
            assert_eq!(Timing::new(speed, clock).frequency(clock), frequency);
        }
    }

    /// A clock which is too slow for a mode gets the next slower one
    #[test]
    fn timing_falls_back() {
        for clock in [19_000_000, 20_000_000] {
            let fast = Timing::new(Speed::Fast, clock);
            let fast_plus = Timing::new(Speed::FastPlus, clock);
            assert_eq!(fast_plus.prescaler, fast.prescaler);
            assert_eq!(fast_plus.period, fast.period);
        }
        for clock in [2_000_000, 9_000_000] {
            let standard = Timing::new(Speed::Standard, clock);
            for speed in [Speed::Fast, Speed::FastPlus] {
                let timing = Timing::new(speed, clock);
                assert_eq!(timing.prescaler, standard.prescaler);
                assert_eq!(timing.period, standard.period);
            }
        }
    }

    /// The bus is never faster than the mode allows, and not much slower
    #[test]
    fn timing_limits() {
        for (speed, max, slowest_clock) in [
            (Speed::Standard, 100_000, 2_000_000),
            (Speed::Fast, 400_000, 9_000_001),
            (Speed::FastPlus, 1_000_000, 20_000_001),
        ] {
            let mut clock = slowest_clock;
            while clock <= 72_000_000 {
                let timing = Timing::new(speed, clock);
                assert!((1..=512).contains(&timing.prescaler));
                let frequency = timing.frequency(clock);
                assert!(frequency <= max, "{clock} Hz: {frequency}");
                // One step of the prescaler is the largest at the lowest clock
                assert!(frequency >= max * 6 / 10, "{clock} Hz: {frequency}");
                clock += clock / 97 + 1;
            }
        }

        // A clock which is slower than any mode asks for still gets a timing
        let timing = Timing::new(Speed::Standard, 100_000);
        assert_eq!(timing.prescaler, 1);
        assert_eq!(timing.frequency(100_000), 6250);
    }

    #[test]
    fn timeouts() {
        assert_eq!(subtract_timeouts(2000, false, false), 2000);
        assert_eq!(subtract_timeouts(2000, true, false), 976);
        assert_eq!(subtract_timeouts(2000, false, true), 1840);
        assert_eq!(subtract_timeouts(2000, true, true), 816);
        assert_eq!(subtract_timeouts(1000, true, true), 0);
    }
}
