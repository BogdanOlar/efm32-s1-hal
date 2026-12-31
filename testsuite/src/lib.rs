//! Shared code of the on-device tests
//!
//! There are two kinds of tests:
//!   - the chip tests, in `tests/`, only need the chip. They use its peripherals through the names of [`chip`], so that
//!     they can run on all the chips.
//!   - the board tests, in `tests/board/`, need the hardware which is described in `board`: crystals, sensors, etc.

#![no_std]

use defmt_rtt as _;
use efm32_s1_hal::{cmu::ClockConfig, emu::Supply, Peripherals};

// The first one, since the others use its macros
#[cfg_attr(feature = "efm32pg1b", path = "chip/efm32pg1b.rs")]
#[cfg_attr(feature = "efm32gg11b", path = "chip/efm32gg11b.rs")]
#[macro_use]
pub mod chip;

#[cfg(feature = "efemb")]
pub mod block;
pub mod buf;
#[cfg(feature = "efemb")]
pub mod counter;
#[cfg(feature = "_csen")]
pub mod csen;
#[cfg(feature = "_profile")]
pub mod executor;
pub mod i2c;
pub mod leuart;
pub mod pin;
pub mod race;
pub mod spi;
#[cfg(feature = "_td")]
pub mod time;
pub mod uart;

#[cfg(feature = "_board")]
#[cfg_attr(feature = "slstk3401a", path = "board/slstk3401a.rs")]
#[cfg_attr(feature = "slstk3701a", path = "board/slstk3701a.rs")]
pub mod board;

// The time is 0 until `efm32_s1_hal::init()` starts the embassy time driver
#[cfg(feature = "_td")]
defmt::timestamp!("{=u64:us}", { embassy_time::Instant::now().as_micros() });

/// Initialize the HAL with [`clock_config`] and [`SUPPLY`], and with deep sleep
///
/// An async driver which doesn't keep the chip in EM1 when it needs to never gets to the end of its transfer.
pub fn init() -> Peripherals {
    efm32_s1_hal::init(efm32_s1_hal::Config {
        clocks: clock_config(),
        deep_sleep: true,
        supply: SUPPLY,
    })
}

/// Clock configuration of the tests: the crystal of the board, or an internal oscillator if the board isn't known
///
/// The chip tests must pass with both.
pub fn clock_config() -> ClockConfig {
    #[cfg(feature = "_board")]
    return ClockConfig::hfxo(board::HFXO);

    #[cfg(not(feature = "_board"))]
    return ClockConfig::default();
}

/// Supply voltage of the tests: the DC-DC converter of the board, or the setting which works with every board if it isn't known
#[cfg(feature = "_board")]
pub const SUPPLY: Supply = board::SUPPLY;
#[cfg(not(feature = "_board"))]
pub const SUPPLY: Supply = Supply::Unconfigured;

/// Highest frequency of the core clock with [`clock_config`], for delays which may be longer
pub const CORE_CLOCK_MAX: u32 = 50_000_000;

/// Enable the core cycle counter (`DWT::cycle_count()`)
pub fn enable_cycle_counter() {
    // SAFETY: nothing else in the tests uses these two core peripherals
    let mut core = unsafe { cortex_m::Peripherals::steal() };
    core.DCB.enable_trace();
    core.DWT.enable_cycle_counter();
}
