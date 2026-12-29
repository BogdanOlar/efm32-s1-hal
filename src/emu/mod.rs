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
//! - a [`WakeGuard`], for everything which the drivers can't know. That's the case for peripherals which are used without a driver
//!   of the HAL, and for the [PRS](crate::prs), whose signals don't reach their consumers in EM2 and EM3.
//! - the CPU clock, if it comes from the LFXO or the LFRCO. EM1 needs little then, and the CPU would wake up with another clock.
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
#[derive(Clone, Copy)]
pub(crate) enum HfUser {
    /// DMA channel
    Dma(u8),
    /// The CPU clock, if it comes from the LFXO or the LFRCO. The CPU would wake up with the HFRCO instead (RM 10.3.2.3)
    SlowCpu,
    Timer(usize),
    Usart(usize),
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
            Self::Timer(index) => (OTHERS, 1 << index),
            Self::Usart(index) => (OTHERS, 1 << (16 + index)),
            Self::SlowCpu => (OTHERS, 1 << 30),
        }
    }
}

/// Bit of [`OTHERS`]: [`crate::Config::deep_sleep`] is off
const DISABLED: u32 = 1 << 31;

/// Why the chip can't enter EM2 or EM3. It can if all of them are 0
static REASONS: Mutex<[Cell<u32>; 3]> =
    Mutex::new([Cell::new(0), Cell::new(DISABLED), Cell::new(0)]);

/// Word of [`REASONS`]: the active DMA channels, one per bit
const CHANNELS: usize = 0;
/// Word of [`REASONS`]: the other [`HfUser`]s which are active, one per bit, and [`DISABLED`]
const OTHERS: usize = 1;
/// Word of [`REASONS`]: number of [`WakeGuard`]s
const GUARDS: usize = 2;

/// Allow deep sleep from now on
pub(crate) fn enable_deep_sleep() {
    update(OTHERS, |users| users & !DISABLED);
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
        reasons[word].set(change(reasons[word].get()));
        let has_reason = any();
        if had_reason != has_reason {
            set_sleepdeep(!has_reason);
        }
    });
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
