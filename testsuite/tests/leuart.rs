//! Blocking LEUART driver tests

#![no_std]
#![no_main]

#[embedded_test::tests]
mod tests {
    use cortex_m::{asm, peripheral::DWT};
    use defmt::{assert, assert_eq, info, unwrap};
    use efm32_s1_hal::{
        cmu::{Clocks, Cmu, HfClkLePrescaler, LfBClockSource},
        interrupt::typelevel::Interrupt,
        leuart::{
            Baud, BaudError, Error, Instance, LeUartBlocking, LeUartRxBlocking, LeUartTxBlocking,
            Parity, RxPin, StopBits, TxPin,
        },
        pac::{self, cmu::vals::Lfb, CMU},
        Peri,
    };
    use embedded_io::{Read, ReadReady, Write, WriteReady};
    use testsuite::{
        chip::{LeUart, LeUartReceiver, LeUartSender, LEUART_SENDER_REGS},
        for_each_leuart,
        leuart::{
            self, baud, blocking, blocking_rx, blocking_tx, checked, loopback, pulled_up, receiver,
            send, sender, uart_baud, wait_bits, Config, RATE,
        },
        peri,
        pin::{check_released, is_high, PinId},
        race::check_no_glitches,
        uart::{
            check_received, expect, steal,
            Sent::{self, Bad, Good},
            ERRORS, PATTERN,
        },
    };

    use efm32_s1_hal::usart::uart::{UartRxBlocking, UartTxBlocking};

    #[init]
    fn init() -> Clocks {
        leuart::init()
    }

    /// Whether the clocks of the LEUARTs are on
    fn are_clocks_on() -> bool {
        CMU.lfbclken0().read().0 != 0
    }

    /// Send some bytes to the driver itself. Not more at a time than fit in the hardware
    fn check_echo<T: Instance>(uart: &mut LeUartBlocking<'_, T>, bytes: &[u8]) {
        for bytes in bytes.chunks(2) {
            unwrap!(uart.write_all(bytes));
            let mut received = [0; 2];
            unwrap!(uart.read_exact(&mut received[..bytes.len()]));
            assert_eq!(&received[..bytes.len()], bytes);
        }
        assert!(!unwrap!(uart.read_ready()));
    }

    /// Send some bytes to a USART
    fn check_tx(
        tx: &mut LeUartTxBlocking<'_, LeUart>,
        rx: &mut UartRxBlocking<'_, LeUartReceiver>,
        bytes: &[u8],
    ) {
        for bytes in bytes.chunks(3) {
            unwrap!(tx.write_all(bytes));
            check_received(rx, bytes.iter().copied().map(Ok));
        }
        unwrap!(tx.flush());
    }

    /// Receive some bytes from a USART
    fn check_rx(
        tx: &mut UartTxBlocking<'_, LeUartSender>,
        rx: &mut LeUartRxBlocking<'_, LeUart>,
        bytes: &[u8],
    ) {
        for bytes in bytes.chunks(2) {
            unwrap!(tx.write_all(bytes));
            check_received(rx, bytes.iter().copied().map(Ok));
        }
    }

    /// Every instance: its clock and its interrupt, and that nothing stays on after dropping the driver
    #[test]
    #[timeout(5)]
    fn instances(_: Clocks) {
        fn check<T: Instance>(
            regs: pac::leuart::LeUart,
            uart: Peri<'static, T>,
            tx: Peri<'static, impl TxPin<T>>,
            rx: Peri<'static, impl RxPin<T>>,
        ) {
            let clocks = Cmu::new(steal().Cmu).freeze();
            let pins = [PinId::of(&tx), PinId::of(&rx)];
            assert!(!are_clocks_on());
            let mut uart = LeUartBlocking::new(uart, tx, rx, baud(&clocks), &loopback());
            assert!(are_clocks_on());
            check_echo(&mut uart, &PATTERN[..20]);
            unwrap!(uart.flush());

            // The interrupt of the instance, which isn't enabled in the NVIC
            regs.ien().write(|w| w.set_rxdatav(true));
            T::Interrupt::unpend();
            asm::delay(100);
            assert!(!T::Interrupt::is_pending());
            check_echo(&mut uart, &[1]);
            assert!(T::Interrupt::is_pending());

            drop(uart);
            T::Interrupt::unpend();
            assert!(!are_clocks_on());
            for pin in pins {
                assert_eq!(pin.mode(), 0);
            }
        }
        let p = steal();
        for_each_leuart!(p, check);
    }

    /// A driver doesn't depend on what the registers were before
    #[test]
    #[timeout(5)]
    fn any_registers(_: Clocks) {
        fn check<T: Instance>(
            regs: pac::leuart::LeUart,
            uart: Peri<'static, T>,
            tx: Peri<'static, impl TxPin<T>>,
            rx: Peri<'static, impl RxPin<T>>,
        ) {
            let clocks = Cmu::new(steal().Cmu).freeze();
            CMU.lfbclken0().write(|w| w.0 = 3);
            // All of them, except the DMA wake-up of the receiver, which needs a special order
            regs.ctrl().write(|w| w.0 = 0xBFFF);
            regs.clkdiv().write(|w| w.0 = 0x1_FFF8);
            regs.startframe().write(|w| w.0 = 0x1FF);
            regs.sigframe().write(|w| w.0 = 0x1FF);
            regs.pulsectrl().write(|w| w.0 = 0x3F);
            regs.input().write(|w| w.0 = 0x3F);
            regs.cmd().write(|w| {
                w.set_rxen(true);
                w.set_txen(true);
                w.set_rxblocken(true);
            });
            while regs.syncbusy().read().0 != 0 {}
            regs.txdata().write(|w| w.set_txdata(0x55));
            regs.ifs().write(|w| w.0 = 0x7F9);

            let mut uart = LeUartBlocking::new(uart, tx, rx, baud(&clocks), &loopback());
            check_echo(&mut uart, &PATTERN[..6]);
        }
        let p = steal();
        for_each_leuart!(p, check);
    }

    /// Check the time to send some bytes with `bits` bits each
    fn check_duration(clocks: &Clocks, tx: &mut impl Write, baud: Baud, bits: u32) {
        const COUNT: u32 = 20;

        let start = DWT::cycle_count();
        unwrap!(tx
            .write_all(&PATTERN[..COUNT as usize])
            .map_err(|_| "write"));
        unwrap!(tx.flush().map_err(|_| "flush"));
        let cycles = DWT::cycle_count().wrapping_sub(start);

        let core_clock = clocks.hf_core_clk();
        let bit = core_clock / baud.rate();
        let expected = COUNT * bits * bit;
        // Each byte is synchronized to the low frequency clock, and also the end of the last one
        let cycle = core_clock / unwrap!(clocks.lfb_clk()).frequency();
        let latest = expected + 2 * bit + 10 * cycle + 1_000;
        assert!(
            (expected - cycle..latest).contains(&cycles),
            "{}: {} instead of {} to {} cycles",
            baud,
            cycles,
            expected,
            latest
        );
    }

    /// Compare the baud rates with the ones of the USARTs, which have another clock on the boards
    #[test]
    #[timeout(10)]
    fn baud_rates(clocks: Clocks) {
        let lfb = unwrap!(clocks.lfb_clk());
        let bauds = || {
            [1_200, 2_400, 4_800, 9_600, 19_200, 115_200]
                .into_iter()
                .filter_map(|rate| Some((rate, Baud::new(lfb, rate).ok()?)))
        };
        assert!(bauds().count() >= 3);

        let mut rx = receiver(&clocks, Parity::None);
        let mut tx = blocking_tx(&clocks, &Config::default());
        for (rate, baud) in bauds() {
            info!("{} for {}", baud, rate);
            assert!(baud.rate().abs_diff(rate) * 190 <= rate);
            tx.set_baud(baud);
            rx.set_baud(uart_baud(&clocks, rate));
            check_tx(&mut tx, &mut rx, &PATTERN[..20]);
            check_duration(&clocks, &mut tx, baud, 10);
            // The bytes which nobody has read
            while rx.read_ready() == Ok(true) {
                let _ = rx.read(&mut [0; 4]);
            }
        }
        drop((tx, rx));

        let mut rx = blocking_rx(&clocks, &pulled_up());
        let mut tx = sender(&clocks, Parity::None);
        for (rate, baud) in bauds() {
            rx.set_baud(baud);
            tx.set_baud(uart_baud(&clocks, rate));
            check_rx(&mut tx, &mut rx, &PATTERN[..20]);
        }
    }

    /// The limits of the hardware, with each clock
    #[test]
    #[timeout(10)]
    fn baud_limits(_: Clocks) {
        for source in [
            LfBClockSource::LfRco,
            LfBClockSource::UlfRco,
            LfBClockSource::HfClkLe(HfClkLePrescaler::Div4),
            // 20 or 25 MHz with the crystals of the boards. The library of the vendor divides by 4 above 32 MHz, but
            // the manuals have no limit for this clock
            LfBClockSource::HfClkLe(HfClkLePrescaler::Div2),
        ] {
            let clocks = Cmu::new(steal().Cmu).with_lfb_clk(source).freeze();
            let lfb = unwrap!(clocks.lfb_clk());
            let clock = lfb.frequency();
            info!("{} Hz", clock);
            assert_eq!(Baud::new(lfb, 0), Err(BaudError));
            assert_eq!(Baud::new(lfb, clock * 35 / 100), Err(BaudError));
            assert_eq!(Baud::new(lfb, clock), Err(BaudError));
            assert_eq!(Baud::new(lfb, u32::MAX), Err(BaudError));
            let highest = unwrap!(Baud::new(lfb, clock / 3));
            assert!(highest.rate().abs_diff(clock / 3) <= 1);
            assert_eq!(Baud::new(lfb, clock / 514), Err(BaudError));
            let lowest = unwrap!(Baud::new(lfb, clock.div_ceil(512)));

            let p = steal();
            let mut uart = LeUartBlocking::new(
                peri!(p, LEUART),
                peri!(p, LEUART_TX),
                peri!(p, LEUART_RX),
                highest,
                &loopback(),
            );
            check_echo(&mut uart, &PATTERN[..10]);
            if clock > 1_000 {
                unwrap!(uart.flush());
                uart.set_baud(lowest);
                check_echo(&mut uart, &PATTERN[..4]);
            }
        }

        CMU.lfbclksel().write(|w| w.set_lfb(Lfb::Disabled));
        let clocks = Cmu::new(steal().Cmu).freeze();
        assert_eq!(clocks.lfb_clk(), None);
    }

    /// Every format of the bytes, compared with a USART, which only sees one stop bit
    #[test]
    #[timeout(5)]
    fn formats(clocks: Clocks) {
        const BYTES: [u8; 6] = [0x00, 0xFF, 0x80, 0x01, 0xA6, 0x7F];

        for parity in [Parity::None, Parity::Even, Parity::Odd] {
            for (stop_bits, bits) in [(StopBits::One, 1), (StopBits::Two, 2)] {
                let config = pulled_up().with_parity(parity).with_stop_bits(stop_bits);
                let mut rx = receiver(&clocks, parity);
                let mut tx = blocking_tx(&clocks, &config);
                check_tx(&mut tx, &mut rx, &BYTES);
                let bits = 9 + bits + u32::from(parity != Parity::None);
                check_duration(&clocks, &mut tx, baud(&clocks), bits);
                drop((tx, rx));

                let mut rx = blocking_rx(&clocks, &config);
                let mut tx = sender(&clocks, parity);
                check_rx(&mut tx, &mut rx, &BYTES);
            }
        }

        // Change it later
        let mut rx = blocking_rx(&clocks, &pulled_up());
        rx.set_config(&pulled_up().with_parity(Parity::Odd));
        let mut tx = sender(&clocks, Parity::Odd);
        check_rx(&mut tx, &mut rx, &BYTES);
    }

    /// The errors come in the right order, and the receiver continues after them
    #[test]
    #[timeout(5)]
    fn errors(clocks: Clocks) {
        let mut rx = blocking_rx(&clocks, &checked());
        let mut tx = sender(&clocks, Parity::Even);
        for error in ERRORS {
            for bytes in [[error, Good(1)], [Good(1), error], [error, error]] {
                send(&clocks, &mut tx, &bytes);
                check_received(&mut rx, expect(&bytes));
            }

            // The byte from before the error comes first
            send(&clocks, &mut tx, &[Good(1), error]);
            let mut bytes = [0; 8];
            assert_eq!(rx.read(&mut bytes), Ok(1));
            assert_eq!(bytes[..2], [1, 0]);
            assert!(rx.read(&mut bytes).is_err());
            assert_eq!(rx.read_ready(), Ok(false));
        }
    }

    /// The bytes which don't fit in the hardware get lost, and the error is where they were
    #[test]
    #[timeout(5)]
    fn overrun(clocks: Clocks) {
        let mut rx = blocking_rx(&clocks, &checked());
        let mut tx = sender(&clocks, Parity::Even);
        for count in 1..8 {
            let sent: [Sent; 8] = core::array::from_fn(|i| Good(i as u8));
            send(&clocks, &mut tx, &sent[..count]);
            match count {
                ..3 => check_received(&mut rx, expect(&sent[..count])),
                3.. => {
                    let expected = [sent[0], Bad(Error::Overrun), sent[count - 1]];
                    check_received(&mut rx, expect(&expected));
                }
            }
        }

        for error in ERRORS {
            send(&clocks, &mut tx, &[error, Good(2), Good(3), error]);
            check_received(&mut rx, expect(&[error, Bad(Error::Overrun), error]));
        }

        // Again, after the first byte was read
        send(&clocks, &mut tx, &[1, 2, 3, 4].map(Good));
        assert_eq!(rx.read(&mut [0]), Ok(1));
        wait_bits(&clocks, 2);
        send(&clocks, &mut tx, &[5, 6].map(Good));
        let expected = [Bad(Error::Overrun), Good(4), Bad(Error::Overrun), Good(6)];
        check_received(&mut rx, expect(&expected));
    }

    /// The line is low for much longer than a byte
    #[test]
    #[timeout(5)]
    fn long_break(clocks: Clocks) {
        let set_line = |is_high: bool| LEUART_SENDER_REGS.ctrl().modify(|w| w.set_txinv(!is_high));
        let mut rx = blocking_rx(&clocks, &pulled_up());
        let mut tx = sender(&clocks, Parity::None);
        for bits in [15, 100, 1_000] {
            check_rx(&mut tx, &mut rx, &[0x35]);
            unwrap!(tx.flush());
            set_line(false);
            wait_bits(&clocks, bits);
            set_line(true);
            wait_bits(&clocks, 2);
            check_received(&mut rx, [Err(Error::Break)]);
            check_rx(&mut tx, &mut rx, &[0xCA]);
        }
    }

    /// Each half continues to work after the other one was dropped
    #[test]
    #[timeout(5)]
    fn halves(clocks: Clocks) {
        const BYTES: [u8; 6] = [0x00, 0xFF, 0x01, 0x80, 0x35, 0xCA];

        for drops_tx in [true, false] {
            // The transmitters have to be created after the receivers on the same pins
            let mut other_rx = receiver(&clocks, Parity::None);
            let (mut tx, mut rx) = blocking(&clocks, &pulled_up()).split();
            let mut other_tx = sender(&clocks, Parity::None);
            check_tx(&mut tx, &mut other_rx, &BYTES);
            check_rx(&mut other_tx, &mut rx, &BYTES);
            if drops_tx {
                drop(tx);
                check_rx(&mut other_tx, &mut rx, &BYTES);
                assert!(are_clocks_on());
                drop(rx);
            } else {
                drop(rx);
                check_tx(&mut tx, &mut other_rx, &BYTES);
                assert!(are_clocks_on());
                drop(tx);
            }
            assert!(!are_clocks_on());
        }
    }

    /// The line is already high when a new transmitter starts to control it, and stays high until it's released
    #[test]
    #[timeout(5)]
    fn no_glitches(clocks: Clocks) {
        let p = steal();
        check_no_glitches(PinId::of(&peri!(p, LEUART_TX)), || {
            drop(blocking_tx(&clocks, &Config::default()));
        });
    }

    /// Without another device, the pull-up resistor keeps the line high
    #[test]
    #[timeout(5)]
    fn pull_up(clocks: Clocks) {
        let mut rx = blocking_rx(&clocks, &pulled_up());
        wait_bits(&clocks, 100);
        let p = steal();
        assert!(is_high(&peri!(p, LEUART_RX))());
        assert_eq!(rx.read_ready(), Ok(false));
        assert_eq!(PinId::of(&peri!(p, LEUART_RX)).mode(), 2);
        rx.set_config(&Config::default());
        assert_eq!(PinId::of(&peri!(p, LEUART_RX)).mode(), 1);
    }

    /// `flush` returns once all the bytes are sent, and `write` before that
    #[test]
    #[timeout(5)]
    fn flush_waits(clocks: Clocks) {
        let mut tx = blocking_tx(&clocks, &Config::default());
        let bit = clocks.hf_core_clk() / RATE;
        // Nothing to wait for
        unwrap!(tx.flush());
        for _ in 0..3 {
            assert_eq!(tx.write_ready(), Ok(true));
            let start = DWT::cycle_count();
            unwrap!(tx.write_all(&[1, 2, 3]));
            let written = DWT::cycle_count().wrapping_sub(start);
            assert_eq!(tx.write_ready(), Ok(false));
            unwrap!(tx.flush());
            let flushed = DWT::cycle_count().wrapping_sub(start);
            assert!(written < 23 * bit, "{} of {} cycles", written, 30 * bit);
            assert!(flushed >= 30 * bit, "{} of {} cycles", flushed, 30 * bit);
            unwrap!(tx.flush());
        }
    }

    /// Everything has arrived when `flush` returns, also if the last byte was written at the end of the previous one. The LEUART says
    /// too early that it's done then
    #[test]
    #[timeout(5)]
    fn flush_after_late_write(clocks: Clocks) {
        let mut rx = receiver(&clocks, Parity::None);
        let mut tx = blocking_tx(&clocks, &Config::default());
        let bit = clocks.hf_core_clk() / RATE;
        // The first byte ends after 11 to 13 bits
        for i in 0..200 {
            unwrap!(tx.write(&[1]));
            asm::delay(10 * bit + i * bit / 50);
            unwrap!(tx.write(&[2]));
            unwrap!(tx.flush());
            let mut bytes = [0; 3];
            assert_eq!(rx.read(&mut bytes), Ok(2), "{} of 50 bits", 500 + i);
        }
    }

    /// The pins can be used for something else after dropping the driver, even while it sends
    #[test]
    #[timeout(5)]
    fn drop_releases_pins(clocks: Clocks) {
        for bits in 0..30 {
            let mut uart = blocking(&clocks, &loopback());
            unwrap!(uart.write_all(&[1, 2]));
            wait_bits(&clocks, bits);
            drop(uart);
            assert!(!are_clocks_on());
            let p = steal();
            check_released(peri!(p, LEUART_TX));
            check_released(peri!(p, LEUART_RX));

            // Nothing is left of the earlier bytes and settings
            let mut uart = blocking(&clocks, &loopback());
            check_echo(&mut uart, &PATTERN[..2]);
        }
    }
}
