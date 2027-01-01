//! Async UART driver tests

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    LDMA => efm32_s1_hal::dma::InterruptHandler;
    USART0_TX => efm32_s1_hal::usart::uart::TxInterruptHandler<efm32_s1_hal::peripherals::Usart0>;
    USART0_RX => efm32_s1_hal::usart::uart::RxInterruptHandler<efm32_s1_hal::peripherals::Usart0>;
    USART1_TX => efm32_s1_hal::usart::uart::TxInterruptHandler<efm32_s1_hal::peripherals::Usart1>;
    USART1_RX => efm32_s1_hal::usart::uart::RxInterruptHandler<efm32_s1_hal::peripherals::Usart1>;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use core::ops::Range;
    use cortex_m::peripheral::DWT;
    use defmt::{assert, assert_eq, info, unwrap};
    use efm32_s1_hal::{
        cmu::{Clocks, Cmu},
        dma::Dma,
        usart::uart::{Baud, Config, Error, Instance, Uart, UartRx, UartTx},
    };
    use embassy_futures::{join::join, poll_once};
    use embassy_time::{with_timeout, Duration};
    // The blocking traits have the same functions
    use embedded_io::{self as blocking, ReadReady, WriteReady};
    use embedded_io_async::{BufRead, Read, Write};
    use testsuite::{
        block::{block_on, block_on_for, polls},
        chip::{self, Uart0, Uart1},
        counter::{check_counter, wait_cycles, COUNTER},
        peri,
        uart::{
            baud, check_received, checked, expect, loopback, pulled_up, send, steal, transmitter,
            wait_bits,
            Sent::{self, Bad, Good},
            ERRORS, PATTERN, RATE,
        },
    };

    #[init]
    fn init() -> Clocks {
        testsuite::enable_cycle_counter();
        Cmu::new(testsuite::init().Cmu).freeze()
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

    fn new_uart<'d>(clocks: &Clocks, buffer: &'d mut [u8], with_dma: bool) -> Uart<'d, Uart0> {
        let p = steal();
        let uart = Uart::new(
            peri!(p, UART0),
            Irqs,
            peri!(p, UART0_TX),
            peri!(p, UART0_RX),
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

    /// See [`testsuite::uart::receiver`]
    fn receiver<'d>(
        clocks: &Clocks,
        buffer: &'d mut [u8],
        config: &Config,
        with_dma: bool,
    ) -> UartRx<'d, Uart1> {
        let p = steal();
        let rx = UartRx::new(
            peri!(p, UART1),
            Irqs,
            peri!(p, UART1_RX),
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

    /// See [`testsuite::uart::transmitter`]
    fn new_transmitter(clocks: &Clocks, with_dma: bool) -> UartTx<'static, Uart0> {
        let p = steal();
        let tx = UartTx::new(
            peri!(p, UART0),
            Irqs,
            peri!(p, UART0_TX),
            baud(clocks),
            &Config::default(),
        );
        if with_dma {
            tx.with_dma(dma().ch1)
        } else {
            tx
        }
    }

    /// The part of [`PATTERN`] which comes next
    fn check_pattern(range: Range<usize>, received: &[u8]) {
        assert_eq!(received, &PATTERN[range]);
    }

    /// Send and receive at the same time, more than fits in the buffer. The CPU sleeps in between
    #[test]
    #[timeout(5)]
    async fn transfer(clocks: Clocks) {
        let buffer = buffer!(32);
        for with_dma in WITH_DMA {
            let mut uart = new_uart(&clocks, buffer, with_dma);
            for _ in 0..3 {
                let (tx, rx) = uart.split_ref();
                join(
                    async {
                        unwrap!(tx.write_all(&*PATTERN).await);
                        unwrap!(tx.flush().await);
                    },
                    async {
                        let mut count = 0;
                        while count < PATTERN.len() {
                            let mut bytes = [0; 10];
                            let new = unwrap!(rx.read(&mut bytes).await);
                            assert!(new > 0);
                            check_pattern(count..count + new, &bytes[..new]);
                            count += new;
                        }
                    },
                )
                .await;
            }
            assert_eq!(uart.read_ready(), Ok(false));

            // Nothing arrives any more
            let mut bytes = [0; 10];
            let result = with_timeout(Duration::from_millis(2), uart.read(&mut bytes)).await;
            assert!(result.is_err());
            unwrap!(uart.write_all(&PATTERN[..10]).await);
            unwrap!(uart.read_exact(&mut bytes).await);
            check_pattern(0..10, &bytes);
        }
    }

    /// A UART over DMA keeps the chip in EM1 under its own names and under the ones of its channels: the channel which
    /// receives as long as it runs, and the one which sends during a `write`
    #[test]
    #[timeout(5)]
    async fn channels_keep_the_chip_in_em1(clocks: Clocks) {
        use efm32_s1_hal::emu::{blockers, Blocker};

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
        let sending: fn(Blocker) -> bool = |blocker| matches!(blocker, Blocker::Usart(_));
        let receiver: fn(Blocker) -> bool = |blocker| matches!(blocker, Blocker::UartRx(_));

        // The interrupt handler has started the channel of the receiver
        let mut uart = new_uart(&clocks, buffer!(64), true);
        assert!(are_blockers(&[rx_channel, receiver]));
        for _ in 0..3 {
            {
                let mut write = core::pin::pin!(uart.write(&PATTERN[..20]));
                assert!(poll_once(write.as_mut()).is_pending());
                assert!(are_blockers(&[rx_channel, tx_channel, sending, receiver]));
                assert_eq!(write.await, Ok(20));
            }
            unwrap!(uart.flush().await);
            assert!(are_blockers(&[rx_channel, receiver]));
            let mut bytes = [0; 20];
            unwrap!(uart.read_exact(&mut bytes).await);
            check_pattern(0..20, &bytes);
        }
        drop(uart);
        assert!(blockers().is_empty());
    }

    /// A transmitter alone keeps the chip in EM1 until everything is sent
    #[test]
    #[timeout(5)]
    async fn flush(clocks: Clocks) {
        const COUNT: usize = 50;

        for with_dma in WITH_DMA {
            let mut tx = new_transmitter(&clocks, with_dma);
            unwrap!(tx.flush().await);
            // The counter also runs in EM1
            let bit = clocks.hf_core_clk() / baud(&clocks).rate();
            for _ in 0..3 {
                let start = DWT::cycle_count();
                unwrap!(tx.write_all(&PATTERN[..COUNT]).await);
                let written = DWT::cycle_count().wrapping_sub(start) / bit;
                unwrap!(tx.flush().await);
                let flushed = DWT::cycle_count().wrapping_sub(start) / bit;
                // It takes about 2000 cycles to start the DMA, and as many until the task continues
                let latest = 475 + 3000 / bit;
                assert!(written < latest, "{} of 500 bits", written);
                let latest = 508 + 3000 / bit;
                assert!((499..latest).contains(&flushed), "{} of 500 bits", flushed);
            }

            // More bytes, while the interrupt for the end of the first one is waiting
            critical_section::with(|_| {
                unwrap!(blocking::Write::write(&mut tx, &[1]));
                unwrap!(blocking::Write::flush(&mut tx));
                unwrap!(blocking::Write::write(&mut tx, &[2, 3]));
            });
            let start = DWT::cycle_count();
            unwrap!(tx.flush().await);
            let flushed = DWT::cycle_count().wrapping_sub(start) / bit;
            assert!((19..25).contains(&flushed), "{} of 20 bits", flushed);

            // The first byte ends at any moment while the next `write` starts
            for wait in (0..3000).step_by(50) {
                unwrap!(blocking::Write::write(&mut tx, &[1]));
                wait_cycles((10 * bit + 500).saturating_sub(wait)).await;
                unwrap!(tx.write_all(&PATTERN[..8]).await);
                let start = DWT::cycle_count();
                unwrap!(tx.flush().await);
                let flushed = DWT::cycle_count().wrapping_sub(start) / bit;
                assert!((8..30).contains(&flushed), "{} of 20 bits", flushed);
            }
        }
    }

    /// Nothing gets lost or sent twice when futures are dropped at any moment
    #[test]
    #[timeout(5)]
    fn cancelled(clocks: Clocks) {
        let mut uart = new_uart(&clocks, buffer!(16), false);
        let (tx, rx) = uart.split_ref();
        let bit = clocks.hf_core_clk() / RATE;
        let (mut sent, mut received) = (0, 0);
        let mut cancelled = [0; 2];
        for i in 0.. {
            if sent < PATTERN.len() {
                match block_on_for(tx.write(&PATTERN[sent..]), i % 11 * bit) {
                    Some(count) => sent += unwrap!(count),
                    None => cancelled[0] += 1,
                }
            }
            // The second one often has to wait
            for wait in [i % 13, i % 7] {
                let mut bytes = [0; 3];
                match block_on_for(rx.read(&mut bytes), wait * bit) {
                    Some(count) => {
                        let count = unwrap!(count);
                        check_pattern(received..received + count, &bytes[..count]);
                        received += count;
                    }
                    None => cancelled[1] += 1,
                }
            }
            if received == PATTERN.len() {
                break;
            }
        }
        info!("cancelled: {}", cancelled);
        assert!(cancelled[0] > 20 && cancelled[1] > 20);
        block_on(async { unwrap!(tx.flush().await) });
        assert_eq!(rx.read_ready(), Ok(false));
    }

    /// The errors come in the right order, also if there is no space for the second one
    #[test]
    #[timeout(5)]
    fn errors(clocks: Clocks) {
        let buffer = buffer!(8);
        for with_dma in WITH_DMA {
            let mut rx = receiver(&clocks, buffer, &checked(), with_dma);
            let mut tx = transmitter(&clocks, &checked());
            for error in ERRORS {
                let other = Bad(Error::Parity);
                // The second error has to wait in the hardware, unless it directly follows the first one
                for (bytes, expected) in [
                    ([error, Good(1), Good(2), Good(3), Good(4)], 5),
                    ([Good(1), Good(2), Good(3), Good(4), error], 5),
                    ([Good(1), Good(2), error, Good(3), Good(4)], 5),
                    ([Good(1), error, Good(2), other, Good(3)], 5),
                    ([Good(1), Good(2), Good(3), error, other], 4),
                    ([Good(1), error, other, other, other], 2),
                ] {
                    let expected = &bytes[..expected];
                    send(&mut tx, &bytes);
                    check_received(&mut rx, expect(expected));

                    send(&mut tx, &bytes);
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
                send(&mut tx, &[error; 12]);
                send(&mut tx, &[Good(1), Good(2)]);
                check_received(&mut rx, expect(&[error, Good(1), Good(2)]));

                // The bytes from before the error come first
                send(&mut tx, &[Good(1), Good(2), error, Good(3)]);
                let mut bytes = [0; 8];
                assert_eq!(block_on(rx.read(&mut bytes)), Ok(2));
                assert_eq!(bytes[..3], [1, 2, 0]);
                assert!(block_on(rx.read(&mut bytes)).is_err());
                assert_eq!(block_on(rx.read(&mut bytes)), Ok(1));

                // While the buffer is full, the bad byte waits in the hardware, behind a good one
                for _ in 0..8 {
                    let sent = [1, 2, 3, 4, 5, 6, 7, 8, 9];
                    send(&mut tx, &sent.map(Good));
                    send(&mut tx, &[error]);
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

    /// The hardware has space for 3 more bytes than the buffer
    #[test]
    #[timeout(5)]
    fn overrun(clocks: Clocks) {
        fn check<const LEN: usize>(clocks: &Clocks, buffer: &mut [u8; LEN], with_dma: bool) {
            let mut rx = receiver(clocks, buffer, &checked(), with_dma);
            let mut tx = transmitter(clocks, &checked());
            let sent: [Sent; 20] = core::array::from_fn(|i| Good(i as u8));
            for count in LEN..LEN + 8 {
                send(&mut tx, &sent[..count]);
                if count <= LEN + 3 {
                    check_received(&mut rx, expect(&sent[..count]));
                } else {
                    let last = [Bad(Error::Overrun), sent[count - 1]];
                    check_received(&mut rx, expect(&sent[..LEN + 2]).chain(expect(&last)));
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

    /// The transmitter waits while the buffer of the receiver is full
    #[test]
    #[timeout(5)]
    fn flow_control(clocks: Clocks) {
        let buffer = buffer!(5);
        for with_dma in WITH_DMA {
            let (p, q) = (steal(), steal());
            // See `flow_control` for the order
            let rx = receiver(&clocks, buffer, &pulled_up(), with_dma);
            let mut tx = new_transmitter(&clocks, with_dma).with_cts(peri!(p, UART0_CTS));
            let mut rx = rx.with_rts(peri!(q, UART1_RTS));

            let mut received = 0;
            let mut fast = 0;
            let receive = async {
                while received < PATTERN.len() {
                    // Too slow about half of the time
                    if received / 50 % 2 == 0 {
                        wait_bits(&clocks, received as u32 % 7 * 30);
                    } else {
                        fast += 1;
                    }
                    let mut bytes = [0; 4];
                    let count = unwrap!(rx.read(&mut bytes).await);
                    check_pattern(received..received + count, &bytes[..count]);
                    received += count;
                }
            };
            block_on(join(receive, async {
                unwrap!(tx.write_all(&*PATTERN).await)
            }));
            assert_eq!(rx.read_ready(), Ok(false));
            assert!(fast > 20);

            // Without any `read`, the transmitter stops for good
            let sent = block_on_for(tx.write_all(&*PATTERN), clocks.hf_core_clk() / RATE * 1_000);
            assert!(sent.is_none());
            wait_bits(&clocks, 40);
            let mut count = 0;
            while rx.read_ready() == Ok(true) {
                count += unwrap!(blocking::Read::read(&mut rx, &mut [0; 1]));
                wait_bits(&clocks, 40);
            }
            // Buffer, receiver, and transmitter
            assert!((5 + 2..=5 + 3 + 3).contains(&count), "{} bytes", count);
        }
    }

    /// The traits which borrow the buffer
    #[test]
    #[timeout(5)]
    fn buf_read(clocks: Clocks) {
        let buffer = buffer!(8);
        for with_dma in WITH_DMA {
            let mut uart = new_uart(&clocks, buffer, with_dma);
            let mut count = 0;
            for i in 0..40 {
                let new = i % 5 + 1;
                unwrap!(blocking::Write::write_all(
                    &mut uart,
                    &PATTERN[count..count + new]
                ));
                let end = count + new;
                while count < end {
                    let is_async = i % 2 == 0;
                    let bytes = if is_async {
                        unwrap!(block_on(uart.fill_buf()))
                    } else {
                        unwrap!(blocking::BufRead::fill_buf(&mut uart))
                    };
                    let len = bytes.len();
                    assert!(len > 0);
                    check_pattern(count..count + len, bytes);
                    let len = len.min(2);
                    blocking::BufRead::consume(&mut uart, len);
                    count += len;
                }
            }
            // More than there is
            unwrap!(blocking::Write::write_all(&mut uart, &[1, 2, 3]));
            wait_bits(&clocks, 40);
            blocking::BufRead::consume(&mut uart, usize::MAX);
            assert_eq!(uart.read_ready(), Ok(false));
            unwrap!(blocking::Write::write_all(&mut uart, &[4]));
            assert_eq!(unwrap!(blocking::BufRead::fill_buf(&mut uart)), &[4]);
        }
    }

    /// The blocking traits of the async driver, also while its interrupt handlers can't run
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
                check_pattern(range, bytes);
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
        }
    }

    /// A dropped driver leaves nothing behind for the next one, neither in the peripheral nor in the buffer
    #[test]
    #[timeout(5)]
    fn drop_and_new(clocks: Clocks) {
        let peripheral_clocks = chip::peripheral_clocks();
        let buffer = buffer!(8);
        for bits in 0..50 {
            let mut uart = new_uart(&clocks, buffer, bits % 2 == 0);
            unwrap!(blocking::Write::write_all(&mut uart, &[0; 3]));
            let mut bytes = [0];
            {
                // Both interrupts are enabled now
                let mut write = core::pin::pin!(uart.write(&[0]));
                let _ = poll_once(write.as_mut());
            }
            wait_bits(&clocks, bits);
            drop(uart);
            assert_eq!(chip::peripheral_clocks(), peripheral_clocks);

            let mut uart = new_uart(&clocks, buffer, bits % 4 < 2);
            assert_eq!(uart.read_ready(), Ok(false));
            unwrap!(blocking::Write::write_all(&mut uart, &[bits as u8 + 1]));
            assert_eq!(block_on(uart.read(&mut bytes)), Ok(1));
            assert_eq!(bytes, [bits as u8 + 1]);

            // The halves one after the other
            let (mut tx, rx) = uart.split();
            drop(rx);
            unwrap!(block_on(async { tx.write_all(&[1, 2, 3, 4]).await }));
            unwrap!(block_on(tx.flush()));
            drop(tx);
            assert_eq!(chip::peripheral_clocks(), peripheral_clocks);
        }
    }

    /// Both directions at rates at which the CPU can't keep the line busy, so the interrupts come at all possible moments
    #[test]
    #[timeout(5)]
    fn fast(clocks: Clocks) {
        let buffer = buffer!(64);
        for with_dma in WITH_DMA {
            let mut uart = new_uart(&clocks, buffer, with_dma);
            for divider in [64, 32, 24] {
                uart.set_baud(unwrap!(Baud::new(&clocks, clocks.hf_per_clk() / divider)));
                let (tx, rx) = uart.split_ref();
                block_on(join(
                    async { unwrap!(tx.write_all(&*PATTERN).await) },
                    async {
                        let mut count = 0;
                        while count < PATTERN.len() {
                            let mut bytes = [0; 32];
                            let new = unwrap!(rx.read(&mut bytes).await);
                            check_pattern(count..count + new, &bytes[..new]);
                            count += new;
                        }
                    },
                ));
                assert_eq!(rx.read_ready(), Ok(false));
            }
        }
    }

    /// Number of bytes for [`check_counter`]
    const ROUND: usize = 2816;
    /// Much longer than a byte
    const SILENCE: Duration = Duration::from_millis(1);

    /// Baud rate as a fraction of the peripheral clock
    fn fast_baud(clocks: &Clocks, divider: u32) -> Baud {
        unwrap!(Baud::new(clocks, clocks.hf_per_clk() / divider))
    }

    /// The DMA receives while the interrupts are off, until 3/4 of the buffer are full
    #[test]
    #[timeout(5)]
    fn late_interrupts(clocks: Clocks) {
        fn check<const LEN: usize>(clocks: &Clocks, buffer: &mut [u8; LEN], divider: u32) {
            let mut rx = receiver(clocks, buffer, &pulled_up(), true);
            let mut tx = transmitter(clocks, &Config::default());
            let mut check = |sent: &[u8], divider, are_late| {
                rx.set_baud(fast_baud(clocks, divider));
                tx.set_baud(fast_baud(clocks, divider));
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
            // The hardware has space for 3 more bytes. Each round starts somewhere else in the buffer
            for start in 0..2 * LEN {
                check(&PATTERN[start..][..LEN * 3 / 4 + 3], divider, true);
                // The DMA stops when the buffer is full, and has to start again when it's empty
                check(&PATTERN[start..][..LEN + 3], 128, false);
            }
        }
        check(&clocks, buffer!(4), 64);
        check(&clocks, buffer!(5), 16);
        check(&clocks, buffer!(23), 32);
        check(&clocks, buffer!(64), 16);
    }

    /// Send and receive a few bytes, after something else
    async fn check_next<T: Instance>(tx: &mut UartTx<'_, Uart0>, rx: &mut UartRx<'_, T>) {
        // With an even number of ones, in case the receiver expects a parity bit
        const BYTES: [u8; 5] = [3, 5, 6, 9, 10];

        let mut bytes = [0; BYTES.len()];
        unwrap!(tx.write_all(&BYTES).await);
        unwrap!(rx.read_exact(&mut bytes).await);
        assert_eq!(bytes, BYTES);
        assert_eq!(rx.read_ready(), Ok(false));
    }

    /// The DMA keeps up at each rate, in both directions
    #[test]
    #[timeout(5)]
    async fn fast_dma(clocks: Clocks) {
        let buffer = buffer!(600);
        for divider in [16, 8, 6, 4] {
            let mut uart = new_uart(&clocks, buffer, true);
            uart.set_baud(fast_baud(&clocks, divider));
            let (tx, rx) = uart.split_ref();
            // More bytes per read, which need less time
            let pause = async |_| wait_cycles(300 * divider).await;
            let statistics = check_counter(tx, rx, 3 * ROUND, SILENCE, pause).await;
            info!("clock / {}: {}", divider, statistics);
            assert_eq!((statistics.overruns, statistics.gaps), (0, 0));
            assert_eq!(statistics.bytes, 3 * ROUND);
        }
    }

    /// Bytes get lost if the program is too slow, but never without an error. The receiver continues afterwards
    #[test]
    #[timeout(5)]
    async fn slow_program(clocks: Clocks) {
        let (small, large) = (buffer!(9), buffer!(200));
        for divider in [64, 16, 8, 4] {
            for buffer in [&mut small[..], &mut large[..]] {
                let mut uart = new_uart(&clocks, buffer, true);
                uart.set_baud(fast_baud(&clocks, divider));
                let (tx, rx) = uart.split_ref();
                let pause = async |reads| {
                    if reads % 5 == 0 {
                        wait_cycles(reads as u32 * 977 % 5000 * divider).await;
                    }
                };
                let statistics = check_counter(tx, rx, 2 * ROUND, SILENCE, pause).await;
                info!("clock / {}: {}", divider, statistics);
                assert!(statistics.overruns > 3 && statistics.bytes > 50);
                assert_eq!(statistics.gaps, 0);
                check_next(tx, rx).await;
            }
        }
    }

    /// With flow control, nothing gets lost at any rate, however slow the program is
    #[test]
    #[timeout(5)]
    async fn fast_flow_control(clocks: Clocks) {
        let (small, large) = (buffer!(9), buffer!(200));
        for divider in [64, 16, 8, 4] {
            for buffer in [&mut small[..], &mut large[..]] {
                let (p, q) = (steal(), steal());
                let rx = receiver(&clocks, buffer, &pulled_up(), true);
                let mut tx = new_transmitter(&clocks, true).with_cts(peri!(p, UART0_CTS));
                let mut rx = rx.with_rts(peri!(q, UART1_RTS));
                tx.set_baud(fast_baud(&clocks, divider));
                rx.set_baud(fast_baud(&clocks, divider));
                let pause = async |reads| {
                    if reads % 9 == 0 {
                        wait_cycles(reads as u32 * 977 % 500 * divider).await;
                    }
                };
                let statistics = check_counter(&mut tx, &mut rx, ROUND, SILENCE, pause).await;
                info!("clock / {}: {}", divider, statistics);
                assert_eq!((statistics.overruns, statistics.gaps), (0, 0));
                assert_eq!(statistics.bytes, ROUND);
            }
        }
    }

    /// Transfers in the memory delay the DMA of the receiver, whose channel has a lower priority here. If a byte gets lost, the error
    /// comes in about the right place
    #[test]
    #[timeout(5)]
    async fn memory_transfers(clocks: Clocks) {
        let buffer = buffer!(300);
        let destination = unwrap!(cortex_m::singleton!(: [u8; 3000] = [0; 3000]));
        for divider in [32, 16, 8, 4] {
            let mut dma = dma();
            let mut uart = new_uart(&clocks, buffer, false).with_dma(dma.ch2, dma.ch1);
            uart.set_baud(fast_baud(&clocks, divider));
            let (tx, rx) = uart.split_ref();
            let pause = async |_| {
                unwrap!(
                    dma.ch0
                        .memory_transfer_async(&COUNTER[..], &mut destination[..])
                        .await
                );
            };
            let statistics = check_counter(tx, rx, 3 * ROUND, SILENCE, pause).await;
            info!("clock / {}: {}", divider, statistics);
            assert!(statistics.bytes > 1000 && statistics.gaps <= statistics.overruns);
            assert!(divider < 16 || statistics.bytes == 3 * ROUND);
            check_next(tx, rx).await;
        }
    }

    /// A dropped driver gives the channels back which it has borrowed
    #[test]
    #[timeout(5)]
    async fn borrowed_channels(clocks: Clocks) {
        const LENGTH: usize = 40;

        let buffer = buffer!(100);
        let mut dma = dma();
        for round in 0..3 {
            let mut uart =
                new_uart(&clocks, buffer, false).with_dma(dma.ch1.reborrow(), dma.ch0.reborrow());
            let mut bytes = [0; LENGTH];
            unwrap!(uart.write_all(&PATTERN[round..][..LENGTH]).await);
            unwrap!(uart.read_exact(&mut bytes).await);
            assert_eq!(bytes, PATTERN[round..][..LENGTH]);
            // The DMA still waits for the next byte
            drop(uart);

            for channel in [&mut dma.ch0, &mut dma.ch1] {
                let mut copy = [0; LENGTH];
                unwrap!(
                    channel
                        .memory_transfer_async(&PATTERN[..LENGTH], &mut copy)
                        .await
                );
                assert_eq!(copy, PATTERN[..LENGTH]);
            }
        }
    }

    /// While a channel with a higher priority copies memory, the DMA of the receiver is too late for some bytes. There is
    /// also an error then if the interrupt handler only runs when the DMA has taken all the other bytes. A copy on a channel
    /// with a lower priority lets the receiver in after each of its blocks, and no byte gets lost.
    ///
    /// Before such a copy had blocks, it kept the receiver waiting whatever its priority was.
    #[test]
    #[timeout(5)]
    fn late_dma(clocks: Clocks) {
        const COUNT: usize = 200;

        let destination = unwrap!(cortex_m::singleton!(: [u8; 3000] = [0; 3000]));
        let mut dma = dma();
        let mut rx = receiver(&clocks, buffer!(300), &pulled_up(), false).with_dma(dma.ch1);
        let mut tx = transmitter(&clocks, &Config::default());
        rx.set_baud(fast_baud(&clocks, 8));
        tx.set_baud(fast_baud(&clocks, 8));
        for is_late in [true, false] {
            for _ in 0..10 {
                critical_section::with(|_| {
                    let channel = if is_late { &mut dma.ch0 } else { &mut dma.ch2 };
                    let _transfer = unwrap!(channel.memory_transfer(&COUNTER, destination));
                    unwrap!(blocking::Write::write_all(&mut tx, &PATTERN[..COUNT]));
                    unwrap!(blocking::Write::flush(&mut tx));
                });
                let (mut count, mut errors) = (0, 0);
                while rx.read_ready() == Ok(true) {
                    match blocking::Read::read(&mut rx, &mut [0; 10]) {
                        Ok(new) => count += new,
                        Err(error) => {
                            assert_eq!(error, Error::Overrun);
                            errors += 1;
                        }
                    }
                }
                match is_late {
                    true => assert!(errors == 1 && (COUNT / 2..COUNT).contains(&count)),
                    false => assert_eq!((errors, count), (0, COUNT)),
                }
            }
        }
    }

    /// The DMA only uses the first 8192 bytes of a larger buffer
    #[test]
    #[timeout(5)]
    async fn large_buffer(clocks: Clocks) {
        let mut uart = new_uart(&clocks, buffer!(9000), true);
        uart.set_baud(fast_baud(&clocks, 4));
        let (tx, rx) = uart.split_ref();
        // One long wait, with less bytes than fit
        let pause = async |reads| {
            if reads % 50 == 0 {
                wait_cycles(5000 * 40).await;
            }
        };
        let statistics = check_counter(tx, rx, 10 * ROUND, SILENCE, pause).await;
        info!("{}", statistics);
        assert_eq!((statistics.overruns, statistics.gaps), (0, 0));
        assert_eq!(statistics.bytes, 10 * ROUND);
    }

    /// Errors in the middle of bytes which arrive without a pause
    #[test]
    #[timeout(5)]
    async fn dma_errors(clocks: Clocks) {
        // The receiver takes the highest bit for the parity bit
        fn is_bad(index: usize) -> bool {
            [3, 4, 20, 33, 55, 80, 81, 82, 113].contains(&(index % 120))
        }
        let sent: [u8; 480] = core::array::from_fn(|i| {
            let byte = i as u8 & 0x7F;
            let parity = (byte.count_ones() & 1) as u8 ^ is_bad(i) as u8;
            byte | parity << 7
        });
        let buffer = buffer!(64);

        // At this rate, the interrupt handler can receive the bytes around an error
        let mut rx = receiver(&clocks, buffer, &checked(), true);
        let mut tx = new_transmitter(&clocks, true);
        join(async { unwrap!(tx.write_all(&sent).await) }, async {
            let mut byte = [0];
            let mut next = 0;
            while next < sent.len() {
                match rx.read(&mut byte).await {
                    Ok(_) => {
                        // Errors without a byte in between can be a single one
                        while next > 0 && is_bad(next - 1) && is_bad(next) {
                            next += 1;
                        }
                        assert!(!is_bad(next));
                        assert_eq!(byte[0], next as u8 & 0x7F);
                    }
                    Err(error) => {
                        assert!(is_bad(next));
                        assert_eq!(error, Error::Parity);
                    }
                }
                next += 1;
            }
        })
        .await;
        assert_eq!(rx.read_ready(), Ok(false));

        // Otherwise some more get lost
        for divider in [32, 8, 4] {
            rx.set_baud(fast_baud(&clocks, divider));
            tx.set_baud(fast_baud(&clocks, divider));
            let (mut count, mut errors) = (0, [0; 2]);
            join(
                async {
                    unwrap!(tx.write_all(&sent).await);
                    unwrap!(tx.flush().await);
                },
                async {
                    let mut next = Some(0);
                    let mut bytes = [0; 30];
                    while let Ok(result) =
                        with_timeout(Duration::from_millis(1), rx.read(&mut bytes)).await
                    {
                        match result {
                            Ok(new) => {
                                for &byte in &bytes[..new] {
                                    assert_eq!(byte, next.unwrap_or(byte), "after {}", count);
                                    next = Some((byte + 1) & 0x7F);
                                    count += 1;
                                }
                            }
                            Err(error) => {
                                next = None;
                                errors[(error == Error::Overrun) as usize] += 1;
                            }
                        }
                    }
                },
            )
            .await;
            info!("clock / {}: {} bytes, errors {}", divider, count, errors);
            // It continues after the first error
            assert!(count > 5 && errors[0] > 1);
            check_next(&mut tx, &mut rx).await;
        }
    }

    /// A cancelled `write` has sent the first bytes, once
    #[test]
    #[timeout(5)]
    async fn cancelled_dma(clocks: Clocks) {
        let mut uart = new_uart(&clocks, buffer!(256), true);
        let (tx, rx) = uart.split_ref();
        let bit = clocks.hf_core_clk() / RATE;
        let mut cancelled = 0;
        for i in 0..150 {
            // The CPU sends these ones, and maybe they are still in the hardware
            let first = i % 5;
            unwrap!(tx.write_all(&PATTERN[..first]).await);
            let len = first + 7 + i % 7 * 10;
            let count = block_on_for(tx.write(&PATTERN[first..len]), i as u32 * 7 % 37 * bit * 5);
            unwrap!(tx.flush().await);
            // After one more bit, the receiver has the last byte too
            wait_bits(&clocks, 1);

            let mut received = 0;
            while rx.read_ready() == Ok(true) {
                let mut bytes = [0; 40];
                let new = unwrap!(rx.read(&mut bytes).await);
                check_pattern(received..received + new, &bytes[..new]);
                received += new;
            }
            assert!((first..=len).contains(&received));
            match count {
                Some(count) => assert_eq!((unwrap!(count), received), (len - first, len)),
                None => cancelled += (received > first) as u32,
            }
        }
        info!("cancelled: {}", cancelled);
        assert!(cancelled > 40);

        // Slow enough that the hardware is still full when the DMA has started, so it hasn't sent anything
        tx.set_baud(unwrap!(Baud::new(&clocks, RATE / 4)));
        unwrap!(tx.write_all(&PATTERN[..4]).await);
        assert!(block_on_for(tx.write(&PATTERN[4..20]), 0).is_none());
        unwrap!(tx.flush().await);
        wait_bits(&clocks, 4);
        check_received(rx, PATTERN[..4].iter().map(|&byte| Ok(byte)));

        // The longest transfer wakes the task up once
        tx.set_baud(fast_baud(&clocks, 4));
        polls();
        assert_eq!(block_on(tx.write(&COUNTER)), Ok(2048));
        assert_eq!(polls(), 2);
        unwrap!(tx.flush().await);
    }

    /// Transfers with a divided peripheral clock, and after a change of the configuration
    #[test]
    #[timeout(10)]
    async fn divided_clock(_: Clocks) {
        use efm32_s1_hal::{cmu::HfPerClockPrescaler, usart::uart::Parity};
        const LEN: usize = 200;

        let buffer = buffer!(32);
        for divider in [2, 3, 8] {
            let prescaler = unwrap!(HfPerClockPrescaler::try_from_divider(divider).ok());
            let clocks = Cmu::new(steal().Cmu).with_hf_per_clk(prescaler).freeze();
            for with_dma in WITH_DMA {
                let mut uart = new_uart(&clocks, buffer, with_dma);
                for config in [loopback().with_parity(Parity::Even), loopback()] {
                    unwrap!(uart.flush().await);
                    uart.set_config(&config);
                    let (tx, rx) = uart.split_ref();
                    join(
                        async {
                            unwrap!(tx.write_all(&PATTERN[..LEN]).await);
                            unwrap!(tx.flush().await);
                        },
                        async {
                            let mut count = 0;
                            while count < LEN {
                                let mut bytes = [0; 10];
                                let new = unwrap!(rx.read(&mut bytes).await);
                                check_pattern(count..count + new, &bytes[..new]);
                                count += new;
                            }
                        },
                    )
                    .await;
                }
            }
        }
    }
}
