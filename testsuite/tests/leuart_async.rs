//! Async LEUART driver tests
//!
//! On a board, the chip sleeps in EM2 while the LEUART sends and receives, unless a USART is busy at the same time.

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    LDMA => efm32_s1_hal::dma::InterruptHandler;
    #[cfg(feature = "efm32pg1b")]
    LEUART0 => efm32_s1_hal::leuart::InterruptHandler<testsuite::chip::LeUart>;
    #[cfg(feature = "efm32gg11b")]
    LEUART1 => efm32_s1_hal::leuart::InterruptHandler<testsuite::chip::LeUart>;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use cortex_m::asm;
    use defmt::{assert, assert_eq, info, unwrap};
    use efm32_s1_hal::{
        cmu::Clocks,
        dma::Dma,
        interrupt::typelevel::Interrupt as _,
        leuart::{self as hal, Baud, Config, Error, LeUartRx, LeUartTx},
        pac::CMU,
        usart::uart::Parity,
    };
    use embassy_futures::{join::join, poll_once};
    use embassy_time::{with_timeout, Duration, Instant, Timer};
    // The blocking traits have the same functions
    use embedded_io::{self as blocking, ReadReady, WriteReady};
    use embedded_io_async::{BufRead, Read, Write};
    use testsuite::{
        block::{block_on, block_on_for},
        chip::{LeUart, LEUART_REGS},
        counter::check_counter,
        leuart::{
            self, baud, checked, loopback, pulled_up, receiver, send, sender, wait_bits, RATE,
        },
        peri,
        uart::{
            check_received, expect, steal,
            Sent::{self, Bad, Good},
            ERRORS, PATTERN,
        },
    };

    #[init]
    fn init() -> Clocks {
        leuart::init()
    }

    /// A buffer for the driver
    macro_rules! buffer {
        ($len:expr) => {
            unwrap!(cortex_m::singleton!(: [u8; $len] = [0; $len]))
        };
    }

    /// The CPU or the DMA moves the bytes
    const WITH_DMA: [bool; 2] = [false, true];

    /// The channels, again and again. Only one driver uses each of them at a time
    fn dma() -> Dma<'static> {
        Dma::new(steal().Ldma, Irqs)
    }

    /// Both halves, in loopback mode
    fn new_uart<'d>(
        clocks: &Clocks,
        buffer: &'d mut [u8],
        with_dma: bool,
    ) -> hal::LeUart<'d, LeUart> {
        let p = steal();
        let uart = hal::LeUart::new(
            peri!(p, LEUART),
            Irqs,
            peri!(p, LEUART_TX),
            peri!(p, LEUART_RX),
            buffer,
            baud(clocks),
            &loopback(),
        );
        if with_dma {
            let dma = dma();
            uart.with_dma(dma.ch1, dma.ch0)
        } else {
            uart
        }
    }

    /// Only the receiver. It has to be created before the [`sender`], since both configure the pin
    fn new_rx<'d>(
        clocks: &Clocks,
        buffer: &'d mut [u8],
        config: &Config,
        with_dma: bool,
    ) -> LeUartRx<'d, LeUart> {
        let p = steal();
        let rx = LeUartRx::new(
            peri!(p, LEUART),
            Irqs,
            peri!(p, LEUART_RX),
            buffer,
            baud(clocks),
            config,
        );
        if with_dma {
            rx.with_dma(dma().ch0)
        } else {
            rx
        }
    }

    /// Only the transmitter. The [`receiver`] has to be created first, since both configure the pin
    fn new_tx(clocks: &Clocks, with_dma: bool) -> LeUartTx<'static, LeUart> {
        let p = steal();
        let tx = LeUartTx::new(
            peri!(p, LEUART),
            Irqs,
            peri!(p, LEUART_TX),
            baud(clocks),
            &Config::default(),
        );
        if with_dma {
            tx.with_dma(dma().ch1)
        } else {
            tx
        }
    }

    /// Send and receive at the same time, more than fits in the buffer, also after a change of the baud rate or of the
    /// format
    #[test]
    #[timeout(10)]
    async fn transfer(clocks: Clocks) {
        const COUNT: usize = 150;

        async fn check(uart: &mut hal::LeUart<'_, LeUart>) {
            let (tx, rx) = uart.split_ref();
            join(
                async {
                    unwrap!(tx.write_all(&PATTERN[..COUNT]).await);
                    unwrap!(tx.flush().await);
                },
                async {
                    let mut count = 0;
                    while count < COUNT {
                        let mut bytes = [0; 10];
                        let new = unwrap!(rx.read(&mut bytes).await);
                        assert!(new > 0);
                        assert_eq!(bytes[..new], PATTERN[count..count + new]);
                        count += new;
                    }
                },
            )
            .await;
            assert_eq!(uart.read_ready(), Ok(false));
        }

        let buffer = buffer!(32);
        for with_dma in WITH_DMA {
            let mut uart = new_uart(&clocks, buffer, with_dma);
            // The first one is only reachable with the clock of the crystal, and the second one with a faster clock
            let lfb = unwrap!(clocks.lfb_clk());
            for rate in [lfb.frequency() / 3, RATE, 115_200] {
                let Ok(baud) = Baud::new(lfb, rate.min(115_200)) else {
                    continue;
                };
                unwrap!(uart.flush().await);
                uart.set_baud(baud);
                check(&mut uart).await;
            }

            // A parity bit for both halves, which takes longer
            uart.set_baud(baud(&clocks));
            let mut ticks = [0; 2];
            for (parity, ticks) in [Parity::None, Parity::Even].into_iter().zip(&mut ticks) {
                unwrap!(uart.flush().await);
                uart.set_config(&loopback().with_parity(parity));
                let start = Instant::now();
                check(&mut uart).await;
                *ticks = start.elapsed().as_ticks();
            }
            info!("10 and 11 bits: {} ticks", ticks);
            // 10 % more
            assert!(ticks[1] * 100 > ticks[0] * 105 && ticks[1] * 100 < ticks[0] * 115);
            unwrap!(uart.flush().await);
            uart.set_config(&loopback());

            // Nothing arrives any more
            let mut bytes = [0; 10];
            let result = with_timeout(Duration::from_millis(5), uart.read(&mut bytes)).await;
            assert!(result.is_err());
            unwrap!(uart.write_all(&PATTERN[..10]).await);
            unwrap!(uart.read_exact(&mut bytes).await);
            assert_eq!(bytes, PATTERN[..10]);
        }
    }

    /// With a clock which stops in EM2, a LEUART over DMA keeps the chip in EM1 under its own name and under the ones of
    /// its channels: the channel which receives as long as it runs, and the one which sends during a `write`. With a
    /// clock which works in EM2, neither does
    #[test]
    #[timeout(10)]
    async fn channels_keep_the_chip_in_em1(clocks: Clocks) {
        use efm32_s1_hal::{
            cmu::LfBClockSource,
            emu::{blockers, Blocker},
        };

        /// Whether these are what keeps the chip in EM1, in this order
        fn are_blockers(expected: &[fn(Blocker) -> bool]) -> bool {
            info!("Keeps the chip in EM1: {}", blockers());
            let mut all = blockers();
            expected
                .iter()
                .all(|is_expected| all.next().is_some_and(is_expected))
                && all.next().is_none()
        }
        let rx_channel: fn(Blocker) -> bool = |blocker| blocker == Blocker::Dma(0);
        let tx_channel: fn(Blocker) -> bool = |blocker| blocker == Blocker::Dma(1);
        let itself: fn(Blocker) -> bool = |blocker| matches!(blocker, Blocker::LeUart(_));
        let in_em2 = matches!(
            leuart::CLOCK_SOURCE,
            LfBClockSource::LfXO(_) | LfBClockSource::LfRco
        );

        // The interrupt handler has started the channel of the receiver
        let mut uart = new_uart(&clocks, buffer!(64), true);
        let idle: &[fn(Blocker) -> bool] = if in_em2 { &[] } else { &[rx_channel, itself] };
        let busy: &[fn(Blocker) -> bool] = if in_em2 {
            &[]
        } else {
            &[rx_channel, tx_channel, itself]
        };
        assert!(are_blockers(idle));
        for _ in 0..2 {
            {
                let mut write = core::pin::pin!(uart.write(&PATTERN[..20]));
                assert!(poll_once(write.as_mut()).is_pending());
                assert!(are_blockers(busy));
                assert_eq!(write.await, Ok(20));
            }
            unwrap!(uart.flush().await);
            assert!(are_blockers(idle));
            let mut bytes = [0; 20];
            unwrap!(uart.read_exact(&mut bytes).await);
            assert_eq!(bytes, PATTERN[..20]);
        }
        drop(uart);
        assert!(blockers().is_empty());
    }

    /// Each byte wakes up the task, no matter when it arrives, even if the DMA is faster than the CPU
    #[test]
    #[timeout(10)]
    async fn single_bytes(clocks: Clocks) {
        let buffer = buffer!(8);
        for with_dma in WITH_DMA {
            let mut uart = new_uart(&clocks, buffer, with_dma);
            for byte in 0..200 {
                unwrap!(uart.write_all(&[byte]).await);
                // The byte takes about 1.2 ms. Up to 2 ms, with another phase each time
                if byte >= 100 {
                    asm::delay(clocks.hf_core_clk() / 50_000 * u32::from(byte - 100));
                }
                let mut bytes = [0; 2];
                let read = with_timeout(Duration::from_millis(5), uart.read(&mut bytes)).await;
                assert_eq!(read, Ok(Ok(1)), "byte {}", byte);
                assert_eq!(bytes[0], byte);
            }
        }
    }

    /// `write` returns before everything is sent, and `flush` right after that
    #[test]
    #[timeout(5)]
    async fn flush(clocks: Clocks) {
        const COUNT: usize = 40;

        for with_dma in WITH_DMA {
            let mut rx = receiver(&clocks, Parity::None);
            let mut tx = new_tx(&clocks, with_dma);
            unwrap!(tx.flush().await);
            let byte = 10_000_000 / u64::from(baud(&clocks).rate());
            for _ in 0..3 {
                let start = Instant::now();
                unwrap!(tx.write_all(&PATTERN[..COUNT]).await);
                let written = start.elapsed().as_micros();
                unwrap!(tx.flush().await);
                let flushed = start.elapsed().as_micros();
                let all = COUNT as u64 * byte;
                assert!(written < all - byte, "{} of {} us", written, all);
                assert!(
                    (all - 100..all + 600).contains(&flushed),
                    "{} of {} us",
                    flushed,
                    all
                );
            }

            // The bytes which nobody has read
            while rx.read_ready() == Ok(true) {
                let _ = blocking::Read::read(&mut rx, &mut [0; 3]);
            }
            // The first byte ends at any moment while the next `write` starts
            for wait in 0..30 {
                unwrap!(blocking::Write::write(&mut tx, &[1]));
                wait_bits(&clocks, wait / 2);
                unwrap!(tx.write_all(&PATTERN[..7]).await);
                unwrap!(tx.flush().await);
                // The other bytes don't fit in the receiver
                let mut byte = [0];
                assert_eq!(blocking::Read::read(&mut rx, &mut byte), Ok(1));
                assert_eq!(byte, [1]);
                while rx.read_ready() == Ok(true) {
                    let _ = blocking::Read::read(&mut rx, &mut [0; 3]);
                }
            }

            // The interrupt handler also runs for the receiver, at any moment
            for _ in 0..20 {
                let start = Instant::now();
                unwrap!(blocking::Write::write(&mut tx, &[1]));
                let mut flush = core::pin::pin!(tx.flush());
                while poll_once(flush.as_mut()).is_pending() {
                    <LeUart as hal::Instance>::Interrupt::pend();
                }
                let flushed = start.elapsed().as_micros();
                assert!(flushed > byte - 50, "{} of {} us", flushed, byte);
            }
        }
    }

    /// The DMA can only wake up the chip until the last byte leaves the TX buffer, no matter when the interrupts come, and how late the
    /// task is. Otherwise the high frequency clocks keep on running in EM2, but only without a debug probe.
    #[test]
    #[timeout(5)]
    async fn dma_wake_up(clocks: Clocks) {
        let can_wake_up = || LEUART_REGS.ctrl().read().txdmawu();
        let mut tx = new_tx(&clocks, true);
        for i in 0..40 {
            let len = 7 + i % 3;
            {
                let mut write = core::pin::pin!(tx.write(&PATTERN[..len]));
                assert!(poll_once(write.as_mut()).is_pending());
                assert!(can_wake_up());
                let start = Instant::now();
                while can_wake_up() {
                    // The interrupt handler can run at any moment
                    <LeUart as hal::Instance>::Interrupt::pend();
                    assert!(start.elapsed() < Duration::from_millis(15));
                }
                assert!(!LEUART_REGS.status().read().txidle());
                assert_eq!(write.await, Ok(len));
            }
            unwrap!(tx.flush().await);
            assert!(!can_wake_up());
        }
    }

    /// Nothing gets lost or sent twice when futures are dropped at any moment. With the DMA, a cancelled `write` has sent the first
    /// bytes, once
    #[test]
    #[timeout(20)]
    async fn cancelled(clocks: Clocks) {
        let buffer = buffer!(64);
        let bit = clocks.hf_core_clk() / RATE;
        for with_dma in WITH_DMA {
            let mut uart = new_uart(&clocks, buffer, with_dma);
            let (tx, rx) = uart.split_ref();
            let mut cancelled = [0; 2];
            for i in 0..100 {
                // The CPU sends the first ones, and maybe they are still in the hardware
                let first = i % 3;
                unwrap!(tx.write_all(&PATTERN[..first]).await);
                let len = first + 7 + i % 7 * 3;
                // Without the DMA, it only waits for the previous byte, often until the crystal has started again
                let wait = i as u32 * 7 % 37 * if with_dma { 5 * bit } else { bit / 10 };
                let count = block_on_for(tx.write(&PATTERN[first..len]), wait);
                let received = if i % 2 == 0 {
                    // Another `write` right after that
                    unwrap!(tx.write_all(&[0xAA; 9]).await);
                    9
                } else {
                    0
                };
                let mut bytes = [0; 64];
                let mut all = 0;
                // The receiver has the last byte soon after the transmitter
                let is_sent = async {
                    unwrap!(tx.flush().await);
                    Timer::after_millis(2).await;
                };
                let receive = async {
                    loop {
                        let wait = (i + all) as u64 % 5 * 300 + 10;
                        let read = rx.read(&mut bytes[all..]);
                        match with_timeout(Duration::from_micros(wait), read).await {
                            Ok(count) => all += unwrap!(count),
                            Err(_) => cancelled[1] += 1,
                        }
                    }
                };
                let result = embassy_futures::select::select(is_sent, receive).await;
                assert!(result.is_first());

                assert!(all >= first + received);
                let sent = all - received;
                match count {
                    Some(count) => assert_eq!(sent, first + unwrap!(count)),
                    None => cancelled[0] += 1,
                }
                assert_eq!(bytes[..sent], PATTERN[..sent]);
                assert!(bytes[sent..all].iter().all(|byte| *byte == 0xAA));
            }
            info!("cancelled: {}", cancelled);
            assert!(cancelled[0] > 5 && cancelled[1] > 20);
            assert_eq!(rx.read_ready(), Ok(false));
        }
    }

    /// The errors come in the right order, also if there is no space for the second one
    #[test]
    #[timeout(20)]
    fn errors(clocks: Clocks) {
        let buffer = buffer!(8);
        for with_dma in WITH_DMA {
            let mut rx = new_rx(&clocks, buffer, &checked(), with_dma);
            let mut tx = sender(&clocks, Parity::Even);
            for error in ERRORS {
                let other = Bad(Error::Parity);
                // The second error has to wait in the hardware, unless it directly follows the first one
                for (bytes, expected) in [
                    ([error, Good(1), Good(2), Good(3), Good(4)], 5),
                    ([Good(1), Good(2), Good(3), Good(4), error], 5),
                    ([Good(1), error, Good(2), other, Good(3)], 5),
                    ([Good(1), Good(2), Good(3), error, other], 4),
                    ([Good(1), error, other, other, other], 2),
                ] {
                    let expected = &bytes[..expected];
                    send(&clocks, &mut tx, &bytes);
                    check_received(&mut rx, expect(expected));

                    send(&clocks, &mut tx, &bytes);
                    block_on(async {
                        for expected in expect(expected) {
                            let mut byte = [0];
                            let received = rx.read(&mut byte).await;
                            assert_eq!(received.map(|_| byte[0]), expected);
                        }
                    });
                    assert_eq!(rx.read_ready(), Ok(false));
                }

                // Many errors don't stop the reception
                send(&clocks, &mut tx, &[error; 12]);
                send(&clocks, &mut tx, &[Good(1), Good(2)]);
                check_received(&mut rx, expect(&[error, Good(1), Good(2)]));

                // While the buffer is full, the bad byte waits in the hardware, behind a good one
                for _ in 0..8 {
                    let sent = [1, 2, 3, 4, 5, 6, 7, 8, 9];
                    send(&clocks, &mut tx, &sent.map(Good));
                    send(&clocks, &mut tx, &[error]);
                    let (mut bytes, mut count) = ([0; 9], 0);
                    while count < sent.len() {
                        count += unwrap!(block_on(rx.read(&mut bytes[count..])));
                    }
                    assert_eq!(bytes, sent);
                    check_received(&mut rx, expect(&[error]));
                }
            }
        }
    }

    /// The hardware has space for 2 more bytes than the buffer
    #[test]
    #[timeout(10)]
    fn overrun(clocks: Clocks) {
        fn check<const LEN: usize>(clocks: &Clocks, buffer: &mut [u8; LEN], with_dma: bool) {
            let mut rx = new_rx(clocks, buffer, &checked(), with_dma);
            let mut tx = sender(clocks, Parity::Even);
            let sent: [Sent; 20] = core::array::from_fn(|i| Good(i as u8));
            for count in LEN..LEN + 6 {
                send(clocks, &mut tx, &sent[..count]);
                if count <= LEN + 2 {
                    check_received(&mut rx, expect(&sent[..count]));
                } else {
                    let last = [Bad(Error::Overrun), sent[count - 1]];
                    check_received(&mut rx, expect(&sent[..LEN + 1]).chain(expect(&last)));
                }
            }
        }
        let (one, five, eight) = (buffer!(1), buffer!(5), buffer!(8));
        for with_dma in WITH_DMA {
            check(&clocks, one, with_dma);
            check(&clocks, five, with_dma);
            check(&clocks, eight, with_dma);
        }
    }

    /// The DMA receives while the interrupts are off, until 3/4 of the buffer are full
    #[test]
    #[timeout(10)]
    fn late_interrupts(clocks: Clocks) {
        fn check<const LEN: usize>(clocks: &Clocks, buffer: &mut [u8; LEN]) {
            let mut rx = new_rx(clocks, buffer, &pulled_up(), true);
            let mut tx = sender(clocks, Parity::None);
            let mut check = |sent: &[u8], are_late| {
                let mut send = || {
                    unwrap!(blocking::Write::write_all(&mut tx, sent));
                    unwrap!(blocking::Write::flush(&mut tx));
                };
                match are_late {
                    true => critical_section::with(|_| send()),
                    false => send(),
                }
                // The blocking `read` would do the work of the interrupt handler
                for (i, &expected) in sent.iter().enumerate() {
                    let mut byte = [0];
                    assert_eq!(block_on(rx.read(&mut byte)), Ok(1), "number {}", i);
                    assert_eq!(byte[0], expected, "number {}", i);
                }
                assert_eq!(rx.read_ready(), Ok(false));
            };
            // The hardware has space for 2 more bytes. Each round starts somewhere else in the buffer
            for start in 0..2 * LEN {
                check(&PATTERN[start..][..LEN * 3 / 4 + 2], true);
                // The DMA stops when the buffer is full, and has to start again when it's empty
                check(&PATTERN[start..][..LEN + 2], false);
            }
        }
        check(&clocks, buffer!(4));
        check(&clocks, buffer!(5));
        check(&clocks, buffer!(23));
    }

    /// Bytes get lost if the program is too slow, but never without an error. The receiver continues afterwards
    #[test]
    #[timeout(20)]
    async fn slow_program(clocks: Clocks) {
        let (small, large) = (buffer!(9), buffer!(40));
        for with_dma in WITH_DMA {
            for buffer in [&mut small[..], &mut large[..]] {
                let mut uart = new_uart(&clocks, buffer, with_dma);
                let (tx, rx) = uart.split_ref();
                let pause = async |reads| {
                    if reads % 5 == 0 {
                        Timer::after_micros(reads as u64 * 1_337 % 100_000).await;
                    }
                };
                let silence = Duration::from_millis(5);
                let statistics = check_counter(tx, rx, 3 * 256, silence, pause).await;
                info!("{}", statistics);
                assert!(statistics.overruns > 2 && statistics.bytes > 50);
                assert_eq!(statistics.gaps, 0);

                unwrap!(tx.write_all(&[1, 2, 3]).await);
                let mut bytes = [0; 3];
                unwrap!(rx.read_exact(&mut bytes).await);
                assert_eq!(bytes, [1, 2, 3]);
            }
        }
    }

    /// A program which reads the buffer in time gets everything, although it sleeps most of the time
    #[test]
    #[timeout(5)]
    async fn sleepy_program(clocks: Clocks) {
        let mut uart = new_uart(&clocks, buffer!(64), true);
        let (tx, rx) = uart.split_ref();
        // About 21 of the 48 bytes which the DMA receives without any help
        let pause = async |_| Timer::after_millis(20).await;
        let statistics = check_counter(tx, rx, 4 * 256, Duration::from_millis(5), pause).await;
        info!("{}", statistics);
        assert_eq!((statistics.overruns, statistics.gaps), (0, 0));
        assert_eq!(statistics.bytes, 4 * 256);
        assert!(statistics.reads < 80);
    }

    /// The blocking traits of the async driver, also while its interrupt handler can't run
    #[test]
    #[timeout(5)]
    fn as_blocking(clocks: Clocks) {
        let buffer = buffer!(16);
        for with_dma in WITH_DMA {
            let mut uart = new_uart(&clocks, buffer, with_dma);
            for range in [0..1, 1..16, 16..30] {
                let mut bytes = [0; 16];
                let bytes = &mut bytes[..range.len()];
                unwrap!(blocking::Write::write_all(
                    &mut uart,
                    &PATTERN[range.clone()]
                ));
                unwrap!(blocking::Write::flush(&mut uart));
                unwrap!(blocking::Read::read_exact(&mut uart, bytes));
                assert_eq!(bytes, &PATTERN[range]);
            }
            critical_section::with(|_| {
                for byte in 1..20 {
                    unwrap!(blocking::Write::write_all(&mut uart, &[byte, 0]));
                    unwrap!(blocking::Write::flush(&mut uart));
                    let mut bytes = [0; 1];
                    unwrap!(blocking::Read::read_exact(&mut uart, &mut bytes));
                    assert_eq!(bytes, [byte]);
                    assert_eq!(unwrap!(blocking::BufRead::fill_buf(&mut uart)), &[0]);
                    blocking::BufRead::consume(&mut uart, 1);
                }
            });
            assert_eq!(uart.write_ready(), Ok(true));
            unwrap!(blocking::Write::write_all(&mut uart, &[1, 2]));
            assert_eq!(unwrap!(block_on(uart.fill_buf())), &[1]);
        }
    }

    /// A dropped driver leaves nothing behind for the next one, neither in the peripheral nor in the buffer
    #[test]
    #[timeout(10)]
    fn drop_and_new(clocks: Clocks) {
        let are_clocks_on = || CMU.lfbclken0().read().0 != 0;
        let buffer = buffer!(8);
        for bits in 0..50 {
            let mut uart = new_uart(&clocks, buffer, bits % 2 == 0);
            unwrap!(blocking::Write::write_all(&mut uart, &[0]));
            let mut bytes = [0];
            {
                // The CPU or the DMA sends the next ones
                let mut write = core::pin::pin!(uart.write(&[0; 8]));
                let _ = poll_once(write.as_mut());
                wait_bits(&clocks, bits);
            }
            wait_bits(&clocks, bits % 11);
            drop(uart);
            assert!(!are_clocks_on());

            let mut uart = new_uart(&clocks, buffer, bits % 4 < 2);
            assert_eq!(uart.read_ready(), Ok(false));
            unwrap!(blocking::Write::write_all(&mut uart, &[bits as u8 + 1]));
            assert_eq!(block_on(uart.read(&mut bytes)), Ok(1));
            assert_eq!(bytes, [bits as u8 + 1]);

            // The halves one after the other
            let (mut tx, rx) = uart.split();
            drop(rx);
            unwrap!(block_on(tx.write_all(&PATTERN[..8])));
            unwrap!(block_on(tx.flush()));
            drop(tx);
            assert!(!are_clocks_on());
        }
    }
}
