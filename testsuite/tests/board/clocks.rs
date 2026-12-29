//! Clock frequency tests
//!
//! The frequencies reported by `Clocks` are compared to measured ones. The references are the crystals of the board.

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    TIMER1 => efm32_s1_hal::timer::InterruptHandler<efm32_s1_hal::peripherals::Timer1>;
    RTCC => efm32_s1_hal::rtcc::InterruptHandler;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use cortex_m::peripheral::DWT;
    use defmt::{assert, assert_eq, info, unwrap};
    use efm32_s1_hal::{
        cmu::{
            ClockConfig, Clocks, Cmu, HfClkLePrescaler, HfClockPrescaler, HfClockSource,
            HfPerClockPrescaler, LfBClockSource, LfClockSource,
        },
        pac,
        rtcc::{self, RtTimer},
        timer::{Config, Prescaler, Timer},
        Peripherals,
    };
    use testsuite::{
        board::{HFXO, HFXO_WAIT_STATES, LFXO},
        chip::HFRCO_WAIT_STATES,
    };

    /// Tolerance of the frequencies derived from a crystal, in parts per million (includes the measurement error)
    const XO_PPM: u32 = 2_000;
    /// Tolerance of the frequencies derived from the HFRCO (datasheet: 2.5 %)
    const HFRCO_PPM: u32 = 30_000;
    /// Tolerance of the frequencies derived from the LFRCO and ULFRCO (datasheet: up to 7 %)
    const LF_RCO_PPM: u32 = 80_000;

    #[init]
    fn init() -> Peripherals {
        testsuite::enable_cycle_counter();
        testsuite::init()
    }

    fn assert_near(name: &str, measured: u32, expected: u32, ppm: u32) {
        info!("{}: measured {} expected {}", name, measured, expected);
        let error = measured.abs_diff(expected) as u64 * 1_000_000 / expected as u64;
        assert!(error <= ppm as u64, "{} is off by {} ppm", name, error);
    }

    /// Core cycles elapsed during `ticks` ticks of the RTCC
    fn cycles_during(rtc: &RtTimer, ticks: u32) -> u32 {
        let sync = rtc.count();
        while rtc.count() == sync {}
        let start_cycles = DWT::cycle_count();
        let start = rtc.count();
        while rtc.count().wrapping_sub(start) < ticks {}
        DWT::cycle_count().wrapping_sub(start_cycles)
    }

    /// Check the core clock against the LFXO, and the peripheral clock (which clocks TIMER1) against the core clock
    fn check_hf(name: &str, p: &mut Peripherals, clocks: &Clocks, ppm: u32) {
        const TICKS: u32 = LFXO / 64;
        let config = rtcc::Config::default();
        let lfe = unwrap!(clocks.lfe_clk());
        let mut rtc = RtTimer::new(p.Rtcc.reborrow(), Irqs, lfe, &config);
        rtc.start();
        let core = (cycles_during(&rtc, TICKS) as u64 * LFXO as u64 / TICKS as u64) as u32;
        assert_near(name, core, clocks.hf_core_clk(), ppm);

        // The prescaler is large enough for the counter not to wrap
        let mut timer = Timer::new(
            p.Timer1.reborrow(),
            Irqs,
            &Config {
                prescaler: Prescaler::Div16,
                ..Default::default()
            },
        );
        timer.start();
        let start_cycles = DWT::cycle_count();
        let start = timer.count();
        while DWT::cycle_count().wrapping_sub(start_cycles) < 400_000 {}
        let ticks = timer.count().wrapping_sub(start) as u64;
        let cycles = DWT::cycle_count().wrapping_sub(start_cycles) as u64;
        let per = (ticks * 16 * core as u64 / cycles) as u32;
        assert_near("  peripheral", per, clocks.hf_per_clk(), ppm + 5_000);
    }

    #[test]
    #[timeout(10)]
    fn hf_clocks(mut p: Peripherals) {
        // `init()` is configured to select the HFXO, which a new `Cmu` must pick up
        let clocks = Cmu::new(unsafe { p.Cmu.clone_unchecked() })
            .with_lfe_clk(LfClockSource::LfXO(LFXO))
            .freeze();
        assert_eq!(clocks.hf_core_clk(), HFXO);
        check_hf("after init", &mut p, &clocks, XO_PPM);

        for (name, src, presc, wait_states, ppm) in [
            (
                "HFXO / 2",
                HfClockSource::HfXO(HFXO),
                HfClockPrescaler::Div2,
                HFXO_WAIT_STATES,
                XO_PPM,
            ),
            (
                "HFRCO",
                HfClockSource::HfRco,
                HfClockPrescaler::Div1,
                HFRCO_WAIT_STATES,
                HFRCO_PPM,
            ),
            (
                "HFRCO / 5",
                HfClockSource::HfRco,
                HfClockPrescaler::Div5,
                HFRCO_WAIT_STATES,
                HFRCO_PPM,
            ),
            (
                "HFXO",
                HfClockSource::HfXO(HFXO),
                HfClockPrescaler::Div1,
                HFXO_WAIT_STATES,
                XO_PPM,
            ),
        ] {
            let clocks = Cmu::new(unsafe { p.Cmu.clone_unchecked() })
                .with_hf_clk(src, presc)
                .freeze();
            check_hf(name, &mut p, &clocks, ppm);
            assert!(pac::MSC.readctrl().read().mode() == wait_states);
            // The hardware restarts the crystal after EM2 and EM3. The probe keeps it running, so this can't be measured here.
            assert_eq!(
                pac::CMU.hfxoctrl().read().autostartselem0em1(),
                matches!(src, HfClockSource::HfXO(_))
            );
            // The snapshot of a new driver is the same
            let again = Cmu::new(unsafe { p.Cmu.clone_unchecked() }).freeze();
            assert_eq!(again.hf_core_clk(), clocks.hf_core_clk());
            assert_eq!(again.lfe_clk().map(|clock| clock.frequency()), Some(LFXO));
        }

        let clocks = Cmu::new(unsafe { p.Cmu.clone_unchecked() })
            .with_hf_per_clk(unwrap!(HfPerClockPrescaler::try_from_divider(4).ok()))
            .freeze();
        assert_eq!(clocks.hf_per_clk(), HFXO / 4);
        check_hf("HFPERCLK / 4", &mut p, &clocks, XO_PPM);
    }

    /// The dividers apply to the frequency of the crystal
    #[test]
    #[timeout(5)]
    fn hfxo_config(p: Peripherals) {
        let clocks = Cmu::new(p.Cmu)
            .with_config(&ClockConfig {
                hf_prescaler: HfClockPrescaler::Div2,
                hf_per_prescaler: unwrap!(HfPerClockPrescaler::try_from_divider(5).ok()),
                lfb: Some(LfBClockSource::HfClkLe(HfClkLePrescaler::Div4)),
                lfe: Some(LfClockSource::LfXO(LFXO)),
                ..ClockConfig::hfxo(HFXO)
            })
            .freeze();
        assert_eq!(clocks.hf_core_clk(), HFXO / 2);
        assert_eq!(clocks.hf_per_clk(), HFXO / 10);
        assert_eq!(
            clocks.lfb_clk().map(|clock| clock.frequency()),
            Some(HFXO / 8)
        );
        assert_eq!(clocks.lfe_clk().map(|clock| clock.frequency()), Some(LFXO));
    }

    /// A low frequency oscillator is only turned off when no clock comes from it any more
    ///
    /// There is no such CPU clock with an embassy time driver
    #[cfg(not(feature = "efemb"))]
    #[test]
    #[timeout(5)]
    fn unused_oscillators(p: Peripherals) {
        let is_on = || {
            let status = pac::CMU.status().read();
            [status.lfxoens(), status.lfrcoens()]
        };
        let select = |hf, lfe| {
            Cmu::new(unsafe { p.Cmu.clone_unchecked() })
                .with_lfe_clk(lfe)
                .with_hf_clk(hf, HfClockPrescaler::Div1);
        };

        select(HfClockSource::LfXO(LFXO), LfClockSource::LfXO(LFXO));
        select(HfClockSource::HfRco, LfClockSource::LfXO(LFXO));
        assert!(is_on()[0]);
        select(HfClockSource::LfXO(LFXO), LfClockSource::UlfRco);
        select(HfClockSource::HfRco, LfClockSource::UlfRco);
        assert!(!is_on()[0]);

        select(HfClockSource::LfRco, LfClockSource::LfRco);
        select(HfClockSource::HfRco, LfClockSource::LfRco);
        assert!(is_on()[1]);
        select(HfClockSource::LfRco, LfClockSource::UlfRco);
        select(HfClockSource::HfRco, LfClockSource::UlfRco);
        assert_eq!(is_on(), [false, false]);
    }

    #[test]
    #[timeout(10)]
    fn lf_clocks(mut p: Peripherals) {
        for (name, src, ticks, ppm) in [
            ("LFXO", LfClockSource::LfXO(LFXO), 1_000, XO_PPM),
            ("LFRCO", LfClockSource::LfRco, 1_000, LF_RCO_PPM),
            ("ULFRCO", LfClockSource::UlfRco, 50, LF_RCO_PPM),
        ] {
            let clocks = Cmu::new(unsafe { p.Cmu.clone_unchecked() })
                .with_lfe_clk(src)
                .freeze();
            let config = rtcc::Config::default();
            let lfe = unwrap!(clocks.lfe_clk());
            let mut rtc = RtTimer::new(p.Rtcc.reborrow(), Irqs, lfe, &config);
            rtc.start();
            let cycles = cycles_during(&rtc, ticks);
            let freq = (ticks as u64 * HFXO as u64 / cycles as u64) as u32;
            assert_near(name, freq, lfe.frequency(), ppm);
        }
    }
}
