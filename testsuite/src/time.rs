//! Checks for the embassy time driver
//!
//! `efemb` selects LETIMER0 at 32768 Hz as the time driver of the HAL. The features `td-letim0-1k`, `td-rtcc-32k` and
//! `td-rtcc-1k` select one of the other three instead.

use cortex_m::peripheral::DWT;
use defmt::info;
use efm32_s1_hal::cmu::{ClockConfig, Cmu, LfClockSource};
use embassy_time::{Duration, Instant, Timer, TICK_HZ};

/// [`crate::clock_config`], with `source` as the clock of the timer of the time driver
pub fn clock_config(source: Option<LfClockSource>) -> ClockConfig {
    ClockConfig {
        #[cfg(feature = "_td-letim0")]
        lfa: source,
        #[cfg(feature = "_td-rtcc")]
        lfe: source,
        ..crate::clock_config()
    }
}

/// An oscillator whose frequency isn't the tick rate of the time driver
pub fn other_source() -> LfClockSource {
    match TICK_HZ {
        1_000 => LfClockSource::LfRco,
        _ => LfClockSource::UlfRco,
    }
}

/// Error of an embassy delay compared to the core clock, in parts per million
///
/// Initializes the HAL, with `source` as the clock of the time driver.
pub async fn delay_error_ppm(source: Option<LfClockSource>) -> u32 {
    const DELAY_MS: u32 = 500;

    crate::enable_cycle_counter();
    let p = efm32_s1_hal::init(efm32_s1_hal::Config {
        clocks: clock_config(source),
        deep_sleep: true,
        supply: crate::SUPPLY,
    });
    let expected = Cmu::new(p.Cmu).freeze().hf_core_clk() / 1_000 * DELAY_MS;

    // Start on a tick
    Timer::after_ticks(1).await;
    let start = DWT::cycle_count();
    // Busy wait, since the cycle counter stops while the executor sleeps
    let end = Instant::now() + Duration::from_millis(DELAY_MS as u64);
    while Instant::now() < end {}
    let cycles = DWT::cycle_count().wrapping_sub(start);

    let ppm = (cycles.abs_diff(expected) as u64 * 1_000_000 / expected as u64) as u32;
    info!("off by {} ppm", ppm);
    ppm
}
