//! Async UART driver tests

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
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
        usart::uart::{Baud, Config, Error, Uart, UartRx, UartTx},
    };
    use embassy_futures::{join::join, poll_once};
    use embassy_time::{with_timeout, Duration};
    // The blocking traits have the same functions
    use embedded_io::{self as blocking, ReadReady, WriteReady};
    use embedded_io_async::{BufRead, Read, Write};
    use testsuite::{
        block::{block_on, block_on_for},
        chip::{self, Uart0, Uart1},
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

    fn new_uart<'d>(clocks: &Clocks, buffer: &'d mut [u8]) -> Uart<'d, Uart0> {
        let p = steal();
        Uart::new(
            peri!(p, UART0),
            Irqs,
            peri!(p, UART0_TX),
            peri!(p, UART0_RX),
            buffer,
            baud(clocks),
            &loopback(),
        )
    }

    /// See [`testsuite::uart::receiver`]
    fn receiver<'d>(clocks: &Clocks, buffer: &'d mut [u8], config: &Config) -> UartRx<'d, Uart1> {
        let p = steal();
        UartRx::new(
            peri!(p, UART1),
            Irqs,
            peri!(p, UART1_RX),
            buffer,
            baud(clocks),
            config,
        )
    }

    /// See [`testsuite::uart::transmitter`]
    fn new_transmitter(clocks: &Clocks) -> UartTx<'static, Uart0> {
        let p = steal();
        UartTx::new(
            peri!(p, UART0),
            Irqs,
            peri!(p, UART0_TX),
            baud(clocks),
            &Config::default(),
        )
    }

    /// The part of [`PATTERN`] which comes next
    fn check_pattern(range: Range<usize>, received: &[u8]) {
        assert_eq!(received, &PATTERN[range]);
    }

    /// Send and receive at the same time, more than fits in the buffer. The CPU sleeps in between
    #[test]
    #[timeout(5)]
    async fn transfer(clocks: Clocks) {
        let mut uart = new_uart(&clocks, buffer!(32));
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

    /// A transmitter alone keeps the chip in EM1 until everything is sent
    #[test]
    #[timeout(5)]
    async fn flush(clocks: Clocks) {
        const COUNT: usize = 50;

        let mut tx = new_transmitter(&clocks);
        unwrap!(tx.flush().await);
        // The counter also runs in EM1
        let bit = clocks.hf_core_clk() / baud(&clocks).rate();
        for _ in 0..3 {
            let start = DWT::cycle_count();
            unwrap!(tx.write_all(&PATTERN[..COUNT]).await);
            let written = DWT::cycle_count().wrapping_sub(start) / bit;
            unwrap!(tx.flush().await);
            let flushed = DWT::cycle_count().wrapping_sub(start) / bit;
            assert!(written < 485, "{} of 500 bits", written);
            assert!((499..510).contains(&flushed), "{} of 500 bits", flushed);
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
    }

    /// Nothing gets lost or sent twice when futures are dropped at any moment
    #[test]
    #[timeout(5)]
    fn cancelled(clocks: Clocks) {
        let mut uart = new_uart(&clocks, buffer!(16));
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
            let mut bytes = [0; 3];
            match block_on_for(rx.read(&mut bytes), i % 13 * bit) {
                Some(count) => {
                    let count = unwrap!(count);
                    check_pattern(received..received + count, &bytes[..count]);
                    received += count;
                }
                None => cancelled[1] += 1,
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
        let mut rx = receiver(&clocks, buffer!(8), &checked());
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
        }
    }

    /// The hardware has space for 3 more bytes than the buffer
    #[test]
    #[timeout(5)]
    fn overrun(clocks: Clocks) {
        fn check<const LEN: usize>(clocks: &Clocks, buffer: &mut [u8; LEN]) {
            let mut rx = receiver(clocks, buffer, &checked());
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
        check(&clocks, buffer!(1));
        check(&clocks, buffer!(5));
        check(&clocks, buffer!(8));
    }

    /// The transmitter waits while the buffer of the receiver is full
    #[test]
    #[timeout(5)]
    fn flow_control(clocks: Clocks) {
        let (p, q) = (steal(), steal());
        // See `flow_control` for the order
        let rx = receiver(&clocks, buffer!(5), &pulled_up());
        let mut tx = new_transmitter(&clocks).with_cts(peri!(p, UART0_CTS));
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

    /// The traits which borrow the buffer
    #[test]
    #[timeout(5)]
    fn buf_read(clocks: Clocks) {
        let mut uart = new_uart(&clocks, buffer!(8));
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

    /// The blocking traits of the async driver, also while its interrupt handlers can't run
    #[test]
    #[timeout(5)]
    fn as_blocking(clocks: Clocks) {
        let mut uart = new_uart(&clocks, buffer!(16));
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

    /// A dropped driver leaves nothing behind for the next one, neither in the peripheral nor in the buffer
    #[test]
    #[timeout(5)]
    fn drop_and_new(clocks: Clocks) {
        let peripheral_clocks = chip::peripheral_clocks();
        let buffer = buffer!(8);
        for bits in 0..50 {
            let mut uart = new_uart(&clocks, buffer);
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

            let mut uart = new_uart(&clocks, buffer);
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
        let mut uart = new_uart(&clocks, buffer!(64));
        for divider in [64, 24, 16] {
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
