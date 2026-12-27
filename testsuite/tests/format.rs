//! `defmt` formatting tests
//!
//! Formatting a driver formats its peripheral singleton too, which used to panic inside the logger.

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    LDMA => efm32_s1_hal::dma::InterruptHandler;
    ACMP0 => efm32_s1_hal::acmp::InterruptHandler<efm32_s1_hal::peripherals::Acmp0>;
    TIMER0 => efm32_s1_hal::timer::InterruptHandler<efm32_s1_hal::peripherals::Timer0>;
    RTCC => efm32_s1_hal::rtcc::InterruptHandler;
    // LeTimer0 is the embassy time driver if the `efemb` feature is enabled
    #[cfg(not(feature = "efemb"))]
    LETIMER0 => efm32_s1_hal::timer_le::InterruptHandler<efm32_s1_hal::peripherals::LeTimer0>;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use defmt::info;
    use efm32_s1_hal::{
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
    use testsuite::peri;

    #[init]
    fn init() -> Peripherals {
        testsuite::init()
    }

    #[test]
    #[timeout(5)]
    fn peripherals(p: Peripherals) {
        info!(
            "{} {} {}",
            p.Timer0,
            peri!(p, PIN_EVEN),
            peri!(p, EXTI_EVEN)
        );
        info!("{}", Input::new(peri!(p, PIN_EVEN), Pull::Up));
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
        info!("{}", timer.channels.ch1.into_pwm(peri!(p, PIN_EVEN)));

        info!("{}", RtTimer::new(p.Rtcc, Irqs, &rtcc::Config::default()));
    }

    #[cfg(not(feature = "efemb"))]
    #[test]
    #[timeout(5)]
    fn letimer(p: Peripherals) {
        use efm32_s1_hal::timer_le::{self, LeTimer};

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
        let parts = SpiParts::new(
            peri!(p, SPI0),
            peri!(p, SPI0_CLK),
            peri!(p, SPI0_TX),
            peri!(p, SPI0_RX),
        );
        info!("{}", parts);
        info!("{}", Spi::new(parts, &Config::default(), dma.ch1, dma.ch0));
    }
}
