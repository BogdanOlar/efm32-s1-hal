//! I2C slave in software, and the checks which use it, for every I2C driver
//!
//! The slave is on the pins of the driver, so it needs no wires. It follows the lines with external interrupts, and holds a
//! line low by switching the pin to its pull-down resistor, which only works while the I2C releases the line. It stretches
//! every low period of SCL until it's ready.

use crate::pin::{settle, PinId};
use core::{cell::UnsafeCell, mem::take, time::Duration};
use cortex_m::{asm::delay, peripheral::DWT};
use defmt::{assert, assert_eq, unwrap, Format};
use efm32_s1_hal::{
    cmu::{Clocks, Cmu, HfPerClockPrescaler},
    i2c::{Config, Error, NoAcknowledgeSource},
    interrupt::typelevel::{Interrupt, GPIO_EVEN, GPIO_ODD},
    pac::{self, gpio::regs::Ifs},
    peripherals,
};
use embedded_hal::i2c::{I2c, Operation};

/// Address of the slave
pub const ADDRESS: u8 = 0x5A;
/// Address without a device
pub const ABSENT: u8 = 0x25;

/// Something which happened on the bus. The bytes are complete, with their acknowledge bit.
#[derive(Clone, Copy, PartialEq, Eq, Format)]
pub enum Event {
    /// START condition, followed by this address and read/write bit
    Start(u8),
    /// The slave received a byte
    Received(u8),
    /// The slave sent a byte, and whether the driver acknowledged it
    Sent(u8, bool),
    /// START or STOP condition after a part of a byte
    Incomplete,
    /// START condition without an address after it
    Void,
    Stop,
}

/// What the slave does wrong
///
/// The bits are counted from 1, which is the first one of the address, and each byte has 9 of them.
#[derive(Clone, Copy, PartialEq, Eq, Format)]
pub enum Fault {
    None,
    /// Not acknowledge this byte, where 0 is the address
    NoAcknowledge(usize),
    /// Hold SCL low before this bit
    HoldScl(usize),
    /// Hold SDA low from this bit on
    HoldSda(usize),
    /// START condition during this bit, which has to be 1
    Start(usize),
    /// STOP condition during this bit, which the slave has to send as 0
    Stop(usize),
    /// Hold SCL low during so many core clock cycles, before each acknowledge bit. This isn't really wrong.
    Slow(u32),
}

/// The byte with the given number, in each direction
pub fn pattern(i: usize) -> u8 {
    (i as u8).wrapping_mul(37) ^ (i >> 8) as u8 ^ 0xA5
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Waiting for a START condition
    Idle,
    Address,
    Receive,
    Send,
}

/// What happens while SCL is high
#[derive(Clone, Copy)]
enum Signal {
    Bit(bool),
    Start,
    Stop,
}

/// Registers of a line of the bus
///
/// The interrupt handler has to be done within half a period of SCL, which can be less than 100 cycles, so it uses the
/// addresses directly.
#[derive(Clone, Copy)]
struct Line {
    /// Bit of the pin and of its external interrupt
    mask: u32,
    din: *const u32,
    dout: *mut u32,
    mode: *mut u32,
    /// Position of the pin's `MODE` field
    shift: u8,
    /// `MODE` field and `DOUT` bit of the driver, while the slave holds the line low
    held: Option<(u32, u32)>,
}

impl Line {
    const NONE: Self = Self {
        mask: 0,
        din: core::ptr::null(),
        dout: core::ptr::null_mut(),
        mode: core::ptr::null_mut(),
        shift: 0,
        held: None,
    };

    fn new(pin: PinId) -> Self {
        let (port, number) = (pac::GPIO.port(pin.port()), pin.number());
        Self {
            mask: 1 << number,
            din: port.din().as_ptr().cast(),
            dout: port.dout().as_ptr().cast(),
            mode: match number {
                ..8 => port.model().as_ptr().cast(),
                8.. => port.modeh().as_ptr().cast(),
            },
            shift: number % 8 * 4,
            held: None,
        }
    }

    #[inline(always)]
    fn is_high(&self) -> bool {
        // SAFETY: address of a register
        unsafe { self.din.read_volatile() & self.mask != 0 }
    }

    /// Hold the line low
    #[inline(always)]
    fn hold(&mut self) {
        /// `MODE` field of an input with a pull resistor, whose direction is the `DOUT` bit
        const INPUT_PULL: u32 = 2;

        if self.held.is_none() {
            // SAFETY: addresses of registers. Nothing else changes them meanwhile.
            unsafe {
                let (dout, mode) = (self.dout.read_volatile(), self.mode.read_volatile());
                self.held = Some((mode >> self.shift & 0xF, dout & self.mask));
                // This changes nothing yet, since the I2C controls the pin
                self.dout.write_volatile(dout & !self.mask);
                self.write_mode(mode, INPUT_PULL);
            }
        }
    }

    /// Give the pin back to the driver
    #[inline(always)]
    fn release(&mut self) {
        if let Some((mode, dout)) = self.held.take() {
            // SAFETY: see above
            unsafe {
                self.write_mode(self.mode.read_volatile(), mode);
                self.dout.write_volatile(self.dout.read_volatile() | dout);
            }
        }
    }

    #[inline(always)]
    unsafe fn write_mode(&self, register: u32, mode: u32) {
        self.mode
            .write_volatile(register & !(0xF << self.shift) | mode << self.shift);
    }

    #[inline(always)]
    fn set(&mut self, high: bool) {
        match high {
            true => self.release(),
            false => self.hold(),
        }
    }
}

/// Number of events which the slave remembers
const LOG: usize = 2_400;

struct State {
    scl: Line,
    sda: Line,
    fault: Fault,
    phase: Phase,
    /// Number of bits of the current byte, including the acknowledge bit
    bits: u8,
    byte: u8,
    /// What happened since SCL went high, and still has to be evaluated
    signals: [Option<Signal>; 4],
    /// Change SDA to this level at the next rising edge
    condition: Option<bool>,
    /// The master or the slave has acknowledged the current byte
    acknowledged: bool,
    /// Bits since the reset
    total_bits: usize,
    /// Bytes since the reset, including the addresses
    total_bytes: usize,
    /// Bytes which the slave has sent since the last STOP condition
    sent: usize,
    log: [Event; LOG],
    log_len: usize,
}

struct Shared(UnsafeCell<State>);

// SAFETY: it's only accessed in the interrupt handler and in critical sections, and there is a single core
unsafe impl Sync for Shared {}

static STATE: Shared = Shared(UnsafeCell::new(State {
    scl: Line::NONE,
    sda: Line::NONE,
    fault: Fault::None,
    phase: Phase::Idle,
    bits: 0,
    byte: 0,
    signals: [None; 4],
    condition: None,
    acknowledged: false,
    total_bits: 0,
    total_bytes: 0,
    sent: 0,
    log: [Event::Stop; LOG],
    log_len: 0,
}));

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    // SAFETY: the interrupt handler can't run at the same time, and `f` never gets here again
    critical_section::with(|_| f(unsafe { &mut *STATE.0.get() }))
}

/// To be called by both GPIO interrupts
///
/// They must have a higher priority than the ones of the driver, see [`Slave::new`]. `bind_interrupts!` can't be used for them:
/// the slave would be too slow if the profiler measured them.
///
/// # Safety
///
/// Only call this from the GPIO interrupts.
#[inline(always)]
pub unsafe fn on_edge() {
    // SAFETY: both interrupts have the same priority, and the other accesses are in critical sections
    unsafe { &mut *STATE.0.get() }.edge();
}

impl State {
    /// An edge of SCL or SDA
    ///
    /// The slave can't stretch the high period of SCL, so it only remembers what happens there, for the next low period.
    #[inline(always)]
    fn edge(&mut self) {
        let gpio = pac::GPIO;
        let clear = |mask| gpio.ifc().write_value(Ifs(mask));
        let mut flags = gpio.if_().read().0;
        let (scl, sda) = (self.scl.mask, self.sda.mask);

        if self.scl.is_high() {
            // SCL can have risen since the flags were read
            flags |= gpio.if_().read().0 & scl;
            if flags & scl != 0 {
                // An edge of SDA which is pending as well came first, while SCL was still low: after the I2C has held the
                // bus, it sets SDA for the next bit shortly before it lets SCL rise. A START or STOP condition only comes
                // 4 us after SCL has risen, which is after this handler unless it's that late.
                clear(scl | flags & sda);
                self.rise();
            } else if flags & sda != 0 {
                clear(sda);
                self.signal(match self.sda.is_high() {
                    true => Signal::Stop,
                    false => Signal::Start,
                });
            }
        } else if flags & scl != 0 {
            // Before the I2C ends the low period
            self.scl.hold();
            clear(scl);
            self.fall();
            // Let SDA rise. It only stands for a START or STOP condition while SCL is high.
            delay(40);
            clear(sda);
            if self.fault == Fault::HoldScl(self.total_bits) {
                return;
            }
            self.scl.release();
            // Unless the I2C also holds the line, it will rise now
            for _ in 0..20 {
                if self.scl.is_high() {
                    clear(scl);
                    self.rise();
                    break;
                }
            }
        } else {
            clear(flags & sda);
        }
    }

    /// Rising edge of SCL: read SDA
    #[inline(always)]
    fn rise(&mut self) {
        self.signal(Signal::Bit(self.sda.is_high()));
        if let Some(high) = self.condition {
            self.sda.set(high);
        }
    }

    #[inline(always)]
    fn signal(&mut self, signal: Signal) {
        if let Some(entry) = self.signals.iter_mut().find(|entry| entry.is_none()) {
            *entry = Some(signal);
        }
    }

    /// Evaluate what happened since SCL went high
    fn evaluate_signals(&mut self) {
        for signal in core::mem::take(&mut self.signals).into_iter().flatten() {
            match signal {
                Signal::Bit(sda) => self.bit(sda),
                Signal::Start => self.condition(false),
                Signal::Stop => self.condition(true),
            }
        }
    }

    fn log(&mut self, event: Event) {
        if let Some(entry) = self.log.get_mut(self.log_len) {
            *entry = event;
            self.log_len += 1;
        }
    }

    /// STOP condition, or START condition if it isn't `stop`
    fn condition(&mut self, stop: bool) {
        // SCL has already risen once for the condition itself
        match (self.phase, self.bits) {
            (Phase::Idle, _) => {}
            (Phase::Address, 0) => self.log(Event::Void),
            (_, 0 | 1) => {}
            _ => self.log(Event::Incomplete),
        }
        self.bits = 0;
        match stop {
            true => {
                self.log(Event::Stop);
                self.phase = Phase::Idle;
                self.sent = 0;
                self.sda.set(true);
            }
            false => self.phase = Phase::Address,
        }
    }

    /// A bit from the bus
    fn bit(&mut self, sda: bool) {
        if self.phase == Phase::Idle {
            return;
        }
        self.bits += 1;
        match (self.phase, self.bits) {
            (Phase::Send, 9) => {
                self.acknowledged = !sda;
                self.log(Event::Sent(self.byte, !sda));
            }
            (Phase::Send, _) => {}
            // A device only uses a byte after its acknowledge bit
            (Phase::Address, 9) => self.log(Event::Start(self.byte)),
            (_, 9) => self.log(Event::Received(self.byte)),
            _ => self.byte = self.byte << 1 | u8::from(sda),
        }
    }

    /// Falling edge of SCL: write SDA
    fn fall(&mut self) {
        self.evaluate_signals();
        if self.phase == Phase::Idle {
            return;
        }
        self.total_bits += 1;
        match self.bits {
            8 => {
                if let Fault::Slow(cycles) = self.fault {
                    let start = DWT::cycle_count();
                    while DWT::cycle_count().wrapping_sub(start) < cycles {}
                }
                if self.phase != Phase::Send {
                    self.acknowledged = self.fault != Fault::NoAcknowledge(self.total_bytes)
                        && (self.phase == Phase::Receive || self.byte >> 1 == ADDRESS);
                    self.sda.set(!self.acknowledged);
                } else {
                    self.sda.set(true);
                }
                self.total_bytes += 1;
            }
            9 => {
                self.bits = 0;
                self.phase = match self.phase {
                    _ if !self.acknowledged => Phase::Idle,
                    Phase::Address if self.byte & 1 != 0 => Phase::Send,
                    Phase::Address => Phase::Receive,
                    phase => phase,
                };
                if self.phase == Phase::Send {
                    self.byte = pattern(self.sent);
                    self.sent += 1;
                }
                self.sda
                    .set(self.phase != Phase::Send || self.byte & 0x80 != 0);
            }
            n if self.phase == Phase::Send => self.sda.set(self.byte << n & 0x80 != 0),
            _ => self.sda.release(),
        }
        self.condition = match self.fault {
            Fault::Start(bit) if bit == self.total_bits => Some(false),
            Fault::Stop(bit) if bit == self.total_bits => Some(true),
            _ => None,
        };
        if matches!(self.fault, Fault::HoldSda(bit) if bit <= self.total_bits) {
            self.sda.set(false);
        }
    }
}

/// The slave, until it's dropped
pub struct Slave {
    pins: [PinId; 2],
    core_clock: u32,
    /// How much slower the bus is than the driver thinks
    slowdown: u32,
}

impl Slave {
    /// Put the slave on the pins of a driver (SCL and SDA) which already exists, and uses the pull-up resistors of the chip
    ///
    /// The external interrupts have the same number as the pins. All the other interrupts which the driver needs must have a
    /// lower priority.
    pub fn new(pins: [PinId; 2], clocks: &Clocks) -> Self {
        let core_clock = clocks.hf_core_clk();
        // At 19 MHz, the interrupt handler is only just fast enough for a bus at 100 kHz, or too slow if the flash has wait
        // states. The driver still uses `clocks`, and doesn't know about this change.
        let slowdown = match core_clock {
            ..30_000_000 => 2,
            _ => 1,
        };
        // SAFETY: the clocks don't change any more after this
        Cmu::new(unsafe { peripherals::Cmu::steal() })
            .with_hf_per_clk(unwrap!(HfPerClockPrescaler::try_from_divider(slowdown).ok()));

        with_state(|state| [state.scl, state.sda] = pins.map(Line::new));
        let slave = Self {
            pins,
            core_clock,
            slowdown: slowdown.into(),
        };
        slave.reset(Fault::None);
        for pin in slave.pins {
            pin.enable_external_interrupt();
        }
        GPIO_EVEN::unpend();
        GPIO_ODD::unpend();
        // SAFETY: the application binds them
        unsafe {
            GPIO_EVEN::enable();
            GPIO_ODD::enable();
        }
        slave
    }

    /// The divider of the peripheral clock which this has set: the bus is so much slower than the driver thinks. With a
    /// faster clock, the slave doesn't keep up.
    pub fn slowdown(&self) -> u16 {
        unwrap!(self.slowdown.try_into().ok())
    }

    /// Release the lines, clear the log, and set what goes wrong from now on
    pub fn reset(&self, fault: Fault) {
        with_state(|state| {
            state.fault = fault;
            state.phase = Phase::Idle;
            state.bits = 0;
            state.signals = [None; 4];
            state.condition = None;
            state.total_bits = 0;
            state.total_bytes = 0;
            state.sent = 0;
            state.log_len = 0;
            state.scl.release();
            state.sda.release();
        });
        settle();
    }

    /// Replace the driver, without any change for the slave
    ///
    /// The inputs of the pins are off while they are disconnected, so the slave would see edges which don't exist.
    #[cfg(feature = "efemb")]
    fn replace_driver<D>(&self, old: D, new: impl FnOnce() -> D) -> D {
        // The slave may still have to follow the last edges
        settle();
        for pin in self.pins {
            pin.disable_external_interrupt();
        }
        drop(old);
        let driver = new();
        with_state(|state| {
            for line in [&mut state.scl, &mut state.sda] {
                if line.held.take().is_some() {
                    line.hold();
                }
            }
        });
        settle();
        for pin in self.pins {
            pin.enable_external_interrupt();
        }
        driver
    }

    /// Number of events since the reset
    pub fn log_len(&self) -> usize {
        // The STOP condition can still be on its way
        delay(1_000);
        with_state(|state| {
            state.evaluate_signals();
            state.log_len
        })
    }

    /// An event since the reset
    pub fn log(&self, index: usize) -> Option<Event> {
        with_state(|state| state.log[..state.log_len].get(index).copied())
    }

    /// Check the events since the reset, except the ones at the start when the driver frees the bus
    pub fn check_log(&self, expected: impl Iterator<Item = Event>) {
        let len = self.log_len();
        let mut count = 0;
        while matches!(self.log(count), Some(Event::Void | Event::Stop)) {
            count += 1;
        }
        for event in expected {
            assert_eq!(self.log(count), Some(event), "event {} of {}", count, len);
            count += 1;
        }
        assert_eq!(self.log(count), None, "after {} events", count);
    }

    /// Check the events of a transfer which was cancelled, and of the next one, which wasn't
    #[cfg(feature = "efemb")]
    fn check_cancelled_log(
        &self,
        cancelled: impl Iterator<Item = Event>,
        next: impl Iterator<Item = Event>,
    ) {
        let len = self.log_len();
        // The driver frees the bus before each of the transfers
        let skip = |mut index| {
            while matches!(
                self.log(index),
                Some(Event::Incomplete | Event::Void | Event::Stop)
            ) {
                index += 1;
            }
            index
        };
        let mut index = skip(0);
        for expected in cancelled {
            match (self.log(index), expected) {
                // The acknowledge bit of the last one can be anything
                (Some(Event::Sent(a, _)), Event::Sent(b, _)) if a == b => index += 1,
                (Some(event), expected) if event == expected => index += 1,
                _ => break,
            }
        }
        index = skip(index);
        for expected in next {
            assert_eq!(
                self.log(index),
                Some(expected),
                "event {} of {}",
                index,
                len
            );
            index += 1;
        }
        assert_eq!(index, len);
    }
}

impl Drop for Slave {
    fn drop(&mut self) {
        self.reset(Fault::None);
        for pin in self.pins {
            pin.disable_external_interrupt();
        }
    }
}

/// Direction of an operation
#[derive(Clone, Copy, PartialEq, Eq, Format)]
pub enum Direction {
    Write,
    Read,
}
use Direction::{Read, Write};

/// Operations of a transfer, and the number of bytes of each of them
pub type Sizes = &'static [(Direction, usize)];

const MAX_OPERATIONS: usize = 10;

/// Transfers with all the paths of the drivers
pub const TRANSFERS: &[Sizes] = &[
    &[(Write, 0)],
    &[(Write, 1)],
    &[(Write, 2)],
    &[(Write, 3)],
    &[(Write, 8)],
    &[(Write, 40)],
    &[(Read, 1)],
    &[(Read, 2)],
    &[(Read, 3)],
    &[(Read, 8)],
    &[(Read, 40)],
    &[(Write, 1), (Read, 1)],
    &[(Write, 2), (Read, 19)],
    &[(Write, 0), (Read, 4)],
    &[(Read, 5), (Write, 4)],
    &[(Write, 20), (Read, 20), (Write, 21), (Read, 1)],
    &[
        (Write, 0),
        (Write, 2),
        (Write, 13),
        (Write, 1),
        (Read, 0),
        (Read, 1),
        (Read, 12),
        (Read, 0),
        (Write, 0),
        (Read, 3),
    ],
    &[
        (Read, 9),
        (Read, 10),
        (Read, 1),
        (Read, 11),
        (Write, 9),
        (Write, 10),
        (Write, 0),
        (Write, 1),
        (Write, 11),
        (Write, 0),
    ],
];

/// Run `transfer` with the operations of `sizes`, and check the bytes which it reads
pub fn with_operations<R>(
    sizes: Sizes,
    transfer: impl FnOnce(&mut [Operation<'_>]) -> Result<R, Error>,
) -> Result<R, Error> {
    let mut buffer = [0; 2_100];
    let mut written = 0;
    let mut rest = &mut buffer[..];
    let mut operations: [Operation; MAX_OPERATIONS] = core::array::from_fn(|i| {
        let (direction, size) = sizes.get(i).copied().unwrap_or((Write, 0));
        let (bytes, r) = take(&mut rest).split_at_mut(size);
        rest = r;
        match direction {
            Write => {
                bytes.fill_with(|| {
                    written += 1;
                    pattern(written - 1)
                });
                Operation::Write(bytes)
            }
            Read => Operation::Read(bytes),
        }
    });
    let result = transfer(&mut operations[..sizes.len()])?;

    let read = operations.iter().filter_map(|operation| match operation {
        Operation::Read(bytes) => Some(bytes.iter()),
        Operation::Write(_) => None,
    });
    for (i, byte) in read.flatten().enumerate() {
        assert_eq!(*byte, pattern(i), "byte {}", i);
    }
    Ok(result)
}

/// Events of a transfer without errors
pub fn events(sizes: Sizes) -> impl Iterator<Item = Event> {
    let (mut written, mut read) = (0, 0);
    sizes
        .chunk_by(|a, b| a.0 == b.0)
        .flat_map(move |part| {
            let direction = part[0].0;
            let size: usize = part.iter().map(|(_, size)| size).sum();
            let (first, counter) = match direction {
                Write => (written, &mut written),
                Read => (read, &mut read),
            };
            *counter += size;
            let start = Event::Start(ADDRESS << 1 | u8::from(direction == Read));
            core::iter::once(start).chain((0..size).map(move |i| match direction {
                Write => Event::Received(pattern(first + i)),
                Read => Event::Sent(pattern(first + i), i + 1 < size),
            }))
        })
        .chain([Event::Stop])
}

/// Transfers without errors: everything on the bus is as it should be
pub fn check_transfers(i2c: &mut impl I2c<Error = Error>, slave: &Slave, transfers: &[Sizes]) {
    for sizes in transfers {
        defmt::debug!("{}", sizes);
        slave.reset(Fault::None);
        unwrap!(with_operations(sizes, |operations| i2c.transaction(ADDRESS, operations)));
        slave.check_log(events(sizes));
    }
}

/// Transfers which are longer than a DMA transfer can be
pub const LONG_TRANSFERS: &[Sizes] = &[&[(Write, 2_060)], &[(Read, 2_060)], &[(Read, 2_053)]];

/// The slave stretches the clock for each byte. The whole transfer takes longer than the timeout, which is 5 ms.
pub fn check_slow(i2c: &mut impl I2c<Error = Error>, slave: &Slave) {
    let cycles = slave.core_clock / 1_000 * slave.slowdown * 3 / 2;
    for sizes in [&[(Write, 20)], &[(Read, 20)]] {
        slave.reset(Fault::Slow(cycles));
        assert_eq!(
            with_operations(sizes, |operations| i2c.transaction(ADDRESS, operations)),
            Ok(())
        );
        slave.check_log(events(sizes));
    }
}

/// A short transfer which must work, after one which doesn't
pub fn check_works(i2c: &mut impl I2c<Error = Error>, slave: &Slave) {
    check_transfers(i2c, slave, &[&[(Write, 2), (Read, 3)]]);
}

/// The slave doesn't acknowledge its address or a byte: the driver stops the transfer
pub fn check_no_acknowledge(i2c: &mut impl I2c<Error = Error>, slave: &Slave) {
    const SIZE: usize = 20;
    for sizes in [&[(Write, SIZE)][..], &[(Write, SIZE), (Read, 2)]] {
        for byte in [0, 1, 2, 3, 4, 10, SIZE - 1, SIZE] {
            slave.reset(Fault::NoAcknowledge(byte));
            // The bytes which are read stay 0, so this can't use `with_operations`
            let bytes: [u8; SIZE] = core::array::from_fn(pattern);
            let result = match sizes {
                [_] => i2c.write(ADDRESS, &bytes),
                _ => i2c.write_read(ADDRESS, &bytes, &mut [0; 2]),
            };
            let source = match byte {
                0 => NoAcknowledgeSource::Address,
                _ => NoAcknowledgeSource::Data,
            };
            assert_eq!(result, Err(Error::NoAcknowledge(source)), "byte {}", byte);
            slave.check_log(events(&[(Write, SIZE)]).take(1 + byte).chain([Event::Stop]));
        }
        check_works(i2c, slave);
    }

    // The driver only notices it after the repeated START condition
    slave.reset(Fault::NoAcknowledge(3));
    assert_eq!(
        i2c.write_read(ADDRESS, &[pattern(0), pattern(1)], &mut [0; 2]),
        Err(Error::NoAcknowledge(NoAcknowledgeSource::Address))
    );
    slave.check_log(
        events(&[(Write, 2), (Read, 2)])
            .take(4)
            .chain([Event::Stop]),
    );

    slave.reset(Fault::None);
    let absent = Err(Error::NoAcknowledge(NoAcknowledgeSource::Address));
    assert_eq!(i2c.write(ABSENT, &[]), absent);
    assert_eq!(i2c.read(ABSENT, &mut [0; 30]), absent);
    slave.check_log(
        [
            Event::Start(ABSENT << 1),
            Event::Stop,
            Event::Start(ABSENT << 1 | 1),
            Event::Stop,
        ]
        .into_iter(),
    );
    check_works(i2c, slave);
}

/// Requests which the driver refuses, without any change on the bus
pub fn check_refused(i2c: &mut impl I2c<Error = Error>, slave: &Slave) {
    slave.reset(Fault::None);
    assert_eq!(i2c.transaction(ADDRESS, &mut []), Ok(()));
    assert_eq!(i2c.write(0x80, &[1]), Err(Error::AddressOutOfRange));
    assert_eq!(i2c.read(ADDRESS, &mut []), Err(Error::EmptyRead));
    assert_eq!(
        i2c.write_read(ADDRESS, &[1], &mut []),
        Err(Error::EmptyRead)
    );
    slave.check_log([].into_iter());
    check_works(i2c, slave);
}

/// Bits at which something goes wrong in [`check_faults`]: during the address, at its end, in the first bytes, and later
const FAULT_BITS: [usize; 9] = [1, 5, 9, 10, 14, 18, 19, 33, 100];

/// The configuration for [`check_faults`]
pub fn short_timeout() -> Config {
    Config::default()
        .with_pull_ups(true)
        .with_timeout(Duration::from_millis(5))
}

/// The slave holds a line, or generates a STOP condition in the middle of a byte
///
/// `i2c` has the configuration [`short_timeout`].
pub fn check_faults(i2c: &mut impl I2c<Error = Error>, slave: &Slave) {
    const SIZE: usize = 20;
    let mut read = [0; SIZE];

    for bit in FAULT_BITS {
        for direction in [Write, Read] {
            let mut transfer = || match direction {
                Write => i2c.write(ADDRESS, &[0xFF; SIZE]),
                Read => i2c.read(ADDRESS, &mut read),
            };

            slave.reset(Fault::HoldScl(bit));
            let start = DWT::cycle_count();
            assert_eq!(transfer(), Err(Error::Timeout), "{} {}", direction, bit);
            let cycles = DWT::cycle_count().wrapping_sub(start) / slave.slowdown;
            let us = cycles / (slave.core_clock / 1_000_000);
            // It can be twice as long
            assert!((5_000..16_000).contains(&us), "{} us", us);
            // The line is still low
            assert_eq!(transfer(), Err(Error::Bus));
            check_works(i2c, slave);
        }

        // The bits of the address which are 0 come from the driver, and so do the acknowledge bits of a read transfer
        slave.reset(Fault::HoldSda(bit));
        let result = i2c.write(ADDRESS, &[0xFF; SIZE]);
        assert_eq!(result, Err(Error::ArbitrationLoss), "bit {}", bit);
        // Nothing to do, so it doesn't fail either
        assert_eq!(i2c.transaction(ADDRESS, &mut []), Ok(()));
        check_works(i2c, slave);
    }

    // The slave sends 0 and 1 at these bits
    for (low, high) in [(11, 10), (31, 30), (102, 100)] {
        slave.reset(Fault::Stop(low));
        let result = i2c.read(ADDRESS, &mut read);
        assert_eq!(result, Err(Error::Bus), "bit {}", low);
        check_works(i2c, slave);

        // The I2C doesn't notice this one, but the driver must not hang
        slave.reset(Fault::Start(high));
        let result = i2c.read(ADDRESS, &mut read);
        defmt::debug!("START condition at bit {}: {}", high, result);
        check_works(i2c, slave);
    }
}

/// Drop the future at each moment of a transfer: the next one must work, with the same driver and with a new one
///
/// The slave must not receive anything but the bytes which the driver has sent until then.
#[cfg(feature = "efemb")]
pub fn check_cancel<D>(mut new: impl FnMut() -> D, slave: &Slave)
where
    D: embedded_hal_async::i2c::I2c<Error = Error> + I2c<Error = Error>,
{
    use crate::block::{block_on_for, BlockOn};

    const CANCELLED: [Sizes; 3] = [
        &[(Write, 12)],
        &[(Read, 12)],
        &[(Write, 3), (Read, 1), (Write, 1), (Read, 10)],
    ];
    const NEXT: Sizes = &[(Write, 2), (Read, 3)];

    let mut i2c = new();
    for sizes in CANCELLED {
        let mut count = 0;
        // A prime number, so that all the moments of a bit are reached
        for cycles in (0..).step_by(503) {
            slave.reset(Fault::None);
            let result = with_operations(sizes, |operations| {
                let transfer =
                    embedded_hal_async::i2c::I2c::transaction(&mut i2c, ADDRESS, operations);
                block_on_for(transfer, cycles).unwrap_or(Err(CANCELLED_ERROR))
            });
            if result.is_ok() {
                break;
            }
            assert_eq!(result, Err(CANCELLED_ERROR));

            count += 1;
            if count % 3 == 2 {
                // As after a reset of the chip
                i2c = slave.replace_driver(i2c, &mut new);
            }
            let result = with_operations(NEXT, |operations| match count % 3 {
                1 => BlockOn(&mut i2c).transaction(ADDRESS, operations),
                _ => I2c::transaction(&mut i2c, ADDRESS, operations),
            });
            assert_eq!(result, Ok(()), "after {} cycles of {}", cycles, sizes);
            slave.check_cancelled_log(events(sizes), events(NEXT));
        }
        defmt::info!("cancelled {} times: {}", count, sizes);
    }
}

/// Stands for a cancelled transfer
#[cfg(feature = "efemb")]
const CANCELLED_ERROR: Error = Error::AddressOutOfRange;
