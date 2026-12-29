//! Blocking SPI driver tests, in loopback mode

#![no_std]
#![no_main]

#[embedded_test::tests]
mod tests {
    use cortex_m::peripheral::DWT;
    use defmt::{assert, assert_eq, unwrap};
    use efm32_s1_hal::{
        cmu::{Cmu, HfPerClockPrescaler},
        peripherals,
        usart::spi::{
            BitOrder, Config, Divider, FrequencyError, Parts, SpiBlocking, MODE_0, MODE_1, MODE_2,
            MODE_3,
        },
        Peri, Peripherals,
    };
    use embedded_hal::spi::SpiBus;
    use testsuite::{
        buf::Buf,
        chip::{self, Spi0},
        peri,
        pin::{check_released, is_high},
        spi::{self, PATTERN},
    };

    type SpiAndCmu = (SpiBlocking<'static, Spi0>, Peri<'static, peripherals::Cmu>);

    #[init]
    fn init() -> SpiAndCmu {
        testsuite::enable_cycle_counter();
        let p = testsuite::init();
        let parts = Parts::new(
            peri!(p, SPI0),
            peri!(p, SPI0_CLK),
            peri!(p, SPI0_TX),
            peri!(p, SPI0_RX),
        );
        (SpiBlocking::new(parts, &spi::config()), p.Cmu)
    }

    #[test]
    #[timeout(10)]
    fn transfer((mut spi, _): SpiAndCmu) {
        spi::check_transfer([&mut spi]);
    }

    #[test]
    #[timeout(5)]
    fn write_read((mut spi, _): SpiAndCmu) {
        spi::check_write_read(&mut spi);
    }

    #[test]
    #[timeout(5)]
    fn transfer_in_place((mut spi, _): SpiAndCmu) {
        spi::check_transfer_in_place(&mut spi, chip::SPI0_REGS);
    }

    /// Transfers still work after changing the configuration. In loopback mode, they can't tell the modes and bit orders
    /// apart, since the transmitter and the receiver use the same ones.
    #[test]
    #[timeout(5)]
    fn set_config((mut spi, _): SpiAndCmu) {
        const LEN: usize = 16;
        let mut buf = Buf::<LEN>::new();

        for mode in [MODE_0, MODE_1, MODE_2, MODE_3] {
            for bit_order in [BitOrder::LsbFirst, BitOrder::MsbFirst] {
                for divider in [1, 8] {
                    let config = Config::new(mode, spi::divider(divider))
                        .with_bit_order(bit_order)
                        .with_loopback(true);
                    spi.set_config(&config);
                    unwrap!(spi.transfer(buf.clear(), &PATTERN[..LEN]));
                    buf.check(("divider", divider), 0..LEN, |i| PATTERN[i]);
                }
            }
        }
    }

    /// The divider for a frequency gives the highest frequency which isn't above it, and only the dividers which fit exist
    #[test]
    #[timeout(5)]
    fn frequency((mut spi, cmu): SpiAndCmu) {
        assert_eq!(Divider::new(0), Ok(Divider::MIN));
        assert_eq!(Divider::new(32_767), Ok(Divider::MAX));
        assert_eq!(Divider::new(32_768), Err(FrequencyError));

        let clocks = Cmu::new(cmu).freeze();
        let clock = clocks.hf_per_clk();
        let divider = |frequency| Divider::from_frequency(&clocks, frequency);
        assert_eq!(divider(0), Err(FrequencyError));
        assert_eq!(divider(u32::MAX), Ok(Divider::MIN));
        assert_eq!(divider(clock / 2), Ok(Divider::MIN));
        assert_eq!(divider(clock / 2 - 1), Divider::new(1));
        let lowest = Divider::MAX.frequency(&clocks);
        assert!(divider(lowest + 1).is_ok());
        assert_eq!(divider(lowest / 2), Err(FrequencyError));

        for frequency in [1_000_000, 123_456, 9_999] {
            let divider = unwrap!(divider(frequency));
            assert!(divider.frequency(&clocks) <= frequency);
            // The next faster one, without rounding
            let faster = 2 * u64::from(divider.get());
            assert!(u64::from(clock) > faster * u64::from(frequency));
        }

        // The largest divider is the slowest clock
        spi.set_config(&spi::config().with_divider(Divider::MAX));
        assert_eq!(chip::SPI0_REGS.clkdiv().read().div(), 32_767 << 5);

        // 3 bytes at 100 kHz. The peripheral clock isn't divided.
        let divider = unwrap!(divider(100_000));
        spi.set_config(&spi::config().with_divider(divider));
        let expected = 3 * 8 * (clock / divider.frequency(&clocks));
        let start = DWT::cycle_count();
        unwrap!(spi.write(&PATTERN[..3]));
        unwrap!(spi.flush());
        let cycles = DWT::cycle_count().wrapping_sub(start);
        assert!(
            (expected..expected + expected / 8).contains(&cycles),
            "{} instead of {} cycles",
            cycles,
            expected
        );
    }

    /// `flush` returns once all the bytes are sent, and `write` before that
    #[test]
    #[timeout(5)]
    fn flush_waits((mut spi, _): SpiAndCmu) {
        const DIVIDER: u32 = 200;
        /// Duration of 3 bytes. The peripheral clock isn't divided.
        const CYCLES: u32 = 3 * 8 * 2 * (DIVIDER + 1);

        spi.set_config(&spi::config().with_divider(spi::divider(DIVIDER)));
        let start = DWT::cycle_count();
        unwrap!(spi.write(&PATTERN[..3]));
        let written = DWT::cycle_count().wrapping_sub(start);
        unwrap!(spi.flush());
        let flushed = DWT::cycle_count().wrapping_sub(start);
        assert!(written < CYCLES, "{} of {} cycles", written, CYCLES);
        assert!(flushed >= CYCLES, "{} of {} cycles", flushed, CYCLES);
    }

    /// The sample delay moves the last sample behind the end of the transmission. The slow peripheral clock makes this
    /// long enough for the CPU to notice.
    #[test]
    #[timeout(5)]
    fn sms_delay((mut spi, cmu): SpiAndCmu) {
        const LEN: usize = 16;
        let mut buf = Buf::<LEN>::new();
        let prescaler = unwrap!(HfPerClockPrescaler::try_from_divider(64).ok());
        Cmu::new(cmu).with_hf_per_clk(prescaler).freeze();

        // Alone, then right after a `write`
        for written in [0, 3] {
            for mode in [MODE_0, MODE_1, MODE_2, MODE_3] {
                for delay in [false, true] {
                    spi.set_config(&spi::config().with_mode(mode).with_sms_delay(delay));
                    unwrap!(spi.write(&PATTERN[..written]));
                    unwrap!(spi.transfer(buf.clear(), &PATTERN[..LEN]));
                    buf.check(("written, delay", written, delay), 0..LEN, |i| PATTERN[i]);
                }
            }
        }
    }
    /// The pins can be used for something else after dropping the driver
    #[test]
    #[timeout(5)]
    fn drop_releases_pins((spi, _): SpiAndCmu) {
        // SAFETY: only the pins of the driver are used, after it's dropped
        let p = unsafe { Peripherals::steal() };
        // CLK is high between the transfers
        assert!(is_high(&peri!(p, SPI0_CLK))());
        drop(spi);
        check_released(peri!(p, SPI0_CLK));
        check_released(peri!(p, SPI0_TX));
        check_released(peri!(p, SPI0_RX));
    }
}
