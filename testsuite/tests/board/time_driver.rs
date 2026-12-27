//! Embassy time driver tests with the crystals of the board

#![no_std]
#![no_main]

#[embedded_test::tests]
mod tests {
    use defmt::assert;
    use efm32_s1_hal::cmu::LfClockSource;
    use testsuite::{board::LFXO, time::delay_error_ppm};

    #[test]
    #[timeout(5)]
    async fn crystal_clock() {
        assert!(delay_error_ppm(Some(LfClockSource::LfXO(LFXO))).await < 500);
    }
}
