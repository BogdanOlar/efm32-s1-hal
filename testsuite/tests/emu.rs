//! Tests of the choice between EM1, and EM2 or EM3
//!
//! The debug probe keeps the high frequency clocks running in EM2 and EM3, but the rest is the same without it: the timers stop, and
//! `EM23WAKEUP` tells that the chip woke up from there.
//!
//! All the other tests run with `deep_sleep` too, so that an async transfer never ends if its driver doesn't keep the chip in EM1.

#![no_std]
#![no_main]

use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
use efm32_s1_hal::{dma, interrupt, peripherals, rtcc, timer};

/// Whether the RTCC had an interrupt
static IS_DONE: AtomicBool = AtomicBool::new(false);

struct AlarmHandler;

impl interrupt::typelevel::Handler<interrupt::typelevel::RTCC> for AlarmHandler {
    unsafe fn on_interrupt() {
        IS_DONE.store(true, Relaxed);
    }
}

efm32_s1_hal::bind_interrupts!(struct Irqs {
    RTCC => AlarmHandler, rtcc::InterruptHandler;
    TIMER0 => timer::InterruptHandler<peripherals::Timer0>;
    LDMA => dma::InterruptHandler;
    #[cfg(all(feature = "efemb", feature = "efm32pg1b"))]
    I2C0 => efm32_s1_hal::i2c::InterruptHandler<testsuite::chip::I2c>;
    #[cfg(all(feature = "efemb", feature = "efm32gg11b"))]
    I2C1 => efm32_s1_hal::i2c::InterruptHandler<testsuite::chip::I2c>;
    #[cfg(all(feature = "efemb", feature = "efm32pg1b"))]
    LEUART0 => efm32_s1_hal::leuart::InterruptHandler<testsuite::chip::LeUart>;
    #[cfg(all(feature = "efemb", feature = "efm32gg11b"))]
    LEUART1 => efm32_s1_hal::leuart::InterruptHandler<testsuite::chip::LeUart>;
    #[cfg(feature = "efemb")]
    USART0_TX => efm32_s1_hal::usart::uart::TxInterruptHandler<efm32_s1_hal::peripherals::Usart0>;
    #[cfg(feature = "efemb")]
    USART1_TX => efm32_s1_hal::usart::uart::TxInterruptHandler<efm32_s1_hal::peripherals::Usart1>;
});

#[embedded_test::tests]
mod tests {
    use crate::{Irqs, IS_DONE};
    use core::sync::atomic::Ordering::Relaxed;
    use cortex_m::peripheral::SCB;
    use defmt::{assert, unwrap};
    use efm32_s1_hal::{
        cmu::{ClockConfig, Clocks, Cmu, HfClkLePrescaler, LfBClockSource, LfClockSource},
        dma::Dma,
        emu::{blockers, Blocker, WakeGuard},
        pac::EMU,
        rtcc::{self, ChannelId, ChannelMode, RtTimer},
        timer::{
            self,
            pwm::{Pwm, Ticks},
            Prescaler, Timer,
        },
        usart::spi::{dma::Spi, Parts, SpiBlocking},
        Config, Peripherals,
    };
    use embedded_hal::spi::SpiBus;
    use testsuite::{peri, spi};

    /// Length of a sleep, in ticks of the RTCC: about 5 ms
    const SLEEP: u32 = 160;

    struct State {
        p: Peripherals,
        rtc: RtTimer<'static>,
        /// How often the CPU woke up during the last sleep
        wake_ups: u32,
    }

    fn init(deep_sleep: bool) -> State {
        let p = efm32_s1_hal::init(Config {
            clocks: ClockConfig {
                lfe: Some(LfClockSource::LfRco),
                lfb: Some(LfBClockSource::LfRco),
                ..testsuite::clock_config()
            },
            deep_sleep,
            supply: testsuite::SUPPLY,
        });
        // SAFETY: `p` keeps its other peripherals
        let rtcc = unsafe { p.Rtcc.clone_unchecked() };
        let mut config = rtcc::Config {
            interrupts: rtcc::Interrupts::new(rtcc::Interrupt::Cc0),
            ..Default::default()
        };
        config.channels[0].mode = ChannelMode::Compare;
        // SAFETY: the clocks stay as they are
        let clocks = Cmu::new(unsafe { p.Cmu.clone_unchecked() }).freeze();
        let mut rtc = RtTimer::new(rtcc, Irqs, unwrap!(clocks.lfe_clk()), &config);
        // It would match right after the start otherwise, during the first sleep
        rtc.set_compare(ChannelId::Ch0, u32::MAX);
        rtc.start();
        State {
            p,
            rtc,
            wake_ups: 0,
        }
    }

    impl State {
        fn clocks(&self) -> Clocks {
            Cmu::new(unsafe { self.p.Cmu.clone_unchecked() }).freeze()
        }

        /// Sleep for about 5 ms. Returns whether the chip was in EM2 or EM3 meanwhile
        fn sleep(&mut self) -> bool {
            was_in_deep_sleep();
            IS_DONE.store(false, Relaxed);
            self.wake_ups = 0;
            self.rtc
                .set_compare(ChannelId::Ch0, self.rtc.count() + SLEEP);
            // The interrupt still wakes up the CPU during the critical section, but only runs after it
            while !critical_section::with(|_| {
                let is_done = IS_DONE.load(Relaxed);
                if !is_done {
                    cortex_m::asm::wfi();
                    self.wake_ups += 1;
                }
                is_done
            }) {}
            was_in_deep_sleep()
        }
    }

    /// Whether the chip was in EM2 or EM3 since the last call
    fn was_in_deep_sleep() -> bool {
        let is_set = EMU.if_().read().em23wakeup();
        EMU.ifc().write(|w| w.set_em23wakeup(true));

        // The profiler counts it, and then clears the flag
        #[cfg(feature = "profile")]
        let is_set = {
            let is_counted = efm32_s1_hal::profile::stats().deep_sleeps > 0;
            efm32_s1_hal::profile::reset();
            is_set || is_counted
        };
        is_set
    }

    /// Whether the next sleep would be EM2 or EM3
    fn is_deep_sleep_next() -> bool {
        // SAFETY: reading the register has no side effects
        unsafe { (*SCB::PTR).scr.read() & (1 << 2) != 0 }
    }

    /// Whether exactly one thing keeps the chip in EM1, which is this
    fn is_only_blocker(is_expected: impl Fn(Blocker) -> bool) -> bool {
        let mut all = blockers();
        all.next().is_some_and(is_expected) && all.next().is_none()
    }

    /// Whether this is what keeps the chip in EM1, as it's written to a log
    fn are_blockers_named(expected: &str) -> bool {
        use core::fmt::Write;

        /// The first bytes of what is written to it
        struct Text([u8; 64], usize);

        impl Write for Text {
            fn write_str(&mut self, text: &str) -> core::fmt::Result {
                for byte in text.bytes() {
                    *self.0.get_mut(self.1).ok_or(core::fmt::Error)? = byte;
                    self.1 += 1;
                }
                Ok(())
            }
        }

        let mut text = Text([0; 64], 0);
        write!(text, "{}", blockers()).is_ok() && text.0[..text.1] == *expected.as_bytes()
    }

    /// What the HAL knows about the next sleep fits to the register
    fn check_blockers() {
        assert!(blockers().is_empty() == is_deep_sleep_next());
    }

    /// Without the option, the driver leaves the choice to the user
    #[test]
    #[timeout(5)]
    fn disabled() {
        let mut state = init(false);
        assert!(!state.sleep());
        assert!(blockers().eq([Blocker::DeepSleepOff]));

        // SAFETY: nothing else in the test uses this core peripheral
        let mut core = unsafe { cortex_m::Peripherals::steal() };
        core.SCB.set_sleepdeep();
        let guard = WakeGuard::new();
        assert!(blockers().eq([Blocker::DeepSleepOff, Blocker::WakeGuards(1)]));
        assert!(are_blockers_named("[deep sleep is off, 1 WakeGuard]"));
        assert!(state.sleep());
        drop(guard);
        assert!(state.sleep());
        core.SCB.clear_sleepdeep();
        assert!(!state.sleep());
    }

    /// The LFXO keeps running during a reset. If an earlier program has started it, the chip would never enter EM3.
    #[cfg(feature = "_board")]
    #[test]
    #[timeout(5)]
    fn unused_lfxo() {
        use efm32_s1_hal::pac::CMU;

        CMU.oscencmd().write(|w| w.set_lfxoen(true));
        while !CMU.status().read().lfxordy() {}
        init(true);
        assert!(!CMU.status().read().lfxoens());
    }

    #[test]
    #[timeout(5)]
    fn wake_guards() {
        let mut state = init(true);
        assert!(state.sleep());
        assert!(blockers().is_empty());
        assert!(blockers().next().is_none());
        let first = WakeGuard::new();
        let second = WakeGuard::new();
        assert!(!state.sleep());
        assert!(!blockers().is_empty());
        assert!(blockers().eq([Blocker::WakeGuards(2)]));
        drop(first);
        assert!(!state.sleep());
        assert!(blockers().eq([Blocker::WakeGuards(1)]));
        drop(second);
        assert!(state.sleep());
        check_blockers();
    }

    /// The names for a log
    #[test]
    #[timeout(5)]
    fn blocker_names() {
        let mut state = init(true);
        assert!(are_blockers_named("[]"));
        let first = WakeGuard::new();
        assert!(are_blockers_named("[1 WakeGuard]"));
        let second = WakeGuard::new();
        assert!(are_blockers_named("[2 WakeGuards]"));
        drop((first, second));

        // SAFETY: `state` doesn't use the timer and the DMA
        let p = unsafe { Peripherals::steal() };
        let mut timer = Timer::new(p.Timer0, Irqs, &timer_config());
        timer.start();
        let mut dma = Dma::new(p.Ldma, Irqs);
        static SRC: [u8; 4] = [1; 4];
        let mut dst = [0; 4];
        let transfer = unwrap!(dma.ch2.memory_transfer(&SRC, &mut dst).ok());
        assert!(are_blockers_named("[DMA channel 2, TIMER0]"));
        defmt::info!("Keeps the chip in EM1: {}", blockers());
        drop(transfer);
        timer.stop();
        assert!(state.sleep());
    }

    /// Starts from 0 each 1024 cycles of its clock, about 50 times during a sleep
    fn timer_config() -> timer::Config {
        timer::Config {
            prescaler: Prescaler::Div1024,
            ..Default::default()
        }
    }

    /// A timer doesn't stop while the CPU sleeps
    #[test]
    #[timeout(5)]
    fn timer() {
        let mut state = init(true);
        let ticks = state.clocks().hf_per_clk() / 1024 * SLEEP / 32_768;
        // SAFETY: `state` doesn't use the timer
        let mut p = unsafe { Peripherals::steal() };

        let mut timer = Timer::new(peri!(p, TIMER_3CH).reborrow(), Irqs, &timer_config());
        assert!(state.sleep());
        for _ in 0..2 {
            timer.start();
            timer.set_count(0);
            assert!(is_only_blocker(|blocker| matches!(
                blocker,
                Blocker::Timer(_)
            )));
            assert!(!state.sleep());
            let count = u32::from(timer.count());
            // Both can be internal oscillators
            assert!(
                count.abs_diff(ticks) <= ticks / 8,
                "{} instead of {}",
                count,
                ticks
            );
            timer.stop();
            assert!(state.sleep());
        }

        timer.start();
        drop(timer);
        assert!(state.sleep());
    }

    /// A one-shot timer stops by itself
    #[test]
    #[timeout(5)]
    fn one_shot_timer() {
        let mut state = init(true);
        // SAFETY: `state` doesn't use the timer
        let p = unsafe { Peripherals::steal() };
        let config = timer::Config {
            one_shot: true,
            // Shorter than a sleep
            top: 20,
            interrupts: timer::Interrupts::new(timer::Interrupt::Overflow),
            ..timer_config()
        };
        let mut timer = Timer::new(peri!(p, TIMER_3CH), Irqs, &config);
        for _ in 0..3 {
            timer.start();
            assert!(!is_deep_sleep_next());
            // The interrupt of the timer also ends the first part of this sleep, which is EM1. The rest isn't.
            assert!(state.sleep());
            assert!(is_deep_sleep_next());
        }
    }

    /// Another timer can start this one at any time
    #[test]
    #[timeout(5)]
    fn synchronized_timer() {
        let mut state = init(true);
        // SAFETY: `state` doesn't use the timer
        let p = unsafe { Peripherals::steal() };
        let config = timer::Config {
            synchronized: true,
            ..timer_config()
        };
        let mut timer = Timer::new(peri!(p, TIMER_3CH), Irqs, &config);
        assert!(!state.sleep());
        timer.start();
        timer.stop();
        assert!(!state.sleep());
        drop(timer);
        assert!(state.sleep());
    }

    /// The timer of a PWM runs as long as there is an output
    #[test]
    #[timeout(5)]
    fn pwm() {
        let mut state = init(true);
        let clocks = state.clocks();
        // SAFETY: `state` doesn't use the timer and its pins
        let p = unsafe { Peripherals::steal() };
        let pwm = Pwm::new(peri!(p, TIMER_3CH), &clocks, Prescaler::Div1, Ticks::MAX);
        assert!(state.sleep());
        let first = pwm.channels.ch0.into_output(peri!(p, TIMER_3CH_CC0));
        let second = pwm.channels.ch1.into_output(peri!(p, TIMER_3CH_CC1));
        assert!(!state.sleep());
        drop(first);
        assert!(!state.sleep());
        drop(second);
        assert!(state.sleep());
    }

    /// The CPU would wake up with another clock from EM2
    ///
    /// There is no such CPU clock with an embassy time driver
    #[cfg(not(feature = "efemb"))]
    #[test]
    #[timeout(5)]
    fn slow_cpu_clock() {
        use efm32_s1_hal::cmu::{HfClockPrescaler, HfClockSource};

        let mut state = init(true);
        // The CPU is so slow meanwhile that it can't sleep for a few ms
        let cmu = Cmu::new(unsafe { state.p.Cmu.clone_unchecked() })
            .with_hf_clk(HfClockSource::LfRco, HfClockPrescaler::Div1);
        let is_deep = is_deep_sleep_next();
        cmu.with_hf_clk(HfClockSource::HfRco, HfClockPrescaler::Div1);
        assert!(!is_deep);
        assert!(state.sleep());
    }

    #[test]
    #[timeout(5)]
    fn dma() {
        static SRC: [u8; 64] = [1; 64];
        let mut state = init(true);
        // SAFETY: `state` doesn't use the DMA
        let mut dma = Dma::new(unsafe { state.p.Ldma.clone_unchecked() }, Irqs);
        assert!(state.sleep());

        let mut dst = [0; 64];
        let mut transfer = unwrap!(dma.ch0.memory_transfer(&SRC, &mut dst).ok());
        assert!(!is_deep_sleep_next());
        assert!(blockers().eq([Blocker::Dma(0)]));
        while transfer.try_resolve().is_none() {}
        check_blockers();
        assert!(state.sleep());
        drop(transfer);

        let transfer = unwrap!(peri!(dma, DMA_LAST).memory_transfer(&SRC, &mut dst).ok());
        assert!(!is_deep_sleep_next());
        drop(transfer);
        assert!(state.sleep());
    }

    /// The last bytes are still being sent after `write`
    #[test]
    #[timeout(5)]
    fn spi_blocking() {
        let mut state = init(true);
        // SAFETY: `state` doesn't use the SPI and its pins
        let p = unsafe { Peripherals::steal() };
        let parts = Parts::new(
            peri!(p, SPI0),
            peri!(p, SPI0_CLK),
            peri!(p, SPI0_TX),
            peri!(p, SPI0_RX),
        );
        let mut spi = SpiBlocking::new(parts, &spi::config());
        assert!(state.sleep());
        unwrap!(spi.write(&[1, 2, 3]));
        assert!(!state.sleep());
        unwrap!(spi.flush());
        assert!(state.sleep());
        unwrap!(spi.write(&[1, 2, 3]));
        unwrap!(spi.transfer_in_place(&mut [4, 5]));
        assert!(state.sleep());
        unwrap!(spi.write(&[1]));
        drop(spi);
        assert!(state.sleep());
    }

    /// A transfer doesn't stop while the CPU sleeps
    #[test]
    #[timeout(5)]
    fn spi_dma() {
        let mut state = init(true);
        // SAFETY: `state` doesn't use the SPI and its pins, and the DMA
        let p = unsafe { Peripherals::steal() };
        let dma = Dma::new(p.Ldma, Irqs);
        let parts = Parts::new(
            peri!(p, SPI0),
            peri!(p, SPI0_CLK),
            peri!(p, SPI0_TX),
            peri!(p, SPI0_RX),
        );
        // A byte takes 640 cycles, so all of them take 1 ms or longer
        let config = spi::config().with_divider(spi::divider(39));
        let mut spi = Spi::new(parts, &config, dma.ch1, dma.ch0);
        assert!(state.sleep());

        let mut words: [u8; 80] = core::array::from_fn(|i| i as u8);
        let mut transfer = unwrap!(spi.transfer_in_place_nb(&mut words));
        assert!(!is_deep_sleep_next());
        // The USART and each of its two channels
        defmt::info!("Keeps the chip in EM1: {}", blockers());
        let mut all = blockers();
        assert!(all.next() == Some(Blocker::Dma(0)) && all.next() == Some(Blocker::Dma(1)));
        assert!(matches!(all.next(), Some(Blocker::Usart(_))) && all.next().is_none());
        assert!(!state.sleep());
        unwrap!(unwrap!(transfer.try_resolve(), "the transfer isn't done"));
        assert!(state.sleep());
        drop(transfer);
        assert!(words.iter().enumerate().all(|(i, word)| *word == i as u8));

        let transfer = unwrap!(spi.transfer_in_place_nb(&mut words));
        assert!(!is_deep_sleep_next());
        drop(transfer);
        assert!(state.sleep());
    }

    /// A receiver keeps the chip in EM1, since a byte can arrive at any time. A transmitter only does while it sends.
    #[test]
    #[timeout(5)]
    fn uart_blocking() {
        use embedded_io::Write;
        use testsuite::uart;

        let mut state = init(true);
        let clocks = state.clocks();
        let rx = uart::receiver(&clocks, &uart::pulled_up());
        assert!(!state.sleep());
        assert!(is_only_blocker(|blocker| matches!(
            blocker,
            Blocker::UartRx(_)
        )));
        drop(rx);
        assert!(state.sleep());
        check_blockers();

        let mut tx = uart::transmitter(&clocks, &uart::Config::default());
        assert!(state.sleep());
        unwrap!(tx.write_all(&[1, 2, 3]));
        assert!(is_only_blocker(|blocker| matches!(
            blocker,
            Blocker::Usart(_)
        )));
        assert!(!state.sleep());
        unwrap!(tx.flush());
        assert!(state.sleep());
        unwrap!(tx.write(&[1]));
        drop(tx);
        assert!(state.sleep());
    }

    /// The interrupt handler notices when everything is sent, without a `flush`
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    fn uart() {
        use efm32_s1_hal::usart::uart::UartTx;
        use embedded_io::Write;
        use testsuite::uart;

        let mut state = init(true);
        let clocks = state.clocks();
        // SAFETY: `state` doesn't use the UART and its pin
        let p = unsafe { Peripherals::steal() };
        let mut tx = UartTx::new(
            peri!(p, UART0),
            Irqs,
            peri!(p, UART0_TX),
            uart::baud(&clocks),
            &uart::Config::default(),
        );
        assert!(state.sleep());
        for _ in 0..3 {
            unwrap!(tx.write_all(&[1, 2, 3]));
            assert!(!is_deep_sleep_next());
            // 3 bytes take 0.3 ms
            uart::wait_bits(&clocks, 40);
            assert!(is_deep_sleep_next());
            assert!(state.sleep());
        }
        unwrap!(tx.write(&[1]));
        drop(tx);
        assert!(state.sleep());
    }

    /// The LEUART also sends and receives in EM2, unless its clock stops there
    #[test]
    #[timeout(5)]
    fn leuart_blocking() {
        use efm32_s1_hal::leuart::{Baud, LeUartBlocking};
        use embedded_io::Write;
        use testsuite::{leuart, uart::check_received};

        let mut state = init(true);
        let mut uart = leuart::blocking(&state.clocks(), &leuart::loopback());
        for byte in 0..5 {
            assert!(state.sleep());
            unwrap!(uart.write_all(&[byte, 0x55]));
            // The two bytes take about 2 ms
            assert!(state.sleep());
            unwrap!(uart.flush());
            check_received(&mut uart, [Ok(byte), Ok(0x55)]);
        }
        drop(uart);
        assert!(state.sleep());

        for source in [
            LfBClockSource::HfClkLe(HfClkLePrescaler::Div4),
            LfBClockSource::UlfRco,
        ] {
            let clocks = Cmu::new(unsafe { state.p.Cmu.clone_unchecked() })
                .with_lfb_clk(source)
                .freeze();
            let lfb = unwrap!(clocks.lfb_clk());
            let baud = unwrap!(Baud::new(lfb, lfb.frequency() / 3));
            // SAFETY: `state` doesn't use the LEUART and its pins
            let p = unsafe { Peripherals::steal() };
            let uart = LeUartBlocking::new(
                peri!(p, LEUART),
                peri!(p, LEUART_TX),
                peri!(p, LEUART_RX),
                baud,
                &leuart::loopback(),
            );
            assert!(!state.sleep());
            // Only once, for both directions
            assert!(is_only_blocker(|blocker| matches!(
                blocker,
                Blocker::LeUart(_)
            )));
            let (tx, rx) = uart.split();
            drop(tx);
            assert!(!state.sleep());
            assert!(is_only_blocker(|blocker| matches!(
                blocker,
                Blocker::LeUart(_)
            )));
            drop(rx);
            assert!(state.sleep());
            check_blockers();
        }
    }

    /// The CPU sleeps in EM2 while the DMA sends and receives. Without the DMA, it wakes up for each byte
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn leuart() {
        use efm32_s1_hal::leuart::LeUart;
        use embassy_futures::poll_once;
        use embedded_io_async::{Read, Write};
        use testsuite::{leuart, uart::PATTERN};

        const COUNT: usize = 20;

        let mut state = init(true);
        let clocks = state.clocks();
        // SAFETY: `state` doesn't use the LEUART, its pins, and the DMA
        let p = unsafe { Peripherals::steal() };
        let mut buffer = [0; 32];
        let mut uart = LeUart::new(
            peri!(p, LEUART),
            Irqs,
            peri!(p, LEUART_TX),
            peri!(p, LEUART_RX),
            &mut buffer,
            leuart::baud(&clocks),
            &leuart::loopback(),
        );
        assert!(state.sleep());
        for byte in 0..3 {
            unwrap!(uart.write_all(&[byte]).await);
            assert!(state.sleep());
            assert!(state.wake_ups >= 3);
            let mut received = [0; 2];
            defmt::assert_eq!(uart.read(&mut received).await, Ok(1));
            assert!(received[0] == byte);
        }

        let dma = Dma::new(p.Ldma, Irqs);
        let mut uart = uart.with_dma(dma.ch1, dma.ch0);
        for _ in 0..3 {
            let (tx, rx) = uart.split_ref();
            {
                let mut write = core::pin::pin!(tx.write(&PATTERN[..COUNT]));
                assert!(poll_once(write.as_mut()).is_pending());
                let mut wake_ups = 0;
                for _ in 0..5 {
                    assert!(state.sleep());
                    wake_ups += state.wake_ups;
                }
                // The first and the last byte, and the alarms
                assert!(wake_ups < 15, "{}", wake_ups);
                defmt::assert_eq!(write.await, Ok(COUNT));
            }
            let mut received = [0; COUNT];
            unwrap!(rx.read_exact(&mut received).await);
            defmt::assert_eq!(received, PATTERN[..COUNT]);
        }

        // Drop it in the middle of a transfer
        {
            let mut write = core::pin::pin!(uart.write(&PATTERN[..COUNT]));
            assert!(poll_once(write.as_mut()).is_pending());
            assert!(state.sleep());
        }
        drop(uart);
        assert!(state.sleep());
    }

    /// The I2C keeps the chip in EM1 until the future is done or dropped
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn i2c() {
        use efm32_s1_hal::i2c::{Error, I2c, NoAcknowledgeSource};
        use embassy_futures::poll_once;
        use embedded_hal_async::i2c::I2c as _;

        let mut state = init(true);
        let clocks = state.clocks();
        // SAFETY: `state` doesn't use the I2C and its pins
        let p = unsafe { Peripherals::steal() };
        let mut i2c = I2c::new(
            peri!(p, I2C),
            Irqs,
            &clocks,
            peri!(p, I2C_SCL),
            peri!(p, I2C_SDA),
            &testsuite::i2c::short_timeout(),
        );
        assert!(state.sleep());
        for _ in 0..3 {
            {
                let mut write = core::pin::pin!(i2c.write(0x10, &[1, 2, 3]));
                assert!(poll_once(write.as_mut()).is_pending());
                assert!(!is_deep_sleep_next());
                assert!(is_only_blocker(|blocker| matches!(
                    blocker,
                    Blocker::I2c(_)
                )));
            }
            check_blockers();
            assert!(state.sleep());

            // Nothing answers. The executor sleeps meanwhile.
            defmt::assert_eq!(
                i2c.write(0x10, &[1, 2, 3]).await,
                Err(Error::NoAcknowledge(NoAcknowledgeSource::Address))
            );
            assert!(state.sleep());
        }
    }

    /// The executor sleeps in EM2 between two ticks
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn executor() {
        init(true);
        for is_deep in [true, false, true] {
            let _guard = (!is_deep).then(WakeGuard::new);
            embassy_time::Timer::after_millis(1).await;
            was_in_deep_sleep();
            embassy_time::Timer::after_millis(5).await;
            defmt::assert_eq!(was_in_deep_sleep(), is_deep);
        }
    }
}
