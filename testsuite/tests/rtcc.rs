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
    use defmt::{assert, assert_eq};
    use efm32_s1_hal::{
        cmu::{Cmu, LfClockSource},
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
        let _clocks = Cmu::new(p.Cmu).with_lfe_clk(LfClockSource::LfRco).freeze();
        let mut timer = RtTimer::new(p.Rtcc, Irqs, &Config::default());

        timer.enable_interrupt(Interrupt::Overflow);
        timer.enable_interrupt(Interrupt::Cc2);
        let both = Interrupts::new(Interrupt::Overflow).with_flag(Interrupt::Cc2);
        assert_eq!(timer.enabled_interrupts(), both);
        timer.disable_interrupt(Interrupt::Overflow);
        assert_eq!(timer.enabled_interrupts(), Interrupts::new(Interrupt::Cc2));
        timer.disable_interrupt(Interrupt::Cc2);
        assert_eq!(timer.enabled_interrupts(), Interrupts::default());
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
            let mut timer = RtTimer::new(p.Rtcc.reborrow(), Irqs, &config);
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
