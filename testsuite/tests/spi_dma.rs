//! SPI over DMA driver tests, blocking and async, in loopback mode

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    LDMA => efm32_s1_hal::dma::InterruptHandler;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use defmt::{assert, unwrap};
    use efm32_s1_hal::{
        dma::Dma,
        usart::{
            spi::{dma::Spi, Error, Parts},
            Instance,
        },
        Peripherals,
    };
    use embedded_hal::spi::SpiBus;
    use testsuite::{
        buf::Buf,
        chip::{self, Spi0, Spi1},
        for_each_usart, peri,
        pin::{check_released, is_high},
        spi::{self, BLOCK, PATTERN},
    };

    type Spis = (Spi<'static, Spi0>, Spi<'static, Spi1>);

    #[init]
    fn init() -> Spis {
        let p = testsuite::init();
        let dma = Dma::init(p.Ldma, Irqs);
        let parts0 = Parts::new(
            peri!(p, SPI0),
            peri!(p, SPI0_CLK),
            peri!(p, SPI0_TX),
            peri!(p, SPI0_RX),
        );
        let parts1 = Parts::new(
            peri!(p, SPI1),
            peri!(p, SPI1_CLK),
            peri!(p, SPI1_TX),
            peri!(p, SPI1_RX),
        );
        (
            Spi::new(parts0, &spi::config(), dma.ch1, dma.ch0),
            Spi::new(parts1, &spi::config(), dma.ch3, dma.ch2),
        )
    }

    /// A buffer for the async tests, whose futures are too large for the RAM if they own it
    #[cfg(feature = "efemb")]
    fn static_buf() -> &'static mut Buf<{ spi::MAX_LENGTH }> {
        unwrap!(cortex_m::singleton!(: Buf<{ spi::MAX_LENGTH }> = Buf::new()))
    }

    /// Buffer which makes the RX channel fail with a bus error. The TX channel isn't affected.
    fn unmapped_buf() -> &'static mut [u8] {
        // SAFETY: the CPU never accesses the slice, and there is nothing for the DMA to change at this address
        unsafe { core::slice::from_raw_parts_mut(chip::UNMAPPED as *mut u8, 16) }
    }

    #[test]
    #[timeout(10)]
    fn transfer((mut spi0, mut spi1): Spis) {
        spi::check_transfer([&mut spi0, &mut spi1]);
    }

    /// Both SPIs at the same time
    #[test]
    #[timeout(5)]
    fn transfer_parallel((mut spi0, mut spi1): Spis) {
        const LEN: usize = 2 * BLOCK;
        let mut buf = Buf::<{ 2 * LEN }>::new();

        for _ in 0..3 {
            let (read0, read1) = buf.clear().split_at_mut(LEN);
            let transfer0 = unwrap!(spi0.transfer_nb(read0, &PATTERN[..LEN]));
            let transfer1 = unwrap!(spi1.transfer_nb(read1, &PATTERN[1..][..LEN]));
            unwrap!(Spi::<Spi0>::flush_blocking(transfer0));
            unwrap!(Spi::<Spi1>::flush_blocking(transfer1));
            buf.check("parallel", 0..2 * LEN, |i| match i.checked_sub(LEN) {
                None => PATTERN[i],
                Some(i) => PATTERN[1 + i],
            });
        }
    }

    #[test]
    #[timeout(5)]
    fn write_read((mut spi, _): Spis) {
        spi::check_write_read(&mut spi);
    }

    #[test]
    #[timeout(5)]
    fn transfer_in_place((mut spi0, mut spi1): Spis) {
        spi::check_transfer_in_place(&mut spi0, chip::SPI0_REGS);
        spi::check_transfer_in_place(&mut spi1, chip::SPI1_REGS);
    }

    /// Dropping an unfinished in-place transfer stops the DMA, so that the buffer can be used again
    #[test]
    #[timeout(5)]
    fn transfer_in_place_drop((mut spi, _): Spis) {
        const LEN: usize = BLOCK;
        let mut buf: [u8; LEN] = [0; LEN];
        buf.copy_from_slice(&PATTERN[..LEN]);
        spi::invert_rx(chip::SPI0_REGS);

        let transfer = unwrap!(spi.transfer_in_place_nb(&mut buf));
        // A quarter of the transfer: see `spi::config`
        cortex_m::asm::delay(32 * LEN as u32 / 4);
        drop(transfer);

        let start = buf;
        assert!(start[0] == !PATTERN[0], "the transfer didn't start");
        assert!(start[LEN - 1] == PATTERN[LEN - 1], "the transfer is done");

        // Longer than the rest of the transfer
        cortex_m::asm::delay(32 * LEN as u32 * 2);
        assert!(buf == start, "the buffer changed after the drop");
    }

    /// Each USART has its own registers, clock and DMA requests
    #[test]
    #[timeout(5)]
    fn all_usarts(spis: Spis) {
        fn check<T: Instance>(parts: Parts<'static, T>) {
            // SAFETY: the previous driver, which used the DMA, is dropped
            let dma = Dma::init(unsafe { Peripherals::steal() }.Ldma, Irqs);
            spi::check_write_read(&mut Spi::new(parts, &spi::config(), dma.ch1, dma.ch0));
        }

        drop(spis);
        // SAFETY: the drivers which used the peripherals are dropped
        let p = unsafe { Peripherals::steal() };
        for_each_usart!(p, check);
    }

    #[test]
    #[timeout(5)]
    fn rx_error((mut spi, _): Spis) {
        let result = spi.transfer(unmapped_buf(), &PATTERN[..16]);
        assert!(matches!(result, Err(Error::Rx)), "got {}", result);
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(10)]
    async fn transfer_async((mut spi, _): Spis) {
        spi::check_transfer_async(&mut spi, static_buf()).await;
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn write_read_async((mut spi, _): Spis) {
        spi::check_write_read_async(&mut spi, static_buf()).await;
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn transfer_in_place_async((mut spi, _): Spis) {
        spi::check_transfer_in_place_async(&mut spi, chip::SPI0_REGS, static_buf()).await;
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn rx_error_async((mut spi, _): Spis) {
        let result = spi.transfer_async(unmapped_buf(), &PATTERN[..16]).await;
        assert!(matches!(result, Err(Error::Rx)), "got {}", result);
    }
    /// The pins can be used for something else after dropping the driver
    #[test]
    #[timeout(5)]
    fn drop_releases_pins((spi0, _): Spis) {
        // SAFETY: only the pins of the driver are used, after it's dropped
        let p = unsafe { Peripherals::steal() };
        // CLK is high between the transfers
        assert!(is_high(&peri!(p, SPI0_CLK))());
        drop(spi0);
        check_released(peri!(p, SPI0_CLK));
        check_released(peri!(p, SPI0_TX));
        check_released(peri!(p, SPI0_RX));
    }
}
