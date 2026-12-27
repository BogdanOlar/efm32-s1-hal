//! RTCC tests

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    RTCC => efm32_s1_hal::rtcc::InterruptHandler;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use defmt::assert_eq;
    use efm32_s1_hal::{
        cmu::{Cmu, LfClockSource},
        rtcc::{Config, Interrupt, Interrupts, RtTimer},
        Peripherals,
    };

    #[init]
    fn init() -> Peripherals {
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
}
