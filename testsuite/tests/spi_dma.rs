//! SPI over DMA driver tests, blocking and async, in loopback mode

#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use efm32_s1_hal::interrupt::typelevel;

/// Counts the interrupts of the LDMA
struct Count;

static INTERRUPTS: AtomicU32 = AtomicU32::new(0);

impl typelevel::Handler<typelevel::LDMA> for Count {
    unsafe fn on_interrupt() {
        INTERRUPTS.fetch_add(1, Relaxed);
    }
}

efm32_s1_hal::bind_interrupts!(struct Irqs {
    LDMA => Count, efm32_s1_hal::dma::InterruptHandler;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use cortex_m::{asm, peripheral::DWT};
    use defmt::{assert, unwrap, Format};
    use efm32_s1_hal::{
        dma::Dma,
        usart::spi::{dma::Spi, Error, Instance, Parts},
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
        let dma = Dma::new(p.Ldma, Irqs);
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

    /// Buffer which makes the channel which uses it fail with a bus error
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
        asm::delay(32 * LEN as u32 / 4);
        drop(transfer);

        let start = buf;
        assert!(start[0] == !PATTERN[0], "the transfer didn't start");
        assert!(start[LEN - 1] == PATTERN[LEN - 1], "the transfer is done");

        // Longer than the rest of the transfer
        asm::delay(32 * LEN as u32 * 2);
        assert!(buf == start, "the buffer changed after the drop");
    }

    /// The driver receives with the lower one of its channels (errata USART_E203), and gives borrowed channels back
    #[test]
    #[timeout(5)]
    fn channels(spis: Spis) {
        static SRC: [u32; 4] = [0x0123_4567, 0x89AB_CDEF, 0x0F1E_2D3C, 0x4B5A_6978];

        drop(spis);
        // SAFETY: the drivers which used the peripherals are dropped
        let mut p = unsafe { Peripherals::steal() };
        let mut dma = Dma::new(p.Ldma.reborrow(), Irqs);
        let mut requests = [None; 2];
        for (requests, swapped) in requests.iter_mut().zip([false, true]) {
            let parts = Parts::new(
                peri!(p, SPI0).reborrow(),
                peri!(p, SPI0_CLK).reborrow(),
                peri!(p, SPI0_TX).reborrow(),
                peri!(p, SPI0_RX).reborrow(),
            );
            let (a, b) = (dma.ch0.reborrow(), dma.ch1.reborrow());
            let (a, b) = if swapped { (b, a) } else { (a, b) };
            let mut spi = Spi::new(parts, &spi::config(), a, b);
            spi::check_write_read(&mut spi);
            drop(spi);

            *requests = Some((dma.ch0.peripheral_req(), dma.ch1.peripheral_req()));
            for channel in [&mut dma.ch0, &mut dma.ch1] {
                let mut dst = [0; 4];
                let mut transfer = unwrap!(channel.memory_transfer(&SRC, &mut dst));
                let result = loop {
                    if let Some(result) = transfer.try_resolve() {
                        break result;
                    }
                };
                drop(transfer);
                assert_eq!(result, Ok(()));
                assert_eq!(dst, SRC);
            }
        }
        let [first, second] = requests;
        assert!(
            first == second,
            "the order of the channels changed their roles"
        );
        let (rx, tx) = unwrap!(first);
        assert!(rx != tx);
    }

    /// Each USART has its own registers, clock and DMA requests
    #[test]
    #[timeout(5)]
    fn all_usarts(spis: Spis) {
        fn check<T: Instance>(parts: Parts<'static, T>) {
            // SAFETY: the previous driver, which used the DMA, is dropped
            let dma = Dma::new(unsafe { Peripherals::steal() }.Ldma, Irqs);
            spi::check_write_read(&mut Spi::new(parts, &spi::config(), dma.ch1, dma.ch0));
        }

        drop(spis);
        // SAFETY: the drivers which used the peripherals are dropped
        let p = unsafe { Peripherals::steal() };
        for_each_usart!(p, check);
    }

    /// Check that a transfer only receives its own bytes, whatever happened before
    fn check_next(spi: &mut Spi<'_, Spi0>, case: impl Format) {
        const LEN: usize = 8;
        let mut buf = Buf::<LEN>::new();
        unwrap!(spi.transfer(buf.clear(), &PATTERN[100..][..LEN]));
        buf.check(case, 0..LEN, |i| PATTERN[100 + i]);
    }

    /// A blocking transfer doesn't need the interrupt of the DMA
    #[test]
    #[timeout(5)]
    fn in_critical_section((mut spi, _): Spis) {
        critical_section::with(|_| check_next(&mut spi, "critical section"));
        check_next(&mut spi, "after");
    }

    /// The longest transfer is complete, and a longer one is refused
    #[test]
    #[timeout(10)]
    fn longest((mut spi, _): Spis) {
        use efm32_s1_hal::usart::spi::dma::MAX_LENGTH;
        // After the tests themselves
        const START: usize = 0x1_0000;

        // SAFETY: nothing reads these bytes of the flash, since the transfer is refused
        let too_long = unsafe { core::slice::from_raw_parts(START as *const u8, MAX_LENGTH + 1) };
        let result = spi.write(too_long);
        assert!(
            matches!(
                result,
                Err(Error::Dma(efm32_s1_hal::dma::Error::InvalidTransferSize))
            ),
            "got {}",
            result
        );
        check_next(&mut spi, "refused");

        if chip::FLASH_MIN >= START + MAX_LENGTH {
            // SAFETY: this is the flash, which nothing changes
            let longest = unsafe { core::slice::from_raw_parts(START as *const u8, MAX_LENGTH) };
            testsuite::enable_cycle_counter();
            let one_byte = set_slow_clock(&mut spi, 1);
            let start = DWT::cycle_count();
            unwrap!(spi.write(longest));
            let cycles = DWT::cycle_count().wrapping_sub(start);
            assert!(
                cycles / one_byte >= MAX_LENGTH as u32,
                "{} cycles, {} for a byte",
                cycles,
                one_byte
            );
            check_next(&mut spi, "longest");
        }
    }

    /// The bytes of a canceled transfer don't end up in the next one, whenever it's canceled
    #[test]
    #[timeout(10)]
    fn cancel((mut spi, _): Spis) {
        /// Steps of a few cycles at the faster clocks, since some of the critical moments are that short
        const STEPS: u32 = 150;

        // The fastest clock needs the sample delay, even without a canceled transfer
        for (divider, sms_delay) in [
            (0, true),
            (1, false),
            (2, false),
            (2, true),
            (9, false),
            (39, true),
            (200, false),
            (200, true),
        ] {
            let config = spi::config().with_divider(spi::divider(divider));
            spi.set_config(&config.with_sms_delay(sms_delay));
            let four_bytes = 4 * 8 * 2 * (divider + 1);
            for step in 0..STEPS {
                let mut buf = [0; 64];
                let transfer = unwrap!(spi.transfer_nb(&mut buf, &PATTERN[..64]));
                asm::delay(four_bytes * step / STEPS);
                drop(transfer);
                check_next(&mut spi, (divider, sms_delay, step));
            }
        }
    }

    #[test]
    #[timeout(5)]
    fn rx_error((mut spi, _): Spis) {
        let result = spi.transfer(unmapped_buf(), &PATTERN[..16]);
        assert!(matches!(result, Err(Error::Rx)), "got {}", result);
        check_next(&mut spi, "after an RX error");
    }

    #[test]
    #[timeout(5)]
    fn tx_error((mut spi, _): Spis) {
        let result = spi.transfer(&mut [0; 16], unmapped_buf());
        assert!(matches!(result, Err(Error::Tx)), "got {}", result);
        check_next(&mut spi, "after a TX error");
    }

    /// Set a clock which is slow enough for the CPU to notice each half of a cycle. Returns the CPU cycles of one byte.
    fn set_slow_clock(spi: &mut Spi<'_, Spi0>, divider: u32) -> u32 {
        spi.set_config(&spi::config().with_divider(spi::divider(divider)));
        8 * 2 * (divider + 1)
    }

    /// Check that nothing is being sent, and that CLK is at its idle level
    fn check_idle(one_byte: u32, case: impl Format) {
        // SAFETY: only the level of the pin is read
        let p = unsafe { Peripherals::steal() };
        let clk_is_high = is_high(&peri!(p, SPI0_CLK));
        for _ in 0..one_byte / 32 {
            assert!(clk_is_high(), "{}", case);
            asm::delay(16);
        }
    }

    /// The bus is idle after a transfer, without a `flush`. The last edge of CLK is half a cycle after the last sample.
    #[test]
    #[timeout(5)]
    fn ends_idle((mut spi, _): Spis) {
        let one_byte = set_slow_clock(&mut spi, 10_000);
        for len in 1..5 {
            unwrap!(spi.write(&PATTERN[..len]));
            check_idle(one_byte, len);
        }
        // The next bytes are already in the TX buffer when the first one can't be stored
        assert!(spi.transfer(unmapped_buf(), &PATTERN[..16]).is_err());
        check_idle(one_byte, "after an RX error");
    }

    /// Canceling a transfer completes the byte which is being sent, and nothing else
    #[test]
    #[timeout(10)]
    fn cancel_ends_idle((mut spi, _): Spis) {
        testsuite::enable_cycle_counter();
        // A cancel takes up to one byte, half a bit until the transmitter is idle, and 800 to 1200 cycles of its own. The
        // limit below is a byte and a bit: with a bit of 2000 cycles, that left the driver's own part half a bit, which is
        // what it takes, and the test failed whenever a step came at the start of a byte. A bit of this clock has 8000
        let one_byte = set_slow_clock(&mut spi, 4000);
        for step in 0..150_u32 {
            let mut buf = [0; 64];
            let transfer = unwrap!(spi.transfer_nb(&mut buf, &PATTERN[..64]));
            // Small steps after the start, then larger ones, up to the middle of the third byte
            asm::delay(8 * step + step.saturating_sub(75) * one_byte / 32);
            let start = DWT::cycle_count();
            drop(transfer);
            let cycles = DWT::cycle_count().wrapping_sub(start);
            assert!(
                cycles < one_byte * 9 / 8,
                "step {}: {} cycles",
                step,
                cycles
            );
            check_idle(one_byte, step);
        }
    }

    /// While another channel copies memory, the DMA serves the ones of the SPI late, or not at all. Whenever the copy
    /// starts, the transfer still ends, and receives what it has sent
    #[test]
    #[timeout(20)]
    fn while_the_dma_copies(spis: Spis) {
        /// Bytes which the DMA copies. That takes longer than the transfers of the SPI
        const COPY: usize = 4_096;
        const LENGTH: usize = 16;
        #[repr(align(4))]
        struct Aligned([u8; COPY]);
        static SOURCE: Aligned = Aligned([0x5A; COPY]);

        drop(spis);
        // SAFETY: the drivers of `init` are gone
        let p = unsafe { Peripherals::steal() };
        let dma = Dma::new(p.Ldma, Irqs);
        let parts = Parts::new(
            peri!(p, SPI0),
            peri!(p, SPI0_CLK),
            peri!(p, SPI0_TX),
            peri!(p, SPI0_RX),
        );
        // The driver receives with the channel 1, and sends with the channel 3
        let mut spi = Spi::new(parts, &spi::config(), dma.ch1, dma.ch3);
        // A channel which is served before the ones of the SPI, one between them, and one after them
        let mut others = [dma.ch0, dma.ch2, dma.ch4];
        // On the stack: a static would take its place away from the other tests, which need it on a chip with a small RAM
        let mut destination = Aligned([0; COPY]);

        for divider in [1, 7] {
            let one_byte = set_slow_clock(&mut spi, divider);
            // Words with one descriptor, and bytes with two of them
            for (length, offset) in [(COPY, 0), (COPY - 1, 1)] {
                for (number, other) in others.iter_mut().enumerate() {
                    // Until the transfer is over
                    for delay in (0..(LENGTH as u32 + 4) * one_byte + 400).step_by(7) {
                        let mut read = [0; LENGTH];
                        let mut transfer = unwrap!(spi.transfer_nb(&mut read, &PATTERN[..LENGTH]));
                        asm::delay(delay);
                        let mut copy = unwrap!(other.memory_transfer(
                            &SOURCE.0[offset..][..length],
                            &mut destination.0[offset..][..length]
                        ));
                        let result = loop {
                            if let Some(result) = transfer.try_resolve() {
                                break result;
                            }
                        };
                        drop(transfer);
                        let case = (divider, length, number, delay);
                        assert!(result.is_ok(), "{}: {}", case, result);
                        assert!(read == PATTERN[..LENGTH], "{}: {}", case, read);
                        while copy.try_resolve().is_none() {}
                    }
                }
            }
        }
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(10)]
    async fn transfer_async((mut spi, _): Spis) {
        spi::check_transfer_async(&mut spi, static_buf()).await;
    }

    /// A transfer has one interrupt, the one of the channel which receives, and wakes up its task once: that channel is
    /// done last, and the task then finds the other one done too
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    fn one_interrupt((mut spi, _): Spis) {
        use core::sync::atomic::Ordering::Relaxed;
        use testsuite::block::{block_on, polls};

        // With a fast clock, both channels are done before the interrupt handler looks, and one interrupt has always been
        // enough. Here the one which sends is done two or three bytes before the other one, which are 1000 cycles or more
        set_slow_clock(&mut spi, 39);
        let mut words = [0x5A; 64];
        for length in [1, 2, 16, 64] {
            let before = crate::INTERRUPTS.load(Relaxed);
            polls();
            unwrap!(block_on(spi.transfer_in_place_async(&mut words[..length])));
            let interrupts = crate::INTERRUPTS.load(Relaxed) - before;
            let polls = polls();
            assert!(
                (interrupts, polls) == (1, 2),
                "{} bytes: {} interrupts, {} polls",
                length,
                interrupts,
                polls
            );
        }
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
        check_next(&mut spi, "after an RX error");
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn tx_error_async((mut spi, _): Spis) {
        let result = spi.transfer_async(&mut [0; 16], unmapped_buf()).await;
        assert!(matches!(result, Err(Error::Tx)), "got {}", result);
        check_next(&mut spi, "after a TX error");
    }

    /// Dropping the future cancels the transfer
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn cancel_async((mut spi, _): Spis) {
        use embassy_time::{with_timeout, Duration};

        spi.set_config(&spi::config().with_divider(spi::divider(39)));
        for ticks in 1..20 {
            let mut buf = [0; 64];
            let transfer = spi.transfer_async(&mut buf, &PATTERN[..64]);
            let result = with_timeout(Duration::from_ticks(ticks), transfer).await;
            assert!(result.is_err(), "the transfer is done");
            check_next(&mut spi, ticks);
        }
    }

    /// The bus is idle after a transfer, and after a canceled one, without a `flush`
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn ends_idle_async((mut spi, _): Spis) {
        use embassy_time::{with_timeout, Duration};
        use embedded_hal_async::spi::SpiBus;

        let one_byte = set_slow_clock(&mut spi, 10_000);
        for len in 1..5 {
            unwrap!(SpiBus::write(&mut spi, &PATTERN[..len]).await);
            check_idle(one_byte, len);
        }
        for ticks in 1..20 {
            let transfer = SpiBus::write(&mut spi, &PATTERN[..64]);
            let result = with_timeout(Duration::from_ticks(ticks), transfer).await;
            assert!(result.is_err(), "the transfer is done");
            check_idle(one_byte, ("canceled", ticks));
        }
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
