//! Clock configuration and timer delay tests
//!
//! The clocks aren't compared to a reference here, since that takes the crystals of a board: see `board/clocks.rs`.

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    TIMER0 => efm32_s1_hal::timer::InterruptHandler<efm32_s1_hal::peripherals::Timer0>;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use cortex_m::{asm, peripheral::DWT};
    use defmt::{assert, assert_eq, unwrap};
    use efm32_s1_hal::{
        cmu::{
            ClockConfig, Cmu, DbgClockSource, HfClockPrescaler, HfClockSource, HfPerClockPrescaler,
            LfBClockSource, LfClockSource,
        },
        pac::timer::vals::CtrlMode,
        timer::{Config, Presc, Timer},
        Peripherals,
    };
    use embedded_hal::delay::DelayNs;
    use testsuite::chip::HFRCO;

    #[init]
    fn init() -> Peripherals {
        testsuite::enable_cycle_counter();
        testsuite::init()
    }

    /// The default configuration is the state after reset, and replaces the clocks selected by `init()`
    #[test]
    #[timeout(5)]
    fn default_config(p: Peripherals) {
        let clocks = Cmu::new(p.Cmu)
            .with_config(&ClockConfig::default())
            .freeze();
        assert_eq!(clocks.hf_core_clk(), HFRCO);
        assert_eq!(clocks.hf_per_clk(), HFRCO);
        assert_eq!(clocks.lfb_clk(), None);
    }

    #[test]
    #[timeout(5)]
    fn config(p: Peripherals) {
        let clocks = Cmu::new(p.Cmu)
            .with_config(&ClockConfig {
                hf_prescaler: HfClockPrescaler::Div2,
                hf_per_prescaler: unwrap!(HfPerClockPrescaler::try_from_divider(5).ok()),
                lfb: Some(LfBClockSource::HfClkLe(true)),
                lfe: Some(LfClockSource::LfRco),
                ..ClockConfig::default()
            })
            .freeze();
        assert_eq!(clocks.hf_core_clk(), HFRCO / 2);
        assert_eq!(clocks.hf_per_clk(), HFRCO / 10);
        assert_eq!(clocks.lfb_clk(), Some(HFRCO / 8));
        assert_eq!(clocks.lfe_clk(), Some(32_768));
    }

    /// Selecting the debug clock doesn't change the other clocks
    #[test]
    #[timeout(5)]
    fn debug_clock(p: Peripherals) {
        for source in [DbgClockSource::HfClk, DbgClockSource::AuxHfRco] {
            let clocks = Cmu::new(unsafe { p.Cmu.clone_unchecked() })
                .with_hf_clk(HfClockSource::HfRco, HfClockPrescaler::Div4)
                .with_dbg_clk(source)
                .freeze();
            assert_eq!(clocks.hf_core_clk(), HFRCO / 4);
            assert_eq!(clocks.hf_bus_clk(), HFRCO / 4);
            assert_eq!(clocks.hf_per_clk(), HFRCO / 4);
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
            .with_hf_clk(HfClockSource::HfRco, HfClockPrescaler::Div2)
            .freeze();
        assert_eq!(clocks.lfb_clk(), Some(HFRCO / 4));
        assert_eq!(clocks.lfe_clk(), Some(1_000));
        assert_eq!(clocks.wdog_clk(), Some(32_768));
    }

    /// Delays are never shorter than requested, and longer only by a few timer ticks and the driver's overhead
    ///
    /// They are measured in core clock cycles, which come from the same oscillator as the timer's clock.
    #[test]
    #[timeout(20)]
    fn timer_delay(mut p: Peripherals) {
        /// Core clock cycles
        const OVERHEAD: u32 = 400;

        let clocks = Cmu::new(p.Cmu).freeze();
        let cycles_per_us = clocks.hf_core_clk() / 1_000_000;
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

                // Start the short delays at different moments of a timer tick
                for (us, phases) in [(1, 8), (20, 8), (1_000, 8), (10_000, 1), (100_000, 1)] {
                    for phase in 0..phases {
                        asm::delay(divider * phase / phases);
                        let start = DWT::cycle_count();
                        delay.delay_us(us);
                        let cycles = DWT::cycle_count().wrapping_sub(start);

                        let min = us * cycles_per_us;
                        let max = min + 2 * divider + OVERHEAD;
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
        }

        // No delay at all
        let mut timer = Timer::new(p.Timer0, Irqs, &Config::default());
        timer.start();
        let mut delay = timer.channels.ch0.into_delay(&clocks);
        let start = DWT::cycle_count();
        delay.delay_ns(0);
        assert!(DWT::cycle_count().wrapping_sub(start) < OVERHEAD);
    }
}
