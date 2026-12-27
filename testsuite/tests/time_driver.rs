//! Embassy time driver clock configuration tests

#![no_std]
#![no_main]

defmt::timestamp!("{=u64:us}", { embassy_time::Instant::now().as_micros() });

#[embedded_test::tests]
mod tests {
    use cortex_m::peripheral::DWT;
    use defmt::{assert, info};
    use defmt_rtt as _;
    use efm32_hal::{
        cmu::{ClockConfig, LfClockSource},
        Config,
    };
    use embassy_time::Timer;

    const HFXO: u32 = 40_000_000;

    fn init(lfa: Option<LfClockSource>) {
        let mut core = unsafe { cortex_m::Peripherals::steal() };
        core.DCB.enable_trace();
        core.DWT.enable_cycle_counter();
        efm32_hal::init(Config {
            clocks: ClockConfig {
                lfa,
                ..ClockConfig::hfxo(HFXO)
            },
        });
    }

    /// Error of a 500 ms embassy delay measured with the HFXO, in parts per million
    async fn delay_error_ppm() -> u32 {
        const DELAY_MS: u32 = 500;
        // Start on a tick
        Timer::after_ticks(1).await;
        let start = DWT::cycle_count();
        // Busy wait, since the cycle counter stops while the executor sleeps
        let end =
            embassy_time::Instant::now() + embassy_time::Duration::from_millis(DELAY_MS as u64);
        while embassy_time::Instant::now() < end {}
        let cycles = DWT::cycle_count().wrapping_sub(start);
        let expected = HFXO / 1_000 * DELAY_MS;
        let ppm = (cycles.abs_diff(expected) as u64 * 1_000_000 / expected as u64) as u32;
        info!("off by {} ppm", ppm);
        ppm
    }

    /// The internal oscillator is used by default (datasheet: up to 7 %)
    #[test]
    #[timeout(5)]
    async fn default_clock() {
        init(None);
        assert!(delay_error_ppm().await < 80_000);
    }

    #[test]
    #[timeout(5)]
    async fn crystal_clock() {
        init(Some(LfClockSource::LfXO(32_768)));
        assert!(delay_error_ppm().await < 500);
    }

    #[test]
    #[should_panic]
    #[timeout(5)]
    fn mismatched_clock() {
        init(Some(LfClockSource::UlfRco));
    }
}
