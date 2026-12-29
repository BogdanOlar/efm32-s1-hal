//! Blocking UART driver tests

#![no_std]
#![no_main]

#[embedded_test::tests]
mod tests {
    use cortex_m::{asm, peripheral::DWT};
    use defmt::{assert, assert_eq, info, unwrap};
    use efm32_s1_hal::{
        cmu::{Clocks, Cmu, HfPerClockPrescaler},
        interrupt::typelevel::Interrupt,
        pac,
        usart::uart::{
            Baud, BaudError, Config, DataBits, Error, Instance, Parity, RxPin, StopBits, TxPin,
            UartBlocking, UartRxBlocking, UartTxBlocking,
        },
        Peri,
    };
    use embedded_io::{Read, ReadReady, Write, WriteReady};
    use testsuite::{
        chip::{self, Uart0, Uart1, UART0_REGS},
        for_each_uart, peri,
        pin::{check_released, is_high, PinId},
        race::{check_no_glitches, check_no_lost_change},
        uart::{
            baud, check_received, checked, expect, loopback, pulled_up, receiver, send, steal,
            transmitter, wait_bits,
            Sent::{self, Bad, Good},
            ERRORS, PATTERN, RATE,
        },
    };

    #[init]
    fn init() -> Clocks {
        testsuite::enable_cycle_counter();
        Cmu::new(testsuite::init().Cmu).freeze()
    }

    fn uart0(clocks: &Clocks, config: &Config) -> UartBlocking<'static, Uart0> {
        let p = steal();
        UartBlocking::new(
            peri!(p, UART0),
            peri!(p, UART0_TX),
            peri!(p, UART0_RX),
            baud(clocks),
            config,
        )
    }

    /// Send some bytes to the driver itself. Not more at a time than fit in the hardware
    fn check_echo<T: Instance>(uart: &mut UartBlocking<'_, T>, bytes: &[u8]) {
        for bytes in bytes.chunks(3) {
            unwrap!(uart.write_all(bytes));
            let mut received = [0; 3];
            unwrap!(uart.read_exact(&mut received[..bytes.len()]));
            assert_eq!(&received[..bytes.len()], bytes);
        }
        assert!(!unwrap!(uart.read_ready()));
    }

    /// Every instance: its clock and its interrupts, and that nothing stays on after dropping the driver
    #[test]
    #[timeout(5)]
    fn instances(_: Clocks) {
        fn check<T: Instance>(
            regs: pac::usart::Usart,
            uart: Peri<'static, T>,
            tx: Peri<'static, impl TxPin<T>>,
            rx: Peri<'static, impl RxPin<T>>,
        ) {
            let clocks = Cmu::new(steal().Cmu).freeze();
            let pins = [PinId::of(&tx), PinId::of(&rx)];
            let peripheral_clocks = chip::peripheral_clocks();
            let mut uart = UartBlocking::new(uart, tx, rx, baud(&clocks), &loopback());
            assert!(chip::peripheral_clocks() != peripheral_clocks);
            check_echo(&mut uart, &PATTERN[..20]);
            unwrap!(uart.flush());

            // The interrupts of the instance, which aren't enabled in the NVIC
            regs.ifc().write(|w| w.set_txc(true));
            regs.ien().write(|w| {
                w.set_txc(true);
                w.set_rxdatav(true);
            });
            T::TxInterrupt::unpend();
            T::RxInterrupt::unpend();
            asm::delay(100);
            assert!(!T::TxInterrupt::is_pending() && !T::RxInterrupt::is_pending());
            unwrap!(uart.write(&[1]));
            unwrap!(uart.flush());
            assert!(T::TxInterrupt::is_pending() && T::RxInterrupt::is_pending());

            drop(uart);
            T::TxInterrupt::unpend();
            T::RxInterrupt::unpend();
            assert_eq!(chip::peripheral_clocks(), peripheral_clocks);
            for pin in pins {
                assert_eq!(pin.mode(), 0);
            }
        }
        let p = steal();
        for_each_uart!(p, check);
    }

    /// A driver leaves the registers as they were after the reset of the chip
    #[test]
    #[timeout(5)]
    fn drop_resets_registers(_: Clocks) {
        // Without `STATUS`, where `TXC` stays set
        fn registers(regs: pac::usart::Usart) -> [u32; 11] {
            [
                regs.ctrl().read().0,
                regs.frame().read().0,
                regs.trigctrl().read().0,
                regs.clkdiv().read().0,
                regs.if_().read().0,
                regs.ien().read().0,
                regs.timing().read().0,
                regs.ctrlx().read().0,
                regs.routepen().read().0,
                regs.routeloc0().read().0,
                regs.routeloc1().read().0,
            ]
        }

        fn check<T: Instance>(
            regs: pac::usart::Usart,
            uart: Peri<'static, T>,
            tx: Peri<'static, impl TxPin<T>>,
            rx: Peri<'static, impl RxPin<T>>,
        ) {
            let clocks = Cmu::new(steal().Cmu).freeze();
            chip::enable_uart_clocks();
            let after_reset = registers(regs);

            let config = loopback()
                .with_data_bits(DataBits::Seven)
                .with_parity(Parity::Odd)
                .with_stop_bits(StopBits::Two);
            let mut uart = UartBlocking::new(uart, tx, rx, baud(&clocks), &config);
            check_echo(&mut uart, &[1, 2, 3]);
            assert!(registers(regs) != after_reset);

            drop(uart);
            chip::enable_uart_clocks();
            assert_eq!(registers(regs), after_reset);
        }
        let p = steal();
        for_each_uart!(p, check);
    }

    /// Time to send some bytes, in cycles of the core clock
    fn cycles_to_send(tx: &mut impl Write, bytes: &[u8]) -> u32 {
        let start = DWT::cycle_count();
        unwrap!(tx.write_all(bytes).map_err(|_| "write"));
        unwrap!(tx.flush().map_err(|_| "flush"));
        DWT::cycle_count().wrapping_sub(start)
    }

    /// Check the time to send some bytes with `bits` half bits each
    fn check_duration(clocks: &Clocks, tx: &mut impl Write, baud: Baud, half_bits: u32) {
        const COUNT: u32 = 40;

        let cycles = cycles_to_send(tx, &PATTERN[..COUNT as usize]);
        let bit = clocks.hf_core_clk() / baud.rate();
        let expected = (u64::from(clocks.hf_core_clk()) * u64::from(COUNT * half_bits))
            / u64::from(baud.rate())
            / 2;
        // The start of the first byte can take one more bit
        let expected = expected as u32..=expected as u32 + bit + expected as u32 / 1_000 + 500;
        assert!(
            expected.contains(&cycles),
            "{}: {} instead of {} to {} cycles",
            baud,
            cycles,
            expected.start(),
            expected.end()
        );
    }

    #[test]
    #[timeout(10)]
    fn baud_rates(clocks: Clocks) {
        let mut uart = uart0(&clocks, &loopback());
        let clock = clocks.hf_per_clk();
        for rate in [
            2_400,
            9_600,
            115_200,
            460_800,
            clock / 16 - 3,
            clock / 16 + 3,
        ] {
            let baud = unwrap!(Baud::new(&clocks, rate));
            let error = baud.rate().abs_diff(rate) * 1_000 / rate;
            info!("{} for {}", baud, rate);
            assert!(error < 16 && (error == 0 || rate > clock / 256));

            uart.set_baud(baud);
            check_echo(&mut uart, &PATTERN[..10]);
            if rate < clock / 32 {
                check_duration(&clocks, &mut uart, baud, 20);
                // The bytes which nobody has read
                while uart.read_ready() == Ok(true) {
                    let _ = uart.read(&mut [0; 4]);
                }
            }
        }
        // Too fast for `write`
        for divider in [4, 5, 6, 7, 8, 15] {
            let baud = unwrap!(Baud::new(&clocks, clock / divider));
            assert!(baud.rate().abs_diff(clock / divider) <= clock / divider / 60);
            uart.set_baud(baud);
            check_echo(&mut uart, &PATTERN[..100]);
        }
    }

    /// The limits of the hardware, also with another peripheral clock
    #[test]
    #[timeout(5)]
    fn baud_limits(_: Clocks) {
        let prescaler = unwrap!(HfPerClockPrescaler::try_from_divider(8).ok());
        for prescaler in [HfPerClockPrescaler::default(), prescaler] {
            let clocks = Cmu::new(steal().Cmu).with_hf_per_clk(prescaler).freeze();
            let clock = clocks.hf_per_clk();
            assert_eq!(Baud::new(&clocks, 0), Err(BaudError));
            assert_eq!(Baud::new(&clocks, clock / 4 + 1), Err(BaudError));
            assert_eq!(Baud::new(&clocks, u32::MAX), Err(BaudError));
            assert_eq!(unwrap!(Baud::new(&clocks, clock / 4)).rate(), clock / 4);
            let lowest = clock.div_ceil(16 * 0x8000);
            assert_eq!(Baud::new(&clocks, lowest - 1), Err(BaudError));
            assert!(unwrap!(Baud::new(&clocks, lowest)).rate().abs_diff(lowest) <= 1);

            let mut uart = uart0(&clocks, &loopback());
            for rate in [9_600, clock / 4] {
                uart.set_baud(unwrap!(Baud::new(&clocks, rate)));
                check_echo(&mut uart, &PATTERN[..10]);
            }
        }
    }

    /// Every format of the bytes. The other UART has the same one, but only sees one stop bit.
    #[test]
    #[timeout(10)]
    fn formats(clocks: Clocks) {
        for (data_bits, mask) in [(DataBits::Seven, 0x7F), (DataBits::Eight, 0xFF)] {
            for parity in [Parity::None, Parity::Even, Parity::Odd] {
                for (stop_bits, half_stop_bits) in [
                    (StopBits::One, 2),
                    (StopBits::OneAndAHalf, 3),
                    (StopBits::Two, 4),
                ] {
                    let config = pulled_up().with_data_bits(data_bits).with_parity(parity);
                    let mut rx = receiver(&clocks, &config);
                    let mut tx = transmitter(&clocks, &config.with_stop_bits(stop_bits));
                    for bytes in [[0x00, 0xFF, 0x80], [0x01, 0xA6, 0x7F]] {
                        unwrap!(tx.write_all(&bytes));
                        unwrap!(tx.flush());
                        check_received(&mut rx, bytes.map(|byte| Ok(byte & mask)));
                    }

                    let half_bits = 2 // start bit
                        + if data_bits == DataBits::Seven { 14 } else { 16 }
                        + if parity == Parity::None { 0 } else { 2 }
                        + half_stop_bits;
                    check_duration(&clocks, &mut tx, baud(&clocks), half_bits);
                }
            }
        }
    }
    /// The errors come in the right order, and the receiver continues after them
    #[test]
    #[timeout(5)]
    fn errors(clocks: Clocks) {
        let mut rx = receiver(&clocks, &checked());
        let mut tx = transmitter(&clocks, &checked());
        for error in ERRORS {
            for bytes in [
                [error, Good(1), Good(2)],
                [Good(1), error, Good(2)],
                [Good(1), Good(2), error],
                [error, Good(1), error],
                [error, error, error],
            ] {
                send(&mut tx, &bytes);
                check_received(&mut rx, expect(&bytes));
            }

            // The bytes from before the error come first
            send(&mut tx, &[Good(1), Good(2), error]);
            let mut bytes = [0; 8];
            assert_eq!(rx.read(&mut bytes), Ok(2));
            assert_eq!(bytes[..3], [1, 2, 0]);
            assert!(rx.read(&mut bytes).is_err());
            assert_eq!(rx.read_ready(), Ok(false));
        }
    }

    /// The bytes which don't fit in the hardware get lost, and the error is where they were
    #[test]
    #[timeout(5)]
    fn overrun(clocks: Clocks) {
        let mut rx = receiver(&clocks, &checked());
        let mut tx = transmitter(&clocks, &checked());
        for count in 1..10 {
            let sent: [Sent; 10] = core::array::from_fn(|i| Good(i as u8));
            send(&mut tx, &sent[..count]);
            match count {
                ..4 => check_received(&mut rx, expect(&sent[..count])),
                4.. => {
                    let expected = [sent[0], sent[1], Bad(Error::Overrun), sent[count - 1]];
                    check_received(&mut rx, expect(&expected));
                }
            }
        }

        for error in ERRORS {
            send(&mut tx, &[Good(1), error, Good(3), Good(4), error]);
            check_received(
                &mut rx,
                expect(&[Good(1), error, Bad(Error::Overrun), error]),
            );
        }

        // Again, after the first byte was read
        send(&mut tx, &[1, 2, 3, 4].map(Good));
        assert_eq!(rx.read(&mut [0]), Ok(1));
        send(&mut tx, &[5, 6].map(Good));
        let expected = [
            Good(2),
            Bad(Error::Overrun),
            Good(4),
            Bad(Error::Overrun),
            Good(6),
        ];
        check_received(&mut rx, expect(&expected));
    }

    /// Changes the level of the TX pin of [`transmitter`] directly
    ///
    /// The GPIO can't do that, since a USART also controls the level of its RX pin if that is an output.
    fn set_line(is_high: bool) {
        UART0_REGS.ctrl().modify(|w| w.set_txinv(!is_high));
    }

    /// Call `f` for each bit of a byte: the start bit, the data bits from the lowest one on, and the stop bit
    fn for_each_bit(start: u32, bit: u32, mut f: impl FnMut(u32)) {
        for i in 0..10 {
            while DWT::cycle_count().wrapping_sub(start) < i * bit {}
            f(i);
        }
        while DWT::cycle_count().wrapping_sub(start) < 10 * bit {}
    }

    /// Send a byte without a UART
    fn software_send(clocks: &Clocks, byte: u8) {
        let frame = u32::from(byte) << 1 | 1 << 9;
        critical_section::with(|_| {
            for_each_bit(DWT::cycle_count(), clocks.hf_core_clk() / RATE, |i| {
                set_line(frame & 1 << i != 0)
            });
        });
    }

    /// Receive a byte without a UART
    fn software_receive(clocks: &Clocks, is_high: impl Fn() -> bool, send: impl FnOnce()) -> u8 {
        let bit = clocks.hf_core_clk() / RATE;
        critical_section::with(|_| {
            assert!(is_high());
            send();
            while is_high() {}
            asm::delay(bit / 4);
            let mut frame = 0;
            for_each_bit(DWT::cycle_count(), bit, |i| {
                frame |= u32::from(is_high()) << i
            });
            assert_eq!(frame & 0x201, 0x200, "start and stop bits");
            (frame >> 1) as u8
        })
    }

    /// Each half continues to work after the other one was dropped. The other side is no USART, so this also shows that the
    /// bytes look right from the outside
    #[test]
    #[timeout(5)]
    fn halves(clocks: Clocks) {
        const BYTES: [u8; 6] = [0x00, 0xFF, 0x01, 0x80, 0x35, 0xCA];

        fn check_tx(clocks: &Clocks, tx: &mut UartTxBlocking<'_, Uart1>) {
            let p = steal();
            for byte in BYTES {
                let received = software_receive(clocks, is_high(&peri!(p, UART1_TX)), || {
                    assert_eq!(tx.write(&[byte]), Ok(1))
                });
                assert_eq!(received, byte);
                unwrap!(tx.flush());
            }
        }

        fn check_rx(clocks: &Clocks, rx: &mut UartRxBlocking<'_, Uart1>) {
            for byte in BYTES {
                software_send(clocks, byte);
                check_received(rx, [Ok(byte)]);
            }
        }

        fn uart1(
            clocks: &Clocks,
        ) -> (
            UartTxBlocking<'static, Uart1>,
            UartRxBlocking<'static, Uart1>,
        ) {
            let p = steal();
            UartBlocking::new(
                peri!(p, UART1),
                peri!(p, UART1_TX),
                peri!(p, UART1_RX),
                baud(clocks),
                &pulled_up(),
            )
            .split()
        }

        let peripheral_clocks = chip::peripheral_clocks();
        let (mut tx, mut rx) = uart1(&clocks);
        let line = transmitter(&clocks, &Config::default());
        check_tx(&clocks, &mut tx);
        check_rx(&clocks, &mut rx);
        drop(tx);
        check_rx(&clocks, &mut rx);
        drop((line, rx));
        assert_eq!(chip::peripheral_clocks(), peripheral_clocks);

        let (mut tx, rx) = uart1(&clocks);
        drop(rx);
        check_tx(&clocks, &mut tx);
        drop(tx);
        assert_eq!(chip::peripheral_clocks(), peripheral_clocks);

        // Drivers with only one half
        let p = steal();
        let mut tx = UartTxBlocking::new(
            peri!(p, UART1),
            peri!(p, UART1_TX),
            baud(&clocks),
            &Config::default(),
        );
        check_tx(&clocks, &mut tx);
        drop(tx);
        let mut rx = receiver(&clocks, &pulled_up());
        let line = transmitter(&clocks, &Config::default());
        check_rx(&clocks, &mut rx);
        drop((line, rx));
        assert_eq!(chip::peripheral_clocks(), peripheral_clocks);
    }

    /// The line is low for much longer than a byte
    #[test]
    #[timeout(5)]
    fn long_break(clocks: Clocks) {
        let mut rx = receiver(&clocks, &pulled_up());
        let _line = transmitter(&clocks, &Config::default());
        for bits in [15, 100, 1_000] {
            software_send(&clocks, 0x35);
            set_line(false);
            wait_bits(&clocks, bits);
            set_line(true);
            wait_bits(&clocks, 1);
            software_send(&clocks, 0xCA);
            check_received(&mut rx, [Ok(0x35), Err(Error::Break), Ok(0xCA)]);
        }
    }

    /// Without another device, the pull-up resistor keeps the line high
    #[test]
    #[timeout(5)]
    fn pull_up(clocks: Clocks) {
        let mut rx = receiver(&clocks, &pulled_up());
        wait_bits(&clocks, 100);
        let p = steal();
        assert!(is_high(&peri!(p, UART1_RX))());
        assert_eq!(rx.read_ready(), Ok(false));
        assert_eq!(PinId::of(&peri!(p, UART1_RX)).mode(), 2);
        rx.set_config(&Config::default());
        assert_eq!(PinId::of(&peri!(p, UART1_RX)).mode(), 1);
    }

    /// The transmitter waits while the receiver is full. Without that, only 3 bytes would arrive
    #[test]
    #[timeout(5)]
    fn flow_control(clocks: Clocks) {
        let (p, q) = (steal(), steal());
        let mut rx = receiver(&clocks, &pulled_up());
        let mut tx = transmitter(&clocks, &Config::default()).with_cts(peri!(p, UART0_CTS));
        // After the CTS input, since both configure the pin
        rx = rx.with_rts(peri!(q, UART1_RTS));

        // As much as possible
        let fill = |tx: &mut UartTxBlocking<'_, _>, sent: &mut usize| loop {
            wait_bits(&clocks, 40);
            if !unwrap!(tx.write_ready()) || *sent == PATTERN.len() {
                break;
            }
            *sent += unwrap!(tx.write(&PATTERN[*sent..]));
        };
        let p = steal();
        let is_waiting = is_high(&peri!(p, UART0_CTS));
        let (mut sent, mut received) = (0, 0);
        assert!(!is_waiting());
        while received < PATTERN.len() {
            fill(&mut tx, &mut sent);
            assert!(sent - received <= 8);
            assert!(is_waiting() || sent == PATTERN.len());
            // Different numbers of bytes
            for _ in 0..received % 7 + 1 {
                let mut bytes = [0; 2];
                let count = unwrap!(rx.read(&mut bytes));
                assert_eq!(bytes[..count], PATTERN[received..][..count]);
                received += count;
                if received == sent {
                    break;
                }
            }
        }
        unwrap!(tx.flush());
        assert_eq!(rx.read_ready(), Ok(false));
        assert!(!is_waiting());
    }

    /// `flush` returns once all the bytes are sent, and `write` before that
    #[test]
    #[timeout(5)]
    fn flush_waits(clocks: Clocks) {
        let mut tx = transmitter(&clocks, &Config::default());
        let bit = clocks.hf_core_clk() / RATE;
        // Nothing to wait for
        unwrap!(tx.flush());
        for _ in 0..3 {
            let start = DWT::cycle_count();
            unwrap!(tx.write_all(&[1, 2, 3]));
            let written = DWT::cycle_count().wrapping_sub(start);
            unwrap!(tx.flush());
            let flushed = DWT::cycle_count().wrapping_sub(start);
            assert!(written < 21 * bit, "{} of {} cycles", written, 30 * bit);
            assert!(flushed >= 30 * bit, "{} of {} cycles", flushed, 30 * bit);
            unwrap!(tx.flush());
        }
    }

    /// The halves can be used at different priorities, although they share some registers
    #[test]
    #[timeout(5)]
    fn shared_registers(clocks: Clocks) {
        let (mut tx, mut rx) = uart0(&clocks, &loopback()).split();
        // The oversampling is in the same register as the loopback mode
        let bauds =
            [1_000_000, clocks.hf_per_clk() / 4].map(|rate| unwrap!(Baud::new(&clocks, rate)));
        tx.set_baud(bauds[0]);
        let initial = UART0_REGS.ctrl().read().ovs();
        check_no_lost_change(
            |is_fast| tx.set_baud(bauds[usize::from(is_fast)]),
            || UART0_REGS.ctrl().read().ovs() != initial,
            || {
                rx.set_config(&Config::default());
                rx.set_config(&loopback());
            },
        );
    }

    /// The line is already high when a new transmitter starts to control it, and stays high until it's released
    #[test]
    #[timeout(5)]
    fn no_glitches(clocks: Clocks) {
        let p = steal();
        check_no_glitches(PinId::of(&peri!(p, UART0_TX)), || {
            drop(transmitter(&clocks, &Config::default()))
        });
    }

    /// The pins can be used for something else after dropping the driver, even while it sends
    #[test]
    #[timeout(5)]
    fn drop_releases_pins(clocks: Clocks) {
        let p = steal();
        let peripheral_clocks = chip::peripheral_clocks();
        let mut uart = uart0(&clocks, &Config::default())
            .with_flow_control(peri!(p, UART0_RTS), peri!(p, UART0_CTS));
        unwrap!(uart.write(&[1, 2]));
        drop(uart);
        assert_eq!(chip::peripheral_clocks(), peripheral_clocks);
        let p = steal();
        check_released(peri!(p, UART0_TX));
        check_released(peri!(p, UART0_RX));
        check_released(peri!(p, UART0_RTS));
        check_released(peri!(p, UART0_CTS));

        // Nothing is left of the earlier bytes and settings
        let mut uart = uart0(&clocks, &loopback());
        check_echo(&mut uart, &PATTERN[..10]);
    }
}
