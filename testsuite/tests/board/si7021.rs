//! I2C driver tests with the Si7021 humidity and temperature sensor of the board
//!
//! The same checks run on all the drivers.

#![no_std]
#![no_main]

#[cfg(feature = "efemb")]
efm32_s1_hal::bind_interrupts!(struct Irqs {
    #[cfg(feature = "slstk3401a")]
    I2C0 => efm32_s1_hal::i2c::InterruptHandler<testsuite::board::SensorI2c>;
    #[cfg(feature = "slstk3701a")]
    I2C2 => efm32_s1_hal::i2c::InterruptHandler<testsuite::board::SensorI2c>;
    LDMA => efm32_s1_hal::dma::InterruptHandler;
});

#[embedded_test::tests]
mod tests {
    use core::time::Duration;
    use defmt::info;
    use efm32_s1_hal::{
        cmu::{Clocks, Cmu},
        gpio::Output,
        i2c::{Config, Error, I2cBlocking, Speed},
        Peripherals,
    };
    use embedded_hal::i2c::I2c;
    use testsuite::{board::si7021, sensor};

    struct State {
        p: Peripherals,
        clocks: Clocks,
        /// Powers the sensor
        _enable: Output<'static>,
    }

    #[init]
    fn init() -> State {
        testsuite::enable_cycle_counter();
        let p = testsuite::init();
        State {
            clocks: Cmu::new(p.Cmu).freeze(),
            _enable: si7021::enable(sensor!(p, ENABLE)),
            // SAFETY: the ones above aren't used again
            p: unsafe { Peripherals::steal() },
        }
    }

    /// Speeds which the sensor supports
    const SPEEDS: [Speed; 2] = [Speed::Standard, Speed::Fast];

    /// All the checks, at each speed. `set_config` has to change the configuration.
    fn check<D: I2c<Error = Error>>(
        mut i2c: D,
        set_config: impl Fn(&mut D, &Config),
        clocks: &Clocks,
    ) {
        for speed in SPEEDS {
            info!("{}", speed);
            set_config(&mut i2c, &Config::new(speed));
            si7021::check_identification(&mut i2c);
            si7021::check_register(&mut i2c);
            si7021::check_measurements(&mut i2c);
            si7021::check_errors(&mut i2c);

            let timeout = Duration::from_millis(2);
            set_config(&mut i2c, &Config::new(speed).with_timeout(timeout));
            si7021::check_timeout(&mut i2c, clocks.hf_core_clk());
        }
    }

    #[test]
    #[timeout(5)]
    fn blocking(State { p, clocks, _enable }: State) {
        let i2c = I2cBlocking::new(
            sensor!(p, I2C),
            &clocks,
            sensor!(p, SCL),
            sensor!(p, SDA),
            &Config::default(),
        );
        check(i2c, I2cBlocking::set_config, &clocks);
    }

    #[cfg(feature = "efemb")]
    mod efemb {
        use super::*;
        use crate::Irqs;
        use efm32_s1_hal::{dma::Dma, i2c};
        pub use testsuite::block::{block_on_for, BlockOn};
        use testsuite::board::SensorI2c;

        pub type I2c = i2c::I2c<'static, SensorI2c>;
        pub type DmaI2c = i2c::dma::I2c<'static, SensorI2c>;

        /// The async driver
        pub fn i2c(p: Peripherals, clocks: &Clocks, config: &Config) -> I2c {
            i2c::I2c::new(
                sensor!(p, I2C),
                Irqs,
                clocks,
                sensor!(p, SCL),
                sensor!(p, SDA),
                config,
            )
        }

        /// The async driver with DMA
        pub fn dma_i2c(p: Peripherals, clocks: &Clocks, config: &Config) -> DmaI2c {
            // SAFETY: `i2c` doesn't use the LDMA
            let dma = Dma::init(unsafe { p.Ldma.clone_unchecked() }, Irqs);
            i2c(p, clocks, config).with_dma(dma.ch0, dma.ch1)
        }

        /// Drop the future at each moment of a transfer
        pub fn check_cancel<D>(new: impl Fn(&Config) -> D)
        where
            D: embedded_hal_async::i2c::I2c<Error = Error> + super::I2c<Error = Error>,
        {
            for speed in SPEEDS {
                let config = Config::new(speed);
                let mut i2c = new(&config);
                let mut cancelled = 0;
                for cycles in (0..).step_by(97) {
                    let mut id = [0; 8];
                    let transfer = embedded_hal_async::i2c::I2c::write_read(
                        &mut i2c,
                        si7021::ADDRESS,
                        &[0xFA, 0x0F],
                        &mut id,
                    );
                    if block_on_for(transfer, cycles).is_some() {
                        break;
                    }
                    cancelled += 1;
                    match cancelled % 3 {
                        0 => si7021::check_alive(&mut i2c),
                        1 => si7021::check_alive(&mut BlockOn(&mut i2c)),
                        // A new driver, as after a reset of the chip
                        _ => {
                            drop(i2c);
                            i2c = new(&config);
                            si7021::check_alive(&mut i2c);
                        }
                    }
                }
                info!("{}: cancelled {} transfers", speed, cancelled);
            }
        }
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    fn interrupt(State { p, clocks, _enable }: State) {
        let i2c = efemb::i2c(p, &clocks, &Config::default());
        check(
            efemb::BlockOn(i2c),
            |i2c, config| i2c.0.set_config(config),
            &clocks,
        );
    }

    /// The blocking functions of the async driver
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    fn interrupt_blocking(State { p, clocks, _enable }: State) {
        let i2c = efemb::i2c(p, &clocks, &Config::default());
        check(i2c, efemb::I2c::set_config, &clocks);
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    fn dma(State { p, clocks, _enable }: State) {
        let i2c = efemb::dma_i2c(p, &clocks, &Config::default());
        check(
            efemb::BlockOn(i2c),
            |i2c, config| i2c.0.set_config(config),
            &clocks,
        );
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(10)]
    fn interrupt_cancel(
        State {
            clocks, _enable, ..
        }: State,
    ) {
        // SAFETY: there is only one driver at a time
        let p = || unsafe { Peripherals::steal() };
        efemb::check_cancel(|config| efemb::i2c(p(), &clocks, config));
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(10)]
    fn dma_cancel(
        State {
            clocks, _enable, ..
        }: State,
    ) {
        // SAFETY: there is only one driver at a time
        let p = || unsafe { Peripherals::steal() };
        efemb::check_cancel(|config| efemb::dma_i2c(p(), &clocks, config));
    }
}
