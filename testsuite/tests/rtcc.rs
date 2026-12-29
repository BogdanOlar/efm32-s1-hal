//! RTCC tests

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    RTCC => efm32_s1_hal::rtcc::InterruptHandler;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use cortex_m::peripheral::DWT;
    use defmt::{assert, assert_eq, unwrap};
    use efm32_s1_hal::{
        cmu::{Cmu, LfClockSource},
        pac::{msc::vals::Lockkey, CMU, RTCC},
        rtcc::{Config, Interrupt, Interrupts, Prescaler, RtTimer},
        Peripherals,
    };

    #[init]
    fn init() -> Peripherals {
        testsuite::enable_cycle_counter();
        testsuite::init()
    }

    /// Enabling or disabling an interrupt leaves the other ones alone
    #[test]
    #[timeout(5)]
    fn interrupts(p: Peripherals) {
        let clocks = Cmu::new(p.Cmu).with_lfe_clk(LfClockSource::LfRco).freeze();
        let lfe = unwrap!(clocks.lfe_clk());
        let mut timer = RtTimer::new(p.Rtcc, Irqs, lfe, &Config::default());

        timer.enable_interrupt(Interrupt::Overflow);
        timer.enable_interrupt(Interrupt::Cc2);
        let both = Interrupts::new(Interrupt::Overflow).with_flag(Interrupt::Cc2);
        assert_eq!(timer.enabled_interrupts(), both);
        timer.disable_interrupt(Interrupt::Overflow);
        assert_eq!(timer.enabled_interrupts(), Interrupts::new(Interrupt::Cc2));
        timer.disable_interrupt(Interrupt::Cc2);
        assert_eq!(timer.enabled_interrupts(), Interrupts::default());
    }

    /// The driver of the RTCC can't be created without its clock, and it's turned off when its driver is dropped
    #[test]
    #[timeout(5)]
    fn clock(mut p: Peripherals) {
        // SAFETY: this `Cmu` isn't used any more when the next one is created
        let clocks = Cmu::new(unsafe { p.Cmu.clone_unchecked() }).freeze();
        assert!(clocks.lfe_clk().is_none());

        let clocks = Cmu::new(p.Cmu).with_lfe_clk(LfClockSource::LfRco).freeze();
        let lfe = unwrap!(clocks.lfe_clk());
        assert_eq!(lfe.frequency(), 32_768);
        for _ in 0..2 {
            let mut timer = RtTimer::new(p.Rtcc.reborrow(), Irqs, lfe, &Config::default());
            timer.start();
            assert!(timer.is_running());
            assert!(CMU.lfeclken0().read().rtcc());
            drop(timer);
            assert!(!CMU.lfeclken0().read().rtcc());
        }
    }

    /// A lock which an earlier program has left is removed
    #[test]
    #[timeout(5)]
    fn locked(p: Peripherals) {
        let clocks = Cmu::new(p.Cmu).with_lfe_clk(LfClockSource::LfRco).freeze();
        // Any other value than the key locks. It's written without the clock of the RTCC (errata RTCC_E203), which the chips
        // without this errata ignore
        RTCC.lock().write(|w| w.set_lockkey(Lockkey::Locked));
        if RTCC.lock().read().lockkey() != Lockkey::Locked {
            CMU.lfeclken0().write(|w| w.set_rtcc(true));
            while CMU.syncbusy().read().lfeclken0() {}
            RTCC.lock().write(|w| w.set_lockkey(Lockkey::Locked));
        }
        assert!(RTCC.lock().read().lockkey() == Lockkey::Locked);

        let config = Config {
            count: 1234,
            ..Default::default()
        };
        let timer = RtTimer::new(p.Rtcc, Irqs, unwrap!(clocks.lfe_clk()), &config);
        assert!(RTCC.lock().read().lockkey() == Lockkey::Unlocked);
        assert_eq!(timer.count(), 1234);
    }

    /// A wait which was cancelled doesn't end the next one, and the other interrupts aren't lost meanwhile
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(10)]
    async fn wait_for_count(p: Peripherals) {
        use efm32_s1_hal::rtcc::{ChannelConfig, ChannelId, ChannelMode};
        use embassy_futures::poll_once;
        use embassy_time::{with_timeout, Duration, Instant, Timer};

        /// Ticks of the RTCC
        const MS: u32 = 33;

        let clocks = Cmu::new(p.Cmu).with_lfe_clk(LfClockSource::LfRco).freeze();
        let lfe = unwrap!(clocks.lfe_clk());
        let mut timer = RtTimer::new(p.Rtcc, Irqs, lfe, &Config::default());
        timer.start();

        // 100 ms, cancelled after 10
        let target = timer.count() + 100 * MS;
        let wait = timer.wait_for_count(ChannelId::Ch0, target);
        assert!(with_timeout(Duration::from_millis(10), wait).await.is_err());
        assert_eq!(timer.enabled_interrupts(), Interrupts::default());
        Timer::after_millis(200).await;

        // Another channel matches during the wait
        let other = ChannelConfig {
            mode: ChannelMode::Compare,
            value: timer.count() + 50 * MS,
            ..Default::default()
        };
        timer.set_channel_config(ChannelId::Ch1, &other);
        timer.enable_interrupt(Interrupt::Cc1);
        let start = Instant::now();
        let target = timer.count() + 200 * MS;
        timer.wait_for_count(ChannelId::Ch0, target).await;
        let ms = start.elapsed().as_millis();
        assert!((180..250).contains(&ms), "{} ms", ms);
        assert_eq!(timer.interrupt().await, Interrupts::new(Interrupt::Cc1));
        assert!(poll_once(timer.interrupt()).is_pending());
    }

    /// The prescaler divides the clock of the counter, compared to the core clock
    #[test]
    #[timeout(5)]
    fn prescaler(mut p: Peripherals) {
        const MS: u32 = 100;

        let clocks = Cmu::new(p.Cmu).with_lfe_clk(LfClockSource::LfRco).freeze();
        for prescaler in [Prescaler::Div1, Prescaler::Div8, Prescaler::Div256] {
            let config = Config {
                prescaler,
                ..Default::default()
            };
            let lfe = unwrap!(clocks.lfe_clk());
            let mut timer = RtTimer::new(p.Rtcc.reborrow(), Irqs, lfe, &config);
            timer.start();
            let start = DWT::cycle_count();
            while DWT::cycle_count().wrapping_sub(start) < clocks.hf_core_clk() / 1_000 * MS {}

            let expected = 32_768 * MS / 1_000 / u32::from(prescaler.divider());
            let count = timer.count();
            // Both can be internal oscillators
            assert!(
                count.abs_diff(expected) <= expected / 20 + 1,
                "{}: {} ticks instead of {}",
                prescaler,
                count,
                expected
            );
        }
    }
}
