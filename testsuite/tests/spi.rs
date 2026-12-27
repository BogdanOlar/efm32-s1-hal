//! Blocking SPI driver tests, in loopback mode

#![no_std]
#![no_main]

#[embedded_test::tests]
mod tests {
    use defmt::unwrap;
    use efm32_hal::usart::spi::{BitOrder, Config, SpiBlocking, SpiParts};
    use embedded_hal::spi::{SpiBus, MODE_0, MODE_1, MODE_2, MODE_3};
    use testsuite::{
        buf::Buf,
        chip::{self, Spi0},
        peri,
        spi::{self, PATTERN},
    };

    type Spi = SpiBlocking<'static, Spi0>;

    #[init]
    fn init() -> Spi {
        let p = testsuite::init();
        let parts = SpiParts::new(
            peri!(p, SPI0),
            peri!(p, SPI0_CLK),
            peri!(p, SPI0_TX),
            peri!(p, SPI0_RX),
        );
        SpiBlocking::new(parts, &spi::config())
    }

    #[test]
    #[timeout(10)]
    fn transfer(mut spi: Spi) {
        spi::check_transfer([&mut spi]);
    }

    /// FIXME: `SpiBlocking` has two bugs which make this test fail: `flush` returns an error if nothing was sent yet, and
    /// the bytes received during a `write` are returned by the next transfer
    #[test]
    #[ignore]
    #[timeout(5)]
    fn write_read(mut spi: Spi) {
        spi::check_write_read(&mut spi);
    }

    #[test]
    #[timeout(5)]
    fn transfer_in_place(mut spi: Spi) {
        spi::check_transfer_in_place(&mut spi, chip::SPI0_REGS);
    }

    /// Transfers still work after changing the configuration. In loopback mode, they can't tell the modes and bit orders
    /// apart, since the transmitter and the receiver use the same ones.
    #[test]
    #[timeout(5)]
    fn set_config(mut spi: Spi) {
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
}
