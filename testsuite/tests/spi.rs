//! Blocking SPI driver tests, in loopback mode

#![no_std]
#![no_main]

#[embedded_test::tests]
mod tests {
    use cortex_m::peripheral::DWT;
    use defmt::{assert, unwrap};
    use efm32_s1_hal::{
        cmu::{Cmu, HfPerClockPrescaler},
        peripherals,
        usart::spi::{BitOrder, Config, SpiBlocking, SpiParts},
        Peri, Peripherals,
    };
    use embedded_hal::spi::{SpiBus, MODE_0, MODE_1, MODE_2, MODE_3};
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
        let parts = SpiParts::new(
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
                    let config = Config::new(mode, divider)
                        .with_bit_order(bit_order)
                        .with_loopback(true);
                    spi.set_config(&config);
                    unwrap!(spi.transfer(buf.clear(), &PATTERN[..LEN]));
                    buf.check(("divider", divider), 0..LEN, |i| PATTERN[i]);
                }
            }
        }
    }

    /// `flush` returns once all the bytes are sent, and `write` before that
    #[test]
    #[timeout(5)]
    fn flush_waits((mut spi, _): SpiAndCmu) {
        const DIVIDER: u32 = 200;
        /// Duration of 3 bytes. The peripheral clock isn't divided.
        const CYCLES: u32 = 3 * 8 * 2 * (DIVIDER + 1);

        spi.set_config(&spi::config().with_divider(DIVIDER));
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
