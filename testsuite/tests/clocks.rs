//! Clock configuration and timer delay tests
//!
//! The clocks aren't compared to a reference here, since that takes the crystals of a board: see `board/clocks.rs`.

#![no_std]
#![no_main]

#[embedded_test::tests]
mod tests {
    use cortex_m::{asm, peripheral::DWT};
    use defmt::{assert, assert_eq, unwrap};
    use efm32_s1_hal::{
        cmu::{
            ClockConfig, Cmu, DbgClockSource, HfClkLePrescaler, HfClockPrescaler, HfClockSource,
            HfPerClockPrescaler, LfBClockSource, LfClockSource,
        },
        crc::{algos::CRC_16_ARC, Crc},
        pac::CMU,
        prs::Prs,
        timer::{
            delay::Delay,
            pwm::{Prescaler, Pwm, Ticks},
            Instance,
        },
        Peri, Peripherals,
    };
    use embedded_hal::delay::DelayNs;
    use testsuite::{chip::HFRCO, for_each_timer, race::check_no_lost_change};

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
                lfb: Some(LfBClockSource::HfClkLe(HfClkLePrescaler::Div4)),
                lfe: Some(LfClockSource::LfRco),
                ..ClockConfig::default()
            })
            .freeze();
        assert_eq!(clocks.hf_core_clk(), HFRCO / 2);
        assert_eq!(clocks.hf_per_clk(), HFRCO / 10);
        assert_eq!(
            clocks.lfb_clk().map(|clock| clock.frequency()),
            Some(HFRCO / 8)
        );
        assert_eq!(
            clocks.lfe_clk().map(|clock| clock.frequency()),
            Some(32_768)
        );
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
        use efm32_s1_hal::pac::{cryotimer::vals::Oscsel, wdog::vals::Clksel, CRYOTIMER, WDOG0};

        // The prescaler of the `HFCLKLE` isn't the one after reset, and it shares a register with the one of the `HFCLK`
        let clocks = Cmu::new(p.Cmu)
            .with_lfb_clk(LfBClockSource::HfClkLe(HfClkLePrescaler::Div4))
            .with_lfe_clk(LfClockSource::UlfRco)
            .with_wdog_clk(LfClockSource::LfRco)
            .with_cryo_clk(LfClockSource::UlfRco)
            .with_hf_clk(HfClockSource::HfRco, HfClockPrescaler::Div2)
            .freeze();
        assert_eq!(
            clocks.lfb_clk().map(|clock| clock.frequency()),
            Some(HFRCO / 8)
        );
        assert_eq!(clocks.lfe_clk().map(|clock| clock.frequency()), Some(1_000));
        assert_eq!(
            clocks.wdog_clk().map(|clock| clock.frequency()),
            Some(32_768)
        );
        assert_eq!(
            clocks.cryo_clk().map(|clock| clock.frequency()),
            Some(1_000)
        );
        // These two are selected in registers of their peripherals, which ignore writes without a clock
        assert!(WDOG0.ctrl().read().clksel() == Clksel::Lfrco);
        assert!(CRYOTIMER.ctrl().read().oscsel() == Oscsel::Ulfrco);
        assert!(CMU.status().read().lfrcoens());
    }

    /// The drivers enable their clocks in a few shared registers, even if an interrupt handler creates another driver at the
    /// same time
    #[test]
    #[timeout(5)]
    fn clock_enable_is_atomic(mut p: Peripherals) {
        let mut crc = None;
        check_no_lost_change(
            |on| {
                // The previous driver first
                crc = None;
                if on {
                    // SAFETY: the previous driver was dropped
                    let gpcrc = unsafe { p.Gpcrc.clone_unchecked() };
                    crc = Some(Crc::new(gpcrc, &CRC_16_ARC));
                }
            },
            || CMU.hfbusclken0().read().gpcrc(),
            || {
                Prs::new(p.Prs.reborrow());
            },
        );
    }

    /// Delays are never shorter than requested, and longer only by a few timer ticks and the driver's overhead
    ///
    /// They are measured in core clock cycles, which come from the same oscillator as the timer's clock.
    fn check_delay<T: Instance>(mut timer: Peri<'_, T>) {
        /// Core clock cycles
        const OVERHEAD: u32 = 400;

        // SAFETY: nothing else uses the `Cmu` during this test
        let cmu = unsafe { Peripherals::steal() }.Cmu;

        for divider in [1, 2, 5, 64, 512] {
            // SAFETY: only one `Cmu` exists at a time
            let clocks = Cmu::new(unsafe { cmu.clone_unchecked() })
                .with_hf_per_clk(unwrap!(HfPerClockPrescaler::try_from_divider(divider).ok()))
                .freeze();
            let divider = u32::from(divider);
            let cycles_per_us = clocks.hf_core_clk() / 1_000_000;

            // The configuration of the previous driver doesn't matter
            Pwm::new(timer.reborrow(), &clocks, Prescaler::Div8, Ticks::MIN);
            let mut delay = Delay::new(timer.reborrow(), &clocks);

            // Start the short delays at different moments of a timer tick
            for (us, phases) in [(1, 8), (20, 8), (1_000, 8), (10_000, 1), (100_000, 1)] {
                for phase in 0..phases {
                    asm::delay(divider * phase / phases);
                    let start = DWT::cycle_count();
                    delay.delay_us(us);
                    let cycles = DWT::cycle_count().wrapping_sub(start);

                    // Accessing the registers of the timer takes about 10 cycles of its clock
                    let min = us * cycles_per_us;
                    let max = min + 12 * divider + OVERHEAD;
                    assert!(
                        (min..=max).contains(&cycles),
                        "{} us, HFPERCLK divider {}: {} cycles, not in {}..={}",
                        us,
                        divider,
                        cycles,
                        min,
                        max
                    );
                }
            }

            // No delay at all
            let start = DWT::cycle_count();
            delay.delay_ns(0);
            assert!(DWT::cycle_count().wrapping_sub(start) < OVERHEAD);
        }
    }

    /// Each timer has its own registers and clock
    #[test]
    #[timeout(20)]
    fn timer_delay(p: Peripherals) {
        for_each_timer!(p, check_delay);
    }
}
