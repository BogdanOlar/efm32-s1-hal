//! Embassy time driver tests

#![no_std]
#![no_main]

#[embedded_test::tests]
mod tests {
    use defmt::assert;
    use efm32_s1_hal::cmu::{ClockConfig, LfClockSource};
    use testsuite::time::delay_error_ppm;

    /// The LFRCO is used by default (datasheet: up to 7 %). The core clock may come from the HFRCO (2.5 %).
    #[test]
    #[timeout(5)]
    async fn default_clock() {
        assert!(delay_error_ppm(None).await < 105_000);
    }

    /// `init()` refuses a clock which doesn't match the tick rate of the time driver
    #[test]
    #[should_panic]
    #[timeout(5)]
    fn mismatched_clock() {
        efm32_s1_hal::init(efm32_s1_hal::Config {
            clocks: ClockConfig {
                lfa: Some(LfClockSource::UlfRco),
                ..testsuite::clock_config()
            },
            ..Default::default()
        });
    }
}
