//! Clock frequency and timer delay tests
//!
//! The frequencies reported by `Clocks` are compared to measured ones. The references are the board's 32.768 kHz (LFXO)
//! and 40 MHz (HFXO) crystals, and nothing has to be connected to the board.

#![no_std]
#![no_main]

#[cfg(test)]
efm32_hal::bind_interrupts!(struct Irqs {
    TIMER0 => efm32_hal::timer::InterruptHandler<efm32_hal::peripherals::Timer0>;
    TIMER1 => efm32_hal::timer::InterruptHandler<efm32_hal::peripherals::Timer1>;
    RTCC => efm32_hal::rtcc::InterruptHandler;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use cortex_m::peripheral::DWT;
    use defmt::{assert, assert_eq, info, unwrap};
    use defmt_rtt as _;
    use efm32_hal::{
        cmu::{
            ClockConfig, Clocks, Cmu, DbgClockSource, HfClockPrescaler, HfClockSource,
            HfPerClockPrescaler, LfBClockSource, LfClockSource,
        },
        pac::timer::vals::CtrlMode,
        rtcc::{self, RtTimer},
        timer::{Config, Presc, Timer},
        Peripherals,
    };
    use embedded_hal::delay::DelayNs;

    /// Frequency selected by `init()` in the test setup
    const HFXO: u32 = 40_000_000;
    const LFXO: u32 = 32_768;
    /// Tolerance of the frequencies derived from a crystal, in parts per million (includes the measurement error)
    const XO_PPM: u32 = 2_000;
    /// Tolerance of the frequencies derived from the HFRCO (datasheet: 2.5 %)
    const HFRCO_PPM: u32 = 30_000;
    /// Tolerance of the frequencies derived from the LFRCO and ULFRCO (datasheet: up to 7 %)
    const LF_RCO_PPM: u32 = 80_000;

    #[init]
    fn init() -> Peripherals {
        let mut core = unsafe { cortex_m::Peripherals::steal() };
        core.DCB.enable_trace();
        core.DWT.enable_cycle_counter();
        efm32_hal::init(efm32_hal::Config {
            clocks: efm32_hal::cmu::ClockConfig::hfxo(40_000_000),
        })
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
        let mut rtc = RtTimer::new(p.Rtcc.reborrow(), Irqs, &rtcc::Config::default());
        rtc.start();
        let core = (cycles_during(&rtc, TICKS) as u64 * LFXO as u64 / TICKS as u64) as u32;
        assert_near(name, core, clocks.hf_core_clk(), ppm);

        // The prescaler is large enough for the counter not to wrap
        let mut timer = Timer::new(
            p.Timer1.reborrow(),
            Irqs,
            &Config {
                presc: Presc::Div16,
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

        for (name, src, presc, ppm) in [
            (
                "HFXO / 2",
                HfClockSource::HfXO(HFXO),
                HfClockPrescaler::Div2,
                XO_PPM,
            ),
            (
                "HFRCO",
                HfClockSource::HfRco,
                HfClockPrescaler::Div1,
                HFRCO_PPM,
            ),
            (
                "HFRCO / 5",
                HfClockSource::HfRco,
                HfClockPrescaler::Div5,
                HFRCO_PPM,
            ),
            (
                "HFXO",
                HfClockSource::HfXO(HFXO),
                HfClockPrescaler::Div1,
                XO_PPM,
            ),
        ] {
            let clocks = Cmu::new(unsafe { p.Cmu.clone_unchecked() })
                .with_hf_clk(src, presc)
                .freeze();
            check_hf(name, &mut p, &clocks, ppm);
            // The snapshot of a new driver is the same
            let again = Cmu::new(unsafe { p.Cmu.clone_unchecked() }).freeze();
            assert_eq!(again.hf_core_clk(), clocks.hf_core_clk());
            assert_eq!(again.lfe_clk(), Some(LFXO));
        }

        let clocks = Cmu::new(unsafe { p.Cmu.clone_unchecked() })
            .with_hf_per_clk(unwrap!(HfPerClockPrescaler::try_from_divider(4).ok()))
            .freeze();
        assert_eq!(clocks.hf_per_clk(), HFXO / 4);
        check_hf("HFPERCLK / 4", &mut p, &clocks, XO_PPM);
    }

    /// The default configuration is the state after reset, and replaces the clocks selected by `init()`
    #[test]
    #[timeout(5)]
    fn config(p: Peripherals) {
        let cmu = || Cmu::new(unsafe { p.Cmu.clone_unchecked() });

        let clocks = cmu().with_config(&ClockConfig::default()).freeze();
        assert_eq!(clocks.hf_core_clk(), 19_000_000);
        assert_eq!(clocks.hf_per_clk(), 19_000_000);
        assert_eq!(clocks.lfb_clk(), None);

        let clocks = cmu()
            .with_config(&ClockConfig {
                hf_prescaler: HfClockPrescaler::Div2,
                hf_per_prescaler: unwrap!(HfPerClockPrescaler::try_from_divider(5).ok()),
                lfb: Some(LfBClockSource::HfClkLe(true)),
                lfe: Some(LfClockSource::LfXO(LFXO)),
                ..ClockConfig::hfxo(HFXO)
            })
            .freeze();
        assert_eq!(clocks.hf_core_clk(), HFXO / 2);
        assert_eq!(clocks.hf_per_clk(), HFXO / 10);
        assert_eq!(clocks.lfb_clk(), Some(HFXO / 8));
        assert_eq!(clocks.lfe_clk(), Some(LFXO));
    }

    /// Selecting the debug clock doesn't change the other clocks
    #[test]
    #[timeout(5)]
    fn debug_clock(p: Peripherals) {
        for source in [DbgClockSource::HfClk, DbgClockSource::AuxHfRco] {
            let clocks = Cmu::new(unsafe { p.Cmu.clone_unchecked() })
                .with_hf_clk(HfClockSource::HfXO(HFXO), HfClockPrescaler::Div4)
                .with_dbg_clk(source)
                .freeze();
            assert_eq!(clocks.hf_core_clk(), HFXO / 4);
            assert_eq!(clocks.hf_bus_clk(), HFXO / 4);
            assert_eq!(clocks.hf_per_clk(), HFXO / 4);
        }
    }

    /// The low frequency clocks survive a change of the high frequency clock
    #[test]
    #[timeout(5)]
    fn lf_clocks_kept(p: Peripherals) {
        let clocks = Cmu::new(p.Cmu)
            .with_lfb_clk(LfBClockSource::HfClkLe(false))
            .with_lfe_clk(LfClockSource::UlfRco)
            .with_wdog_clk(LfClockSource::LfRco)
            .with_hf_clk(HfClockSource::HfXO(HFXO), HfClockPrescaler::Div2)
            .freeze();
        assert_eq!(clocks.lfb_clk(), Some(HFXO / 4));
        assert_eq!(clocks.lfe_clk(), Some(1_000));
        assert_eq!(clocks.wdog_clk(), Some(32_768));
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
            let mut rtc = RtTimer::new(p.Rtcc.reborrow(), Irqs, &rtcc::Config::default());
            rtc.start();
            let cycles = cycles_during(&rtc, ticks);
            let freq = (ticks as u64 * HFXO as u64 / cycles as u64) as u32;
            assert_near(name, freq, unwrap!(clocks.lfe_clk()), ppm);
        }
    }

    /// Delays are never shorter than requested, and longer only by a few timer ticks and the driver's overhead
    #[test]
    #[timeout(20)]
    fn timer_delay(mut p: Peripherals) {
        const CYCLES_PER_US: u32 = HFXO / 1_000_000;
        const OVERHEAD_US: u32 = 10;

        let clocks = Cmu::new(p.Cmu).freeze();
        for (presc, divider) in [
            (Presc::Div1, 1),
            (Presc::Div2, 2),
            (Presc::Div64, 64),
            (Presc::Div1024, 1024),
        ] {
            for (mode, top) in [
                (CtrlMode::Up, u16::MAX),
                (CtrlMode::Up, 999),
                (CtrlMode::Down, u16::MAX),
                (CtrlMode::Down, 999),
            ] {
                let mut timer = Timer::new(
                    p.Timer0.reborrow(),
                    Irqs,
                    &Config {
                        mode,
                        presc,
                        top,
                        ..Default::default()
                    },
                );
                timer.start();
                let mut delay = timer.channels.ch0.into_delay(&clocks);

                for us in [1, 20, 1_000, 10_000, 100_000] {
                    let start = DWT::cycle_count();
                    delay.delay_us(us);
                    let cycles = DWT::cycle_count().wrapping_sub(start);

                    let min = us * CYCLES_PER_US;
                    let max = min + 2 * divider + OVERHEAD_US * CYCLES_PER_US;
                    assert!(
                        (min..=max).contains(&cycles),
                        "{} us, prescaler {}, top {}: {} cycles, not in {}..={}",
                        us,
                        divider,
                        top,
                        cycles,
                        min,
                        max
                    );
                }
            }
        }

        // No delay at all
        let mut timer = Timer::new(p.Timer0, Irqs, &Config::default());
        timer.start();
        let mut delay = timer.channels.ch0.into_delay(&clocks);
        let start = DWT::cycle_count();
        delay.delay_ns(0);
        assert!(DWT::cycle_count().wrapping_sub(start) < OVERHEAD_US * CYCLES_PER_US);
    }
}
