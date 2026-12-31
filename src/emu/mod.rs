//! Energy Management Unit: how deeply the chip sleeps, and its supply voltage
//!
//! The CPU sleeps while it waits for an interrupt, for example each time when the Embassy executor has nothing to do. The rest of
//! the chip is in one of these energy modes meanwhile:
//!
//! | Mode | What still runs                                    | Current of our kits   | Used if                                 |
//! |------|----------------------------------------------------|-----------------------|-----------------------------------------|
//! | EM1  | Everything except the CPU                          | about 1 mA            | [`Config::deep_sleep`] is off (default) |
//! | EM2  | The low frequency oscillators, and what uses them  | 3 to 11 µA            | it's on, and nothing needs more         |
//! | EM3  | The ULFRCO (1 kHz), and what uses it               | a little less         | also the LFXO and the LFRCO are off     |
//!
//! ```rust,ignore
//! let p = efm32_s1_hal::init(efm32_s1_hal::Config {
//!     deep_sleep: true,
//!     ..Default::default()
//! });
//! ```
//!
//! ## What keeps the chip in EM1
//!
//! With [`Config::deep_sleep`], the drivers choose between EM1 and EM2 while the program runs. These need the high frequency
//! clocks, so the chip only sleeps in EM1 as long as one of them is active:
//!
//! - a [`Timer`](crate::timer::Timer), from `start` to `stop`. A one-shot timer stops by itself, which the driver notices if
//!   the interrupt for its last tick is enabled.
//! - an output of a [`Pwm`](crate::timer::pwm::Pwm)
//! - a transfer of the [SPI](crate::usart::spi), the [I2C](crate::i2c) or the [DMA](crate::dma). After `SpiBus::write` of the
//!   blocking SPI driver, the transfer lasts until `flush`.
//! - a receiver of the [UART](crate::usart::uart), as long as it exists, and a transmitter while it sends. After `write` of the
//!   blocking driver, this lasts until `flush`.
//! - a driver of the [LEUART](crate::leuart), as long as it exists, if its clock isn't the LFXO or the LFRCO
//! - a [`WakeGuard`], for everything which the drivers can't know. That's the case for peripherals which are used without a driver
//!   of the HAL, and for the [PRS](crate::prs), whose signals don't reach their consumers in EM2 and EM3.
//! - the CPU clock, if it comes from the LFXO or the LFRCO. EM1 needs little then, and the CPU would wake up with another clock.
//!
//! [`blockers`] tells which of them are active at the moment, for example in a log. With the feature `profile-trace`,
//! `tools/live/live.py` shows them over time.
//!
//! The other drivers also work in EM2, and can wake up the CPU: the external interrupts of the [pins](crate::gpio::exti), the edges
//! of the [comparators](crate::acmp), the [`timer_le`](crate::timer_le), the [`rtcc`](crate::rtcc), and the [`leuart`](crate::leuart)
//! if its clock comes from the LFXO or the LFRCO.
//!
//! ## EM3
//!
//! This isn't a separate setting: EM3 is EM2 without the LFXO and the LFRCO, so the chip is in it if no clock comes from these
//! two. With Embassy, this takes a time driver at 1 kHz, such as `efemb-timdrv-letim0-hz-1_000`. The ULFRCO is much less accurate
//! than the others: all the delays can be off by more than 10 %.
//!
//! ## Waking up
//!
//! With the HFRCO, the CPU continues within about 10 µs. With a crystal (HFXO), it has to wait until the crystal is stable, which
//! takes about 0.5 ms and needs more current than the HFRCO. A program which mostly sleeps needs less with the HFRCO.
//!
//! ## Supply voltage
//!
//! How much current the chip needs also depends on [`Config::supply`], which has to fit the board. The default works with every
//! board, but only for up to 20 mA. With the DC-DC converter, our kits need 15 to 35 % less while the CPU is active, and the
//! EFM32PG1B 3 instead of 10 µA in EM2. [`Supply`] describes all the settings.
//!
//! ## Debugging
//!
//! - While a debug probe is connected, the high frequency clocks keep running in EM2 and EM3 (RM 5.3.2). The program does the same,
//!   but the chip needs about as much current as in EM1.
//! - EFM32PG1B and EFM32JG1B: the probe reads the RAM as 0 in EM2 and EM3, so `probe-rs` soon stops showing the logs of
//!   `defmt-rtt`. To see them, only allow deep sleep if the program was started without a debugger:
//!   `deep_sleep: !cortex_m::peripheral::DCB::is_debugger_attached()`.
//! - Use the feature `disable-blocking-mode` of `defmt-rtt`. Without it, the program stops as soon as the buffer of the logs is full,
//!   if `probe-rs` doesn't read them any more.
//! - EFM32PG1B, EFM32JG1B, and revision A of the EFM32PG12B and EFM32JG12B: the chip can lock up if it enters EM2 while a probe is
//!   connected and the DMA is in use (errata EMU_E209).
//!
//! ## High temperatures
//!
//! The EFM32PG1B and EFM32JG1B need other settings above 65 °C, and again above 80 °C (errata EMU_E201, EMU_E210 and EMU_E215).
//! Otherwise they can reset when they enter or leave EM2 or EM3, and their analog peripherals and the voltage of their DC-DC converter
//! are less accurate. The HAL only applies the settings for up to 65 °C.
//!
//! [`Config::deep_sleep`]: crate::Config::deep_sleep
//! [`Config::supply`]: crate::Config::supply

pub(crate) mod supply;
#[cfg(dcdc)]
pub use supply::Capacitor;
pub use supply::Supply;

use core::cell::Cell;
#[cfg(feature = "profile-trace")]
use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
use cortex_m::{asm::dsb, peripheral::SCB};
use critical_section::Mutex;

/// Keeps the chip out of EM2 and EM3 as long as it exists, see the [module documentation](self)
///
/// The CPU still sleeps, but only in EM1. There can be several guards at the same time.
///
/// ```rust,ignore
/// let guard = WakeGuard::new();
/// // Something which needs the high frequency clocks, and which the drivers of the HAL don't know about
/// drop(guard);
/// ```
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[must_use = "the chip only stays out of EM2 and EM3 as long as the guard exists"]
pub struct WakeGuard {
    _private: (),
}

impl WakeGuard {
    /// Create a guard
    pub fn new() -> Self {
        update(GUARDS, |count| count + 1);
        Self { _private: () }
    }
}

impl Default for WakeGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for WakeGuard {
    fn drop(&mut self) {
        update(GUARDS, |count| count - 1);
    }
}

/// What can need the high frequency clocks while the CPU sleeps
///
/// A driver calls [`HfUser::start`] before its peripheral starts to work, and [`HfUser::stop`] when it's done. Several calls of the
/// same function in a row are fine. The peripherals which only work while the CPU waits for them don't need this.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub(crate) enum HfUser {
    /// DMA channel
    Dma(u8),
    /// The CPU clock, if it comes from the LFXO or the LFRCO. The CPU would wake up with the HFRCO instead (RM 10.3.2.3)
    SlowCpu,
    Timer(usize),
    /// A transfer of the SPI, or the UART while it sends
    Usart(usize),
    /// A receiver of the UART, as long as it exists
    UartRx(usize),
    /// A transfer of the async driver
    #[cfg(feature = "_efemb")]
    I2c(usize),
    /// A transmitter whose clock would stop in EM2
    LeUartTx(usize),
    /// A receiver whose clock would stop in EM2
    LeUartRx(usize),
    /// The timer of the capacitive sense module, whose clock would stop in EM2
    #[cfg(all(csen, feature = "_efemb"))]
    Csen,
}

impl HfUser {
    #[inline]
    pub(crate) fn start(self) {
        let (word, bit) = self.position();
        update(word, |users| users | bit);
    }

    #[inline]
    pub(crate) fn stop(self) {
        let (word, bit) = self.position();
        update(word, |users| users & !bit);
    }

    /// Its word of [`REASONS`], and its bit there
    #[inline(always)]
    const fn position(self) -> (usize, u32) {
        match self {
            // There are up to 24 channels
            Self::Dma(channel) => (CHANNELS, 1 << channel),
            Self::Timer(index) => (PERIPHERALS, 1 << (TIMERS + index as u32)),
            #[cfg(feature = "_efemb")]
            Self::I2c(index) => (PERIPHERALS, 1 << (I2CS + index as u32)),
            Self::LeUartTx(index) => (PERIPHERALS, 1 << (LEUART_TXS + index as u32)),
            Self::LeUartRx(index) => (PERIPHERALS, 1 << (LEUART_RXS + index as u32)),
            Self::SlowCpu => (PERIPHERALS, SLOW_CPU),
            Self::Usart(index) => (USARTS, 1 << index),
            Self::UartRx(index) => (USARTS, 1 << (UART_RXS + index as u32)),
            #[cfg(all(csen, feature = "_efemb"))]
            Self::Csen => (USARTS, CSEN),
        }
    }
}

/// Keeps the chip out of EM2 and EM3 for a driver as long as it exists. Unlike with a [`WakeGuard`], [`blockers`] names the driver
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[must_use = "the chip only stays out of EM2 and EM3 as long as the guard exists"]
pub(crate) struct HfGuard(HfUser);

impl HfGuard {
    /// There can only be one for each user at a time
    pub(crate) fn new(user: HfUser) -> Self {
        user.start();
        Self(user)
    }
}

impl Drop for HfGuard {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Number of words of [`REASONS`]
pub(crate) const REASON_WORDS: usize = 4;

/// Why the chip can't enter EM2 or EM3. It can if all of them are 0
///
/// The profiler writes the lowest 26 bits of each word to its trace, and `tools/live/live.py` knows what they mean.
static REASONS: Mutex<[Cell<u32>; REASON_WORDS]> = Mutex::new([
    Cell::new(0),
    Cell::new(DISABLED),
    Cell::new(0),
    Cell::new(0),
]);

/// Word of [`REASONS`]: the active DMA channels, one per bit
const CHANNELS: usize = 0;
/// Word of [`REASONS`]: the active timers, I2Cs and LEUARTs, one per bit from the positions below on, [`SLOW_CPU`] and [`DISABLED`]
const PERIPHERALS: usize = 1;
/// Word of [`REASONS`]: the active USARTs, one per bit, from [`UART_RXS`] on the ones with a UART receiver, and [`CSEN`]
const USARTS: usize = 2;
/// Word of [`REASONS`]: number of [`WakeGuard`]s
const GUARDS: usize = 3;

/// First bit of [`PERIPHERALS`] for the timers, and how many there can be
const TIMERS: u32 = 0;
const TIMER_BITS: u32 = 16;
/// The same for the I2Cs
const I2CS: u32 = 16;
const I2C_BITS: u32 = 4;
/// The same for the LEUARTs: their transmitters, then their receivers
const LEUART_TXS: u32 = 20;
const LEUART_RXS: u32 = 22;
const LEUART_BITS: u32 = 2;
/// Bit of [`PERIPHERALS`]: see [`HfUser::SlowCpu`]
const SLOW_CPU: u32 = 1 << 24;
/// Bit of [`PERIPHERALS`]: [`crate::Config::deep_sleep`] is off
const DISABLED: u32 = 1 << 25;
/// First bit of [`USARTS`] for the receivers, which is also the number of bits for each of the two kinds
const UART_RXS: u32 = 12;
/// Bit of [`USARTS`]: see [`Blocker::Csen`]
#[cfg(csen)]
const CSEN: u32 = 1 << 24;

/// Something which keeps the chip out of EM2 and EM3, so that it only sleeps in EM1. See [`blockers`]
///
/// With `{}`, it's formatted as its name: `TIMER0`, `UART0 receiver`, `DMA channel 1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Blocker {
    /// [`Config::deep_sleep`](crate::Config::deep_sleep) is off. The other ones only matter once it's on
    DeepSleepOff,
    /// The CPU clock comes from the LFXO or the LFRCO
    SlowCpuClock,
    /// A [`Timer`](crate::timer::Timer) runs, or an output of a [`Pwm`](crate::timer::pwm::Pwm) is on. Number of the TIMER
    Timer(u8),
    /// A transfer of the [SPI](crate::usart::spi), or the [UART](crate::usart::uart) sends. Number of the USART: the UARTs
    /// come after the USARTs, so with 6 USARTs, `6` is UART0
    Usart(u8),
    /// A receiver of the [UART](crate::usart::uart) exists. Number of the USART, as for [`Blocker::Usart`]
    UartRx(u8),
    /// A transfer of the async [I2C](crate::i2c) driver. Number of the I2C
    I2c(u8),
    /// A [LEUART](crate::leuart) driver exists, and its clock would stop in EM2. Number of the LEUART
    LeUart(u8),
    /// `Csen::wait` of [`csen`](crate::csen) runs, and the clock of its timer would stop in EM2
    #[cfg(csen)]
    Csen,
    /// A transfer of the [DMA](crate::dma). Number of the channel
    Dma(u8),
    /// This many [`WakeGuard`]s exist
    WakeGuards(u32),
}

impl Blocker {
    /// Name and number of the USART or UART with this number of the HAL
    fn usart(index: u8) -> (&'static str, u8) {
        match index.checked_sub(crate::chip::USART_COUNT as u8) {
            Some(uart) => ("UART", uart),
            None => ("USART", index),
        }
    }
}

impl core::fmt::Display for Blocker {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match *self {
            Self::DeepSleepOff => f.write_str("deep sleep is off"),
            Self::SlowCpuClock => f.write_str("slow CPU clock"),
            Self::Timer(index) => write!(f, "TIMER{index}"),
            Self::Usart(index) => {
                let (name, number) = Self::usart(index);
                write!(f, "{name}{number}")
            }
            Self::UartRx(index) => {
                let (name, number) = Self::usart(index);
                write!(f, "{name}{number} receiver")
            }
            Self::I2c(index) => write!(f, "I2C{index}"),
            Self::LeUart(index) => write!(f, "LEUART{index}"),
            #[cfg(csen)]
            Self::Csen => f.write_str("CSEN"),
            Self::Dma(channel) => write!(f, "DMA channel {channel}"),
            Self::WakeGuards(1) => f.write_str("1 WakeGuard"),
            Self::WakeGuards(count) => write!(f, "{count} WakeGuards"),
        }
    }
}

#[cfg(feature = "defmt")]
impl defmt::Format for Blocker {
    fn format(&self, f: defmt::Formatter) {
        match *self {
            Self::DeepSleepOff => defmt::write!(f, "deep sleep is off"),
            Self::SlowCpuClock => defmt::write!(f, "slow CPU clock"),
            Self::Timer(index) => defmt::write!(f, "TIMER{=u8}", index),
            Self::Usart(index) => {
                let (name, number) = Self::usart(index);
                defmt::write!(f, "{=str}{=u8}", name, number)
            }
            Self::UartRx(index) => {
                let (name, number) = Self::usart(index);
                defmt::write!(f, "{=str}{=u8} receiver", name, number)
            }
            Self::I2c(index) => defmt::write!(f, "I2C{=u8}", index),
            Self::LeUart(index) => defmt::write!(f, "LEUART{=u8}", index),
            #[cfg(csen)]
            Self::Csen => defmt::write!(f, "CSEN"),
            Self::Dma(channel) => defmt::write!(f, "DMA channel {=u8}", channel),
            Self::WakeGuards(1) => defmt::write!(f, "1 WakeGuard"),
            Self::WakeGuards(count) => defmt::write!(f, "{=u32} WakeGuards", count),
        }
    }
}

/// What kept the chip out of EM2 and EM3 when [`blockers`] was called: an iterator over each [`Blocker`]
///
/// With `{}`, it's formatted as the list of their names: `[TIMER0, DMA channel 1]`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Blockers {
    words: [u32; REASON_WORDS],
    /// The next bit to look at, counted through all the words
    position: u32,
}

impl Blockers {
    /// Whether there is none left. If none was taken out yet, the chip can then enter EM2 or EM3
    pub fn is_empty(&self) -> bool {
        let mut rest = *self;
        rest.next().is_none()
    }

    /// The words of [`REASONS`], for the trace of the profiler
    #[cfg(feature = "profile-trace")]
    pub(crate) fn words(&self) -> [u32; REASON_WORDS] {
        self.words
    }

    /// The blocker of a bit, if there is one
    fn blocker(&self, word: usize, bit: u32) -> Option<Blocker> {
        let is_set = |word: usize, bit: u32| self.words[word] & (1 << bit) != 0;
        if word == GUARDS {
            let count = self.words[GUARDS];
            return (bit == 0 && count > 0).then_some(Blocker::WakeGuards(count));
        }
        if !is_set(word, bit) {
            return None;
        }
        // The number of an instance whose bits start here
        let within = |first: u32, count: u32| {
            (first..first + count)
                .contains(&bit)
                .then(|| (bit - first) as u8)
        };
        match word {
            CHANNELS => Some(Blocker::Dma(bit as u8)),
            #[cfg(csen)]
            USARTS if 1 << bit == CSEN => Some(Blocker::Csen),
            USARTS => within(0, UART_RXS)
                .map(Blocker::Usart)
                .or(within(UART_RXS, UART_RXS).map(Blocker::UartRx)),
            _ if 1 << bit == DISABLED => Some(Blocker::DeepSleepOff),
            _ if 1 << bit == SLOW_CPU => Some(Blocker::SlowCpuClock),
            _ => within(TIMERS, TIMER_BITS)
                .map(Blocker::Timer)
                .or(within(I2CS, I2C_BITS).map(Blocker::I2c))
                .or(within(LEUART_TXS, LEUART_BITS).map(Blocker::LeUart))
                // Only once for a LEUART with both
                .or(within(LEUART_RXS, LEUART_BITS)
                    .filter(|index| !is_set(PERIPHERALS, LEUART_TXS + *index as u32))
                    .map(Blocker::LeUart)),
        }
    }
}

impl Iterator for Blockers {
    type Item = Blocker;

    fn next(&mut self) -> Option<Blocker> {
        while self.position < 32 * REASON_WORDS as u32 {
            let (word, bit) = ((self.position / 32) as usize, self.position % 32);
            self.position += 1;
            if let Some(blocker) = self.blocker(word, bit) {
                return Some(blocker);
            }
        }
        None
    }
}

impl core::fmt::Debug for Blockers {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.debug_list().entries(*self).finish()
    }
}

impl core::fmt::Display for Blockers {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.write_str("[")?;
        for (n, blocker) in self.enumerate() {
            write!(f, "{}{blocker}", if n > 0 { ", " } else { "" })?;
        }
        f.write_str("]")
    }
}

#[cfg(feature = "defmt")]
impl defmt::Format for Blockers {
    fn format(&self, f: defmt::Formatter) {
        // `write!` can only be called once, so the list becomes a slice. More at the same time are unlikely
        let mut list = [Blocker::DeepSleepOff; 16];
        let mut rest = *self;
        let count = list
            .iter_mut()
            .zip(&mut rest)
            .map(|(item, blocker)| *item = blocker)
            .count();
        match rest.is_empty() {
            true => defmt::write!(f, "{}", list[..count]),
            false => defmt::write!(f, "{} and more", list[..count]),
        }
    }
}

/// What keeps the chip out of EM2 and EM3 right now, so that the CPU would only sleep in EM1
///
/// This is for finding out why a program needs more current than expected. It's empty if the chip can enter EM2 or EM3.
///
/// ```rust,ignore
/// // "[TIMER0, DMA channel 1]"
/// info!("{}", emu::blockers());
/// if emu::blockers().any(|blocker| matches!(blocker, Blocker::Timer(_))) {
///     // A timer still runs
/// }
/// ```
///
/// With the feature `profile-trace`, `tools/live/live.py` shows from when to when each of them was there.
pub fn blockers() -> Blockers {
    critical_section::with(|cs| Blockers {
        words: REASONS.borrow(cs).each_ref().map(Cell::get),
        position: 0,
    })
}

/// Whether [`REASONS`] have changed since the profiler asked the last time
#[cfg(feature = "profile-trace")]
static HAVE_CHANGED: AtomicBool = AtomicBool::new(true);

/// Whether [`blockers`] may return something else than at the last call of this. Has to be called in a critical section
#[cfg(feature = "profile-trace")]
#[inline]
pub(crate) fn have_blockers_changed() -> bool {
    let have_changed = HAVE_CHANGED.load(Relaxed);
    if have_changed {
        HAVE_CHANGED.store(false, Relaxed);
    }
    have_changed
}

/// Allow deep sleep from now on
pub(crate) fn enable_deep_sleep() {
    update(PERIPHERALS, |users| users & !DISABLED);
}

/// Change a word of [`REASONS`], and choose the mode of the next sleep
///
/// The CPU enters EM2 or EM3 instead of EM1 if `SLEEPDEEP` is set (RM 9.3.2.2). It's always up to date, so it doesn't matter who
/// executes the `wfe` or `wfi`. If deep sleep isn't enabled, the bit belongs to the user.
#[inline]
fn update(word: usize, change: impl FnOnce(u32) -> u32) {
    critical_section::with(|cs| {
        let reasons = REASONS.borrow(cs);
        let any = || reasons.iter().fold(0, |any, reason| any | reason.get()) != 0;

        let had_reason = any();
        let before = reasons[word].get();
        reasons[word].set(change(before));
        #[cfg(feature = "profile-trace")]
        trace_change(word, before, reasons[word].get());
        let has_reason = any();
        if had_reason != has_reason {
            set_sleepdeep(!has_reason);
        }
    });
}

/// Tell the profiler which reasons started or ended with a change of a word of [`REASONS`]. Has to be called in a critical section
#[cfg(feature = "profile-trace")]
#[inline]
fn trace_change(word: usize, before: u32, after: u32) {
    if before == after {
        return;
    }
    HAVE_CHANGED.store(true, Relaxed);
    // The guards are counted, and only the first and the last one are a change
    let bits = |value: u32| match word {
        GUARDS => (value != 0) as u32,
        _ => value,
    };
    let mut changed = bits(before) ^ bits(after);
    while changed != 0 {
        let bit = changed.trailing_zeros();
        changed &= changed - 1;
        crate::profile::blocker_changed(word, bit, bits(after) >> bit & 1 != 0);
    }
}

/// Has to be called in a critical section
fn set_sleepdeep(is_deep: bool) {
    const SLEEPDEEP: u32 = 1 << 2;

    // SAFETY: nothing else changes the register during the critical section
    unsafe {
        (*SCB::PTR).scr.modify(|scr| match is_deep {
            true => scr | SLEEPDEEP,
            false => scr & !SLEEPDEEP,
        });
    }
    // For the next `wfe` or `wfi`
    dsb();
}
