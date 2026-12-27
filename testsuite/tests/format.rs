//! `defmt` formatting tests
//!
//! Formatting a driver formats its peripheral singleton too, which used to panic inside the logger.

#![no_std]
#![no_main]

#[cfg(test)]
efm32_hal::bind_interrupts!(struct Irqs {
    LDMA => efm32_hal::dma::InterruptHandler;
    ACMP0 => efm32_hal::acmp::InterruptHandler<efm32_hal::peripherals::Acmp0>;
    TIMER0 => efm32_hal::timer::InterruptHandler<efm32_hal::peripherals::Timer0>;
    RTCC => efm32_hal::rtcc::InterruptHandler;
    // LeTimer0 is the embassy time driver if the `efemb` feature is enabled
    #[cfg(not(feature = "efemb"))]
    LETIMER0 => efm32_hal::timer_le::InterruptHandler<efm32_hal::peripherals::LeTimer0>;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use defmt::info;
    use defmt_rtt as _;
    use efm32_hal::{
        acmp::{self, Acmp},
        cmu::{Cmu, LfClockSource},
        dma::Dma,
        gpio::{Gpio, Input, Pull},
        prs::Prs,
        rtcc::{self, RtTimer},
        timer::{self, Timer},
        usart::spi::{dma::Spi, Config, SpiParts},
        Peripherals,
    };

    #[init]
    fn init() -> Peripherals {
        efm32_hal::init(efm32_hal::Config {
            clocks: efm32_hal::cmu::ClockConfig::hfxo(40_000_000),
        })
    }

    #[test]
    #[timeout(5)]
    fn peripherals(p: Peripherals) {
        info!("{} {} {}", p.Timer0, p.PD10, p.Exti8);
        info!("{}", Input::new(p.PD10, Pull::Up));
        info!("{}", Gpio::new(p.Gpio));
    }

    #[test]
    #[timeout(5)]
    fn timers(p: Peripherals) {
        let cmu = Cmu::new(p.Cmu).with_lfe_clk(LfClockSource::LfRco);
        info!("{}", cmu);
        let clocks = cmu.freeze();

        let timer = Timer::new(p.Timer0, Irqs, &timer::Config::default());
        info!("{}", timer);
        info!("{}", timer.channels.ch0.into_delay(&clocks));
        info!("{}", timer.channels.ch1.into_pwm(p.PD10));

        info!("{}", RtTimer::new(p.Rtcc, Irqs, &rtcc::Config::default()));
    }

    #[cfg(not(feature = "efemb"))]
    #[test]
    #[timeout(5)]
    fn letimer(p: Peripherals) {
        use efm32_hal::timer_le::{self, LeTimer};

        let _clocks = Cmu::new(p.Cmu).with_lfa_clk(LfClockSource::LfRco).freeze();
        info!(
            "{}",
            LeTimer::new(p.LeTimer0, Irqs, &timer_le::Config::default())
        );
    }

    #[test]
    #[timeout(5)]
    fn spi_acmp_prs(p: Peripherals) {
        info!("{}", Acmp::new(p.Acmp0, Irqs, &acmp::Config::default()));
        info!("{}", Prs::new(p.Prs));

        let dma = Dma::init(p.Ldma, Irqs);
        let parts = SpiParts::new(p.Usart0, p.PC8, p.PC6, p.PC7);
        info!("{}", parts);
        info!("{}", Spi::new(parts, &Config::default(), dma.ch1, dma.ch0));
    }
}
