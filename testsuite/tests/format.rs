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
    #[cfg(all(feature = "efemb", feature = "efm32pg1b"))]
    I2C0 => efm32_s1_hal::i2c::InterruptHandler<testsuite::chip::I2c>;
    #[cfg(all(feature = "efemb", feature = "efm32gg11b"))]
    I2C1 => efm32_s1_hal::i2c::InterruptHandler<testsuite::chip::I2c>;
    #[cfg(feature = "efemb")]
    USART0_TX => efm32_s1_hal::usart::uart::TxInterruptHandler<efm32_s1_hal::peripherals::Usart0>;
    #[cfg(feature = "efemb")]
    USART0_RX => efm32_s1_hal::usart::uart::RxInterruptHandler<efm32_s1_hal::peripherals::Usart0>;
    #[cfg(feature = "efemb")]
    USART1_TX => efm32_s1_hal::usart::uart::TxInterruptHandler<efm32_s1_hal::peripherals::Usart1>;
    #[cfg(feature = "efemb")]
    USART1_RX => efm32_s1_hal::usart::uart::RxInterruptHandler<efm32_s1_hal::peripherals::Usart1>;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use defmt::{info, unwrap};
    use efm32_s1_hal::{
        acmp::{self, Acmp},
        cmu::{Cmu, LfClockSource},
        dma::Dma,
        gpio::{Gpio, Input, Pull},
        i2c::{self, I2cBlocking},
        prs::Prs,
        rtcc::{self, RtTimer},
        timer::{self, delay::Delay, pwm::Pwm, Timer},
        usart::{
            spi::{dma::Spi, Config, Parts, SpiBlocking},
            uart::{self, UartBlocking},
        },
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
    fn timers(mut p: Peripherals) {
        let cmu = Cmu::new(p.Cmu).with_lfe_clk(LfClockSource::LfRco);
        info!("{}", cmu);
        let clocks = cmu.freeze();

        info!(
            "{}",
            Timer::new(p.Timer0.reborrow(), Irqs, &timer::Config::default())
        );
        info!("{}", Delay::new(p.Timer0.reborrow(), &clocks));
        let pwm = unwrap!(Pwm::new_with_frequency(peri!(p, TIMER_3CH), &clocks, 1_000));
        info!("{}", pwm);
        info!("{}", pwm.channels.ch0.into_output(peri!(p, TIMER_3CH_CC0)));

        let lfe = unwrap!(clocks.lfe_clk());
        info!("{}", lfe);
        info!(
            "{}",
            RtTimer::new(p.Rtcc, Irqs, lfe, &rtcc::Config::default())
        );
    }

    #[cfg(not(feature = "efemb"))]
    #[test]
    #[timeout(5)]
    fn letimer(mut p: Peripherals) {
        use efm32_s1_hal::timer_le::{self, pwm, LeTimer};

        let clocks = Cmu::new(p.Cmu).with_lfa_clk(LfClockSource::LfRco).freeze();
        let lfa = unwrap!(clocks.lfa_clk());
        info!("{}", lfa);
        info!(
            "{}",
            LeTimer::new(
                p.LeTimer0.reborrow(),
                Irqs,
                lfa,
                &timer_le::Config::default()
            )
        );
        info!(
            "{}",
            unwrap!(pwm::Pwm::new_with_frequency(p.LeTimer0, lfa, 100))
                .with_out0(peri!(p, LETIMER_OUT0))
        );
    }

    #[test]
    #[timeout(5)]
    fn spi_acmp_prs(p: Peripherals) {
        info!("{}", Acmp::new(p.Acmp0, Irqs, &acmp::Config::default()));
        let prs = Prs::new(p.Prs);
        info!("{}", prs);
        info!("{}", prs.split());

        let dma = Dma::init(p.Ldma, Irqs);
        let parts = Parts::new(
            peri!(p, SPI0),
            peri!(p, SPI0_CLK),
            peri!(p, SPI0_TX),
            peri!(p, SPI0_RX),
        );
        info!("{}", parts);
        info!("{}", Config::default());
        let mut spi = Spi::new(parts, &Config::default(), dma.ch1, dma.ch0);
        info!("{}", spi);
        let mut words = [0u8; 4];
        info!("{}", unwrap!(spi.transfer_in_place_nb(&mut words)));

        let parts = Parts::new(
            peri!(p, SPI1),
            peri!(p, SPI1_CLK),
            peri!(p, SPI1_TX),
            peri!(p, SPI1_RX),
        );
        info!("{}", SpiBlocking::new(parts, &Config::default()));
    }

    #[test]
    #[timeout(5)]
    fn i2c(mut p: Peripherals) {
        let clocks = Cmu::new(p.Cmu).freeze();
        let config = i2c::Config::new(i2c::Speed::Fast);
        // The longest timeout, for none at all
        info!("{}", config.with_timeout(core::time::Duration::MAX));
        info!("{}", config);
        info!(
            "{}",
            I2cBlocking::new(
                peri!(p, I2C).reborrow(),
                &clocks,
                peri!(p, I2C_SCL).reborrow(),
                peri!(p, I2C_SDA).reborrow(),
                &config
            )
        );
        #[cfg(feature = "efemb")]
        {
            let i2c = i2c::I2c::new(
                peri!(p, I2C),
                Irqs,
                &clocks,
                peri!(p, I2C_SCL),
                peri!(p, I2C_SDA),
                &config,
            );
            info!("{}", i2c);
            let dma = Dma::init(p.Ldma, Irqs);
            info!("{}", i2c.with_dma(dma.ch0, dma.ch1));
        }
    }

    #[test]
    #[timeout(5)]
    fn uart(mut p: Peripherals) {
        let clocks = Cmu::new(p.Cmu).freeze();
        let baud = unwrap!(uart::Baud::new(&clocks, 115_200));
        let config = uart::Config::default();
        info!(
            "{} {} {} {}",
            baud,
            config,
            uart::Error::Framing,
            uart::BaudError
        );
        let uart = UartBlocking::new(
            peri!(p, UART0).reborrow(),
            peri!(p, UART0_TX).reborrow(),
            peri!(p, UART0_RX).reborrow(),
            baud,
            &config,
        );
        info!("{}", uart);
        drop(uart);
        #[cfg(feature = "efemb")]
        info!(
            "{}",
            uart::Uart::new(
                peri!(p, UART0),
                Irqs,
                peri!(p, UART0_TX),
                peri!(p, UART0_RX),
                &mut [0; 8],
                baud,
                &config,
            )
        );
    }
}
