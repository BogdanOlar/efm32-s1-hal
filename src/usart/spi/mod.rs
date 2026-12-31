//! Serial Peripheral Interface Bus
//!
//! Specialize USART peripherals into SPI peripherals

pub mod dma;

use crate::pac::usart::{
    Usart,
    vals::{Clkloc, Cshold, Cssetup, Databits, Parity, Rxloc, Stopbits, Txloc},
};
use crate::{
    cmu::Clocks,
    emu::HfUser,
    gpio::{Drive, Flex, Pin, Pull},
    usart,
};
use core::cmp::max;
use embassy_hal_internal::Peri;
use embedded_hal::spi::{ErrorKind, ErrorType, SpiBus};
pub use embedded_hal::spi::{MODE_0, MODE_1, MODE_2, MODE_3, Mode, Phase, Polarity};
pub use usart::{RxPin, TxPin};

/// A USART which can be used as an SPI: all of them, but not the UARTs of the EFM32GG11B and EFM32GG12B
pub trait Instance: usart::Instance {}

/// Implement [`Instance`] for the USARTs of the chip
macro_rules! impl_instances {
    ($($usart:ident)+) => {
        $(impl $crate::usart::spi::Instance for $crate::peripherals::$usart {})+
    };
}
pub(crate) use impl_instances;

/// SPI filler byte
///
/// Used when the SPI only needs to receive, in which case it will clock out this byte on MOSI
pub const TX_FILLER_BYTE: u8 = 0xFF;

/// Number of bytes which fit in the RX buffer and its shift register (RM 16.3.2.9). The TX side has the same size
/// (RM 16.3.2.6).
const FIFO_SIZE: u8 = 3;

/// Blocking Spi master
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct SpiBlocking<'d, T: Instance> {
    low_level: SpiLowLevel<'d, T>,
    /// Number of bytes which were sent, but whose received byte wasn't read yet. At most [`FIFO_SIZE`], so that neither
    /// the TX nor the RX buffer overflows.
    in_flight: u8,
}

impl<'d, T: Instance> SpiBlocking<'d, T> {
    /// New blocking SPI master
    pub fn new(parts: Parts<'d, T>, config: &Config) -> Self {
        Self {
            low_level: SpiLowLevel::new(parts, config),
            in_flight: 0,
        }
    }

    /// Set driver config
    pub fn set_config(&mut self, config: &Config) {
        self.low_level.set_config(config);
    }

    /// Send one byte. The TX buffer must have space for it.
    fn send(&mut self, byte: u8) {
        self.low_level
            .peri
            .regs()
            .txdata()
            .write(|w| w.set_txdata(byte));
        self.in_flight += 1;
    }

    /// Send two bytes, without a pause in between. The TX buffer must have space for them.
    fn send_double(&mut self, b0: u8, b1: u8) {
        self.low_level.peri.regs().txdouble().write(|w| {
            w.set_txdata(0, b0);
            w.set_txdata(1, b1)
        });
        self.in_flight += 2;
    }

    /// Wait for the byte received during the oldest byte in flight
    ///
    /// The end of the transmission (`TXC`) doesn't mean that the byte is there: it can come later with
    /// [`Config::with_sms_delay`], which delays the last sample.
    fn receive(&mut self) -> Result<u8, Error> {
        let usart_p = self.low_level.peri.regs();
        wait_until(|| usart_p.status().read().rxdatav(), Error::RxUnderflow)?;
        self.in_flight -= 1;
        Ok(usart_p.rxdata().read().rxdata())
    }

    /// Same as two calls to [`Self::receive`], but faster. There must be at least two bytes in flight.
    #[inline(always)]
    fn receive_double(&mut self) -> Result<[u8; 2], Error> {
        let usart_p = self.low_level.peri.regs();
        wait_until(|| usart_p.status().read().rxfull(), Error::RxUnderflow)?;
        self.in_flight -= 2;
        // A read takes both bytes out of the buffer
        let received = usart_p.rxdouble().read();
        Ok([received.rxdata(0), received.rxdata(1)])
    }

    /// Wait until there is space for two bytes, by discarding received bytes
    #[inline(always)]
    fn make_space(&mut self) -> Result<(), Error> {
        if self.in_flight == FIFO_SIZE {
            self.receive_double()?;
        } else if self.in_flight == FIFO_SIZE - 1 {
            self.receive()?;
        }
        Ok(())
    }

    /// Discard the bytes received during the bytes in flight, which come from a `write`
    fn discard_received(&mut self) -> Result<(), Error> {
        while self.in_flight > 0 {
            self.receive()?;
        }
        HfUser::Usart(T::INDEX).stop();
        Ok(())
    }
}

/// Wait for a `condition` which depends on the SPI clock, or return `error` if it takes too long
fn wait_until(condition: impl Fn() -> bool, error: Error) -> Result<(), Error> {
    // TODO: maybe calculate a counter based on minimum possible baudrate.
    // The current value was determined empirically with a requested 1Hz baudrate in *Release* build (actually it's
    // ~316 Hz, with a Peripheral clock @ 19 Mhz).
    const MAX_COUNT: u32 = 1_000_000;
    let mut bail_countdown = MAX_COUNT;

    while !condition() {
        bail_countdown -= 1;

        if bail_countdown == 0 {
            return Err(error);
        }
    }
    Ok(())
}

/// Wait until the transmitter is idle, which is half a clock cycle after the last sample
///
/// `TXC` can't be used for this, since it's only set once something was sent. `TXIDLE` is still set right after a write to
/// the TX buffer, until the transmitter starts.
fn wait_idle(usart_p: Usart) -> Result<(), Error> {
    wait_until(|| usart_p.status().read().txidle(), Error::TxUnderflow)
}

/// SPI master
///
/// Which pins may serve as CLK/TX/RX is enforced at compile time by [`Parts::new`].
///
/// The SPI operating parameters are supplied via [`Config`].
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
struct SpiLowLevel<'d, T: Instance> {
    peri: Peri<'d, T>,
    pin_clk: Flex<'d>,
    pin_tx: Flex<'d>,
    pin_rx: Flex<'d>,
}

impl<'d, T: Instance> Drop for SpiLowLevel<'d, T> {
    fn drop(&mut self) {
        // Disconnect the pins first, so that they don't glitch to their GPIO output level when they aren't routed any
        // more, which could be a clock edge
        self.pin_clk.set_as_disconnected();
        self.pin_tx.set_as_disconnected();
        self.pin_rx.set_as_disconnected();
        usart::reset(&self.peri);
        HfUser::Usart(T::INDEX).stop();
    }
}

impl<'d, T: Instance> SpiLowLevel<'d, T> {
    pub(crate) fn new(pins: Parts<'d, T>, config: &Config) -> Self {
        let mut instance = Self {
            peri: pins.peri,
            pin_clk: pins.pin_clk,
            pin_tx: pins.pin_tx,
            pin_rx: pins.pin_rx,
        };
        let p = instance.peri.regs();

        usart::enable(&instance.peri);

        p.ctrl().write(|w| {
            // Set USART to Synchronous Mode
            w.set_sync(true);
            // Most significant bit first (the exact bit order is re-applied from `config` below)
            w.set_msbf(true);
            // Disable auto TX
            w.set_autotx(false)
        });

        p.frame().write(|w| {
            // 8 data bits
            w.set_databits(Databits::Eight);
            // 1 stop bit
            w.set_stopbits(Stopbits::One);
            // No parity
            w.set_parity(Parity::None)
        });

        // Master enable
        p.cmd().write(|w| w.set_masteren(true));

        p.ctrl().modify(|w| {
            // Auto CS: a `SpiBus` implementation must not control CS pin
            w.set_autocs(false);
            // No CS invert
            w.set_csinv(false)
        });

        p.timing().modify(|w| {
            w.set_cshold(Cshold::Zero);
            w.set_cssetup(Cssetup::Zero)
        });

        // Set IO pin routing for Usart
        p.routeloc0().modify(|w| {
            w.set_clkloc(Clkloc::from_bits(pins.clk_loc));
            w.set_txloc(Txloc::from_bits(pins.tx_loc));
            w.set_rxloc(Rxloc::from_bits(pins.rx_loc))
        });

        // Enable IO pins for Usart
        p.routepen().modify(|w| {
            w.set_clkpen(true);
            w.set_txpen(true);
            w.set_rxpen(true)
        });

        // Enable Usart
        p.cmd().write(|w| {
            w.set_rxen(true);
            w.set_txen(true)
        });

        // Apply the SPI operating configuration (mode, bit order, loopback, sample delay,
        // baudrate divider). This is the same path as `set_config`, so the initial state of the
        // driver matches a subsequent runtime reconfiguration.
        instance.set_config(config);

        instance
    }

    /// Set the SPI loopback flag
    ///
    /// Only the loopback bit of `CTRL` is touched; the rest of the register (synchronous mode,
    /// bit order, SPI mode, auto-TX, auto-CS, ...) is preserved.
    pub fn set_loopback(&mut self, enabled: bool) {
        let usart_p = self.peri.regs();
        usart_p.ctrl().modify(|w| match enabled {
            true => w.set_loopbk(true),
            false => w.set_loopbk(false),
        });
    }

    /// Set the SPI clock [`Divider`]
    ///
    /// The driver programs it directly into the `USARTn_CLKDIV.DIV` field (the register value is `N << 5`, since the
    /// field starts at bit 3).
    ///
    /// See [Reference Manual - 16.5.6](https://www.silabs.com/documents/public/reference-manuals/EFM32PG1-ReferenceManual.pdf#page=506).
    pub fn set_divider(&mut self, divider: Divider) {
        let usart_p = self.peri.regs();

        // The `div` field starts at bit 3, so the register value is `divider << 5`
        // (equivalent to `256 * (fHFPERCLK/(2 * fbr) - 1)` per the reference manual, since the
        // field value is CLKDIV/8 and 256 = 2^8 -> shift by 8 - 3 = 5).
        let clk_div = u32::from(divider.get()) << 5;

        usart_p.clkdiv().write(|w| w.set_div(clk_div));
    }

    /// Set the SPI mode
    ///
    /// You can use one of the predefined [`embedded-hal`](`embedded_hal::spi::Mode`) spi modes:
    ///   - [`MODE_0`](`embedded_hal::spi::MODE_0`): CPOL = 0, CPHA = 0
    ///   - [`MODE_1`](`embedded_hal::spi::MODE_1`): CPOL = 0, CPHA = 1
    ///   - [`MODE_2`](`embedded_hal::spi::MODE_2`): CPOL = 1, CPHA = 0
    ///   - [`MODE_3`](`embedded_hal::spi::MODE_3`): CPOL = 1, CPHA = 1
    pub fn set_mode(&mut self, mode: Mode) {
        let usart_p = self.peri.regs();

        usart_p.ctrl().modify(|w| {
            w.set_clkpol(mode.polarity == Polarity::IdleHigh);
            w.set_clkpha(mode.phase == Phase::CaptureOnSecondTransition)
        });
    }

    /// Set the SPI bit order via the `USARTn_CTRL.MSBF` field.
    ///
    /// See [Reference Manual - 16.5.1](https://www.silabs.com/documents/public/reference-manuals/EFM32PG1-ReferenceManual.pdf#page=494).
    pub fn set_bit_order(&mut self, bit_order: BitOrder) {
        let usart_p = self.peri.regs();
        usart_p.ctrl().modify(|w| match bit_order {
            BitOrder::LsbFirst => w.set_msbf(false),
            BitOrder::MsbFirst => w.set_msbf(true),
        });
    }

    /// Enable or disable the synchronous-master sample delay (`USARTn_CTRL.SMSDELAY`).
    ///
    /// When enabled, the master sample point is delayed to the next setup edge, which can improve
    /// timing margin and allow higher speeds with some slaves. See
    /// [Reference Manual - 16.5.1](https://www.silabs.com/documents/public/reference-manuals/EFM32PG1-ReferenceManual.pdf#page=494).
    pub fn set_sms_delay(&mut self, enabled: bool) {
        let usart_p = self.peri.regs();
        usart_p.ctrl().modify(|w| match enabled {
            true => w.set_smsdelay(true),
            false => w.set_smsdelay(false),
        });
    }

    /// Apply a [`Config`] to this driver at runtime.
    ///
    /// This reconfigures the SPI [`Mode`], [`BitOrder`], loopback flag, synchronous-master sample
    /// delay and baudrate divider in place, without rebuilding the driver. The USART peripheral
    /// and the pin routing remain fixed (they are set by [`Parts::new`]).
    pub fn set_config(&mut self, config: &Config) {
        self.set_mode(config.mode);
        self.set_bit_order(config.bit_order);
        self.set_loopback(config.loopback);
        self.set_sms_delay(config.sms_delay);
        self.set_divider(config.divider);
    }
}

/// The USART peripheral and CLK/TX/RX pins an [`dma::Spi`] driver is built from.
///
/// `Parts` is constructed via [`Parts::new`], which enforces at compile time that:
///   - the CLK pin is usable as the SPI clock output ([`ClkPin`]),
///   - the TX pin is usable as the SPI MOSI/TX output ([`TxPin`]),
///   - the RX pin is usable as the SPI MISO/RX input ([`RxPin`]).
///
/// The USART peripheral is selected by passing its singleton (`p.Usart0`, etc., from [`crate::init`]),
/// which is moved into the [`dma::Spi`] driver by [`dma::Spi::new`], so the same peripheral cannot be used to build a second
/// `Spi`. `Parts::new` erases the pins into [`Flex`] drivers (reading the routing locations first), so `Parts`
/// is not generic over the pins.
///
/// `Parts` only carries the peripheral and pin routing; the SPI operating mode, baudrate, bit
/// order, loopback and sample delay are all configured via the [`Config`] passed to [`dma::Spi::new`].
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Parts<'d, T: Instance> {
    peri: Peri<'d, T>,
    pin_clk: Flex<'d>,
    pin_tx: Flex<'d>,
    pin_rx: Flex<'d>,
    clk_loc: u8,
    tx_loc: u8,
    rx_loc: u8,
}

impl<'d, T: Instance> Parts<'d, T> {
    /// Collect the USART peripheral and its CLK/TX/RX pins for an [`dma::Spi`] driver.
    ///
    /// The USART peripheral is selected by passing its singleton (`p.Usart0`, etc.). The trait bounds
    /// guarantee that only pins which can be routed as the SPI CLK/TX/RX of the USART are accepted. CLK and TX are
    /// configured as push-pull outputs, and RX as an input. SPI operating parameters (mode, baudrate, ...) are
    /// supplied separately via [`Config`] to [`dma::Spi::new`].
    ///
    /// Dropping the driver disconnects the pins, without waiting for the bytes which are still being sent: flush them
    /// first. Pass `p.PC6.reborrow()` (etc.) instead of `p.PC6` to use the pins again after the driver is dropped.
    pub fn new(
        peri: Peri<'d, T>,
        pin_clk: Peri<'d, impl ClkPin<T>>,
        pin_tx: Peri<'d, impl TxPin<T>>,
        pin_rx: Peri<'d, impl RxPin<T>>,
    ) -> Self {
        // Read the routing locations before erasing the pins, since the location traits are only implemented for the
        // pin singletons
        let clk_loc = pin_clk.loc();
        let tx_loc = pin_tx.loc();
        let rx_loc = pin_rx.loc();

        let mut pin_clk = Flex::new(pin_clk);
        pin_clk.set_as_output(Drive::Primary);
        let mut pin_tx = Flex::new(pin_tx);
        pin_tx.set_as_output(Drive::Primary);
        let mut pin_rx = Flex::new(pin_rx);
        pin_rx.set_as_input(Pull::None, false);

        Self {
            peri,
            pin_clk,
            pin_tx,
            pin_rx,
            clk_loc,
            tx_loc,
            rx_loc,
        }
    }
}

/// SPI bit order, selected via the `USARTn_CTRL.MSBF` field.
///
/// See [Reference Manual - 16.5.1](https://www.silabs.com/documents/public/reference-manuals/EFM32PG1-ReferenceManual.pdf#page=494).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum BitOrder {
    /// Least-significant bit first (`MSBF = 0`).
    ///
    /// This is the USART's reset default. Few SPI devices use it.
    LsbFirst,
    /// Most-significant bit first (`MSBF = 1`).
    ///
    /// What most SPI devices expect.
    #[default]
    MsbFirst,
}

/// Clock divider of the SPI, which sets its frequency
///
/// With a divider of `N`, the frequency is the one of the USART's clock, [`Clocks::hf_per_clk`], divided by `2 * (N + 1)`
/// (RM 16.5.6). `N` is from 0 to 32767. Either choose it, or let it be calculated for a frequency:
///
/// ```rust,ignore
/// let divider = Divider::new(9)?;
/// // At most 1 MHz
/// let divider = Divider::from_frequency(&clocks, 1_000_000)?;
/// ```
///
/// [`Divider::new`] also works in a constant, with a `match` instead of the `?`. It's then checked at compile time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Divider(u16);

impl Divider {
    /// Smallest divider, 0, for the highest frequency: half of the clock
    pub const MIN: Self = Self(0);
    /// Largest divider, 32767 (`0x7FFF`), for the lowest frequency: 1/65536 of the clock. `DIV` in `USARTn_CLKDIV` has 15
    /// bits for it
    pub const MAX: Self = Self(0x7FFF);

    /// The divider `N`, from 0 to 32767 (`0x7FFF`). Fails if it's larger.
    pub const fn new(divider: u32) -> Result<Self, FrequencyError> {
        if divider > Self::MAX.0 as u32 {
            return Err(FrequencyError);
        }
        Ok(Self(divider as u16))
    }

    /// The divider for the highest frequency which the clock can reach and which isn't above `frequency`, in Hz
    ///
    /// More than half of the clock gives half of the clock. Fails if `frequency` is 0, or too low for the clock: the lowest
    /// one is 1/65536 of it.
    ///
    /// It's only right for the [`Clocks`] with which it was created.
    pub fn from_frequency(clocks: &Clocks, frequency: u32) -> Result<Self, FrequencyError> {
        if frequency == 0 {
            return Err(FrequencyError);
        }
        let cycles = clocks.hf_per_clk().div_ceil(2).div_ceil(frequency);
        Self::new(cycles.saturating_sub(1))
    }

    /// The divider `N`
    pub const fn get(self) -> u16 {
        self.0
    }

    /// Frequency of the SPI with this divider, in Hz
    pub fn frequency(self, clocks: &Clocks) -> u32 {
        clocks.hf_per_clk() / (2 * (u32::from(self.0) + 1))
    }
}

/// The clock can't reach the frequency, or the divider is too large, see [`Divider`]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct FrequencyError;

impl core::fmt::Display for FrequencyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("the clock can't reach the frequency of the SPI")
    }
}

impl core::error::Error for FrequencyError {}

/// SPI operating configuration for the [`SpiBlocking`] and [`dma::Spi`] drivers.
///
/// `Config` carries the settings that can be changed on an existing driver via
/// [`SpiBlocking::set_config`] / [`dma::Spi::set_config`]:
///   - the SPI [`Mode`] (CPOL/CPHA),
///   - the clock [`Divider`],
///   - the [`BitOrder`],
///   - the loopback flag (debug/test; off by default),
///   - the synchronous-master sample delay (`SMSDELAY`; off by default).
///
/// Every field has a sane default (see [`Config::default`]), so a `Config` is always valid by
/// construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Config {
    mode: Mode,
    divider: Divider,
    bit_order: BitOrder,
    loopback: bool,
    sms_delay: bool,
}

impl Default for Config {
    /// A conservative default: [`MODE_0`], the highest frequency ([`Divider::MIN`]),
    /// [`BitOrder::MsbFirst`], loopback disabled, sample delay disabled.
    ///
    /// [`MODE_0`]: embedded_hal::spi::MODE_0
    fn default() -> Self {
        Self {
            mode: embedded_hal::spi::MODE_0,
            divider: Divider::MIN,
            bit_order: BitOrder::MsbFirst,
            loopback: false,
            sms_delay: false,
        }
    }
}

impl Config {
    /// Create a new `Config` with the given [`Mode`] and clock [`Divider`].
    ///
    /// All other fields take their [`Config::default`] values (MSB-first, loopback
    /// off, sample delay off).
    pub fn new(mode: Mode, divider: Divider) -> Self {
        Self {
            mode,
            divider,
            ..Self::default()
        }
    }

    /// Set the SPI [`Mode`] of this configuration.
    #[must_use]
    pub fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    /// Set the clock [`Divider`] of this configuration.
    #[must_use]
    pub fn with_divider(mut self, divider: Divider) -> Self {
        self.divider = divider;
        self
    }

    /// Set the [`BitOrder`] of this configuration.
    #[must_use]
    pub fn with_bit_order(mut self, bit_order: BitOrder) -> Self {
        self.bit_order = bit_order;
        self
    }

    /// Enable or disable loopback mode in this configuration.
    #[must_use]
    pub fn with_loopback(mut self, enabled: bool) -> Self {
        self.loopback = enabled;
        self
    }

    /// Enable or disable the synchronous-master sample delay (`SMSDELAY`).
    ///
    /// When set, the master sample point is delayed to the next setup edge, which can improve
    /// timing margin and allow communication at higher speeds with some slaves. See
    /// [Reference Manual - 16.5.1](https://www.silabs.com/documents/public/reference-manuals/EFM32PG1-ReferenceManual.pdf#page=494).
    #[must_use]
    pub fn with_sms_delay(mut self, enabled: bool) -> Self {
        self.sms_delay = enabled;
        self
    }
}

/// SPI Errors
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    /// Tx underflow
    TxUnderflow,
    /// Rx underflow
    RxUnderflow,
    /// SPI peripheral is busy
    Busy,
    /// The DMA can't read the bytes to send (bus error)
    Tx,
    /// The DMA can't store the received bytes (bus error)
    Rx,
    /// Both [`Error::Tx`] and [`Error::Rx`]
    TxRx,
    /// SPI DMA error
    Dma(crate::dma::Error),
}

impl From<crate::dma::Error> for Error {
    fn from(value: crate::dma::Error) -> Self {
        Self::Dma(value)
    }
}

impl embedded_hal::spi::Error for Error {
    fn kind(&self) -> ErrorKind {
        ErrorKind::Other
    }
}

// Implementations for `ErrorType` to be used by `SpiBus` `embedded-hal` trait
impl<'d, T: Instance> ErrorType for SpiBlocking<'d, T> {
    type Error = Error;
}

impl<'d, T: Instance> SpiBus<u8> for SpiBlocking<'d, T> {
    fn read(&mut self, words: &mut [u8]) -> Result<(), Self::Error> {
        self.transfer(words, &[])
    }

    fn write(&mut self, words: &[u8]) -> Result<(), Self::Error> {
        let (pairs, last) = words.as_chunks();
        for &[b0, b1] in pairs {
            self.make_space()?;
            self.send_double(b0, b1);
        }
        if let &[b0] = last {
            self.make_space()?;
            self.send(b0);
        }
        // The CPU can sleep before the last bytes are sent
        if self.in_flight > 0 {
            HfUser::Usart(T::INDEX).start();
        }

        Ok(())
    }

    fn transfer(&mut self, read: &mut [u8], write: &[u8]) -> Result<(), Self::Error> {
        self.discard_received()?;

        let len = max(read.len(), write.len());
        let to_send = |i| write.get(i).copied().unwrap_or(TX_FILLER_BYTE);
        let mut store = |i, received| {
            if let Some(byte) = read.get_mut(i) {
                *byte = received;
            }
        };

        for i in (1..len).step_by(2) {
            self.send_double(to_send(i - 1), to_send(i));
            let [b0, b1] = self.receive_double()?;
            store(i - 1, b0);
            store(i, b1);
        }
        if len % 2 == 1 {
            self.send(to_send(len - 1));
            store(len - 1, self.receive()?);
        }

        Ok(())
    }

    fn transfer_in_place(&mut self, words: &mut [u8]) -> Result<(), Self::Error> {
        self.discard_received()?;

        let (pairs, last) = words.as_chunks_mut();
        for pair in pairs {
            let [b0, b1] = *pair;
            self.send_double(b0, b1);
            *pair = self.receive_double()?;
        }
        if let [b0] = last {
            self.send(*b0);
            *b0 = self.receive()?;
        }

        Ok(())
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        // The transmitter has started if all the bytes were received, see `wait_idle`
        self.discard_received()?;
        wait_idle(self.low_level.peri.regs())
    }
}

/// Pins which can be used as the SPI clock output of the USART `T`
///
/// See the alternate functions `US0_CLK`, etc. in the datasheet.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as the CLK pin of `{T}`",
    label = "this pin can't be routed to the CLK signal of the USART"
)]
pub trait ClkPin<T: Instance>: Pin {
    /// `USARTn_ROUTELOC0` value which selects this pin
    fn loc(&self) -> u8;
}

/// Pins which can be used as the SPI chip select output of the USART `T`
///
/// TODO: this is not actually used when instantiating an SPI. Should it?
///
/// See the alternate functions `US0_CS`, etc. in the datasheet.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as the CS pin of `{T}`",
    label = "this pin can't be routed to the CS signal of the USART"
)]
pub trait CsPin<T: Instance>: Pin {
    /// `USARTn_ROUTELOC0` value which selects this pin
    fn loc(&self) -> u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn divider_limits() {
        assert_eq!(Divider::new(0), Ok(Divider::MIN));
        assert_eq!(Divider::new(0x7FFF), Ok(Divider::MAX));
        assert_eq!(Divider::new(0x8000), Err(FrequencyError));

        // Checked at compile time, as the documentation says
        const DIVIDER: Divider = match Divider::new(9) {
            Ok(divider) => divider,
            Err(_) => panic!(),
        };
        let clocks = Clocks::for_test(40_000_000, None);
        assert_eq!(DIVIDER.frequency(&clocks), 2_000_000);
    }

    #[test]
    fn divider_from_frequency() {
        for clock in [19_000_000, 19_000_001, 40_000_000, 50_000_000] {
            let clocks = Clocks::for_test(clock, None);

            // More than half of the clock gives half of it
            for frequency in [clock.div_ceil(2), clock, u32::MAX] {
                assert_eq!(
                    Divider::from_frequency(&clocks, frequency),
                    Ok(Divider::MIN)
                );
            }
            assert_eq!(Divider::MIN.frequency(&clocks), clock / 2);
            assert_eq!(Divider::MAX.frequency(&clocks), clock / 65536);

            assert_eq!(Divider::from_frequency(&clocks, 0), Err(FrequencyError));
            // Too low for the largest divider
            assert_eq!(
                Divider::from_frequency(&clocks, clock / 65536 - 1),
                Err(FrequencyError)
            );

            // The highest frequency which isn't above the one which was asked for
            let mut frequency = clock / 65536 + 1;
            while frequency <= clock / 2 {
                let divider = Divider::from_frequency(&clocks, frequency).unwrap();
                // Without rounding the frequency down, as `Divider::frequency` does it
                let cycles = |divider: u16| 2 * (u64::from(divider) + 1) * u64::from(frequency);
                assert!(u64::from(clock) <= cycles(divider.get()));
                if let Some(smaller) = divider.get().checked_sub(1) {
                    assert!(u64::from(clock) > cycles(smaller));
                }
                frequency += frequency / 17 + 1;
            }
        }
    }
}
