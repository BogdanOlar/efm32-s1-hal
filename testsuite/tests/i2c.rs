//! I2C driver tests, blocking and async
//!
//! They need no wires: the device on the bus is a program, on the same pins as the driver, see `testsuite::i2c`. The checks
//! run on all the drivers. The bus has its own pull-up resistors in the chip, which are too weak for the higher speeds.

#![no_std]
#![no_main]

use testsuite::i2c::SlaveHandler;

efm32_s1_hal::bind_interrupts!(struct Irqs {
    GPIO_EVEN => SlaveHandler;
    GPIO_ODD => SlaveHandler;
    #[cfg(all(feature = "efemb", feature = "efm32pg1b"))]
    I2C0 => efm32_s1_hal::i2c::InterruptHandler<testsuite::chip::I2c>;
    #[cfg(all(feature = "efemb", feature = "efm32gg11b"))]
    I2C1 => efm32_s1_hal::i2c::InterruptHandler<testsuite::chip::I2c>;
});

#[embedded_test::tests]
mod tests {
    use cortex_m::peripheral::DWT;
    use defmt::{assert, assert_eq, info};
    #[cfg(feature = "efemb")]
    use efm32_s1_hal::interrupt::typelevel::LETIMER0;
    use efm32_s1_hal::{
        cmu::{Clocks, Cmu},
        i2c::{Config, Error, I2cBlocking, NoAcknowledgeSource, Speed},
        interrupt::{typelevel::Interrupt, Priority},
        Peripherals,
    };
    use embedded_hal::i2c::I2c;
    use testsuite::{
        chip, i2c, peri,
        pin::{check_released, PinId},
    };

    struct State {
        p: Peripherals,
        clocks: Clocks,
        /// SCL and SDA
        pins: [PinId; 2],
    }

    #[init]
    fn init() -> State {
        testsuite::enable_cycle_counter();
        let p = testsuite::init();
        // The slave has the highest priority
        chip::I2cInterrupt::set_priority(Priority::P1);
        // Nor can it wait for the critical sections of the time driver, which these tests don't use
        #[cfg(feature = "efemb")]
        LETIMER0::disable();
        State {
            clocks: Cmu::new(p.Cmu).freeze(),
            pins: [PinId::of(&peri!(p, I2C_SCL)), PinId::of(&peri!(p, I2C_SDA))],
            // SAFETY: `Cmu` isn't used again
            p: unsafe { Peripherals::steal() },
        }
    }

    type Blocking = I2cBlocking<'static, chip::I2c>;

    fn blocking(p: Peripherals, clocks: &Clocks, config: &Config) -> Blocking {
        I2cBlocking::new(
            peri!(p, I2C),
            clocks,
            peri!(p, I2C_SCL),
            peri!(p, I2C_SDA),
            config,
        )
    }

    /// Transfers without errors
    #[test]
    #[timeout(5)]
    fn transfers(State { p, clocks, pins }: State) {
        let mut i2c = blocking(p, &clocks, &i2c::short_timeout());
        let slave = i2c::Slave::new(pins, &clocks);
        i2c::check_transfers(&mut i2c, &slave, i2c::TRANSFERS);
        i2c::check_refused(&mut i2c, &slave);
    }

    #[test]
    #[timeout(5)]
    fn no_acknowledge(State { p, clocks, pins }: State) {
        let mut i2c = blocking(p, &clocks, &i2c::short_timeout());
        let slave = i2c::Slave::new(pins, &clocks);
        i2c::check_no_acknowledge(&mut i2c, &slave);
    }

    #[test]
    #[timeout(5)]
    fn faults(State { p, clocks, pins }: State) {
        let mut i2c = blocking(p, &clocks, &i2c::short_timeout());
        let slave = i2c::Slave::new(pins, &clocks);
        i2c::check_faults(&mut i2c, &slave);
    }

    /// The bus isn't faster than the driver tells, and not much slower at the lowest speed, at which the edges take a small
    /// part of the time
    #[test]
    #[timeout(5)]
    fn frequency(State { p, clocks, .. }: State) {
        const COUNT: u32 = 100;
        let config = Config::default().with_pull_ups(true);
        let mut i2c = blocking(p, &clocks, &config);
        for (speed, max) in [
            (Speed::Standard, 100_000),
            (Speed::Fast, 400_000),
            (Speed::FastPlus, 1_000_000),
        ] {
            i2c.set_config(&config.with_speed(speed));
            let frequency = i2c.frequency();
            assert!(frequency <= max && frequency > max / 3);

            let start = DWT::cycle_count();
            for _ in 0..COUNT {
                assert_eq!(
                    i2c.write(i2c::ABSENT, &[]),
                    Err(Error::NoAcknowledge(NoAcknowledgeSource::Address))
                );
            }
            let cycles = DWT::cycle_count().wrapping_sub(start) / COUNT;
            // In tenths of a bit. The START condition, the address, and the STOP condition have at least 10 bits.
            let bits =
                u64::from(cycles) * u64::from(frequency) * 10 / u64::from(clocks.hf_core_clk());
            info!("{}: {} Hz, {} / 10 bits", speed, frequency, bits);
            assert!(bits >= 100);
            assert!(bits < 140 || speed != Speed::Standard);
        }
    }

    #[test]
    #[timeout(5)]
    fn drop_releases_pins(
        State {
            mut p,
            clocks,
            pins,
        }: State,
    ) {
        let i2c = I2cBlocking::new(
            peri!(p, I2C),
            &clocks,
            peri!(p, I2C_SCL).reborrow(),
            peri!(p, I2C_SDA).reborrow(),
            &Config::default(),
        );
        assert!(pins.iter().all(|pin| pin.mode() != 0));
        drop(i2c);
        assert_eq!(pins.map(PinId::mode), [0, 0]);
        check_released(peri!(p, I2C_SCL));
        check_released(peri!(p, I2C_SDA));
    }

    #[cfg(feature = "efemb")]
    mod efemb {
        use super::*;
        pub use testsuite::block::{polls, BlockOn};

        pub type I2c = efm32_s1_hal::i2c::I2c<'static, chip::I2c>;

        pub fn driver(p: Peripherals, clocks: &Clocks) -> I2c {
            efm32_s1_hal::i2c::I2c::new(
                peri!(p, I2C),
                crate::Irqs,
                clocks,
                peri!(p, I2C_SCL),
                peri!(p, I2C_SDA),
                &i2c::short_timeout(),
            )
        }
    }

    /// Transfers without errors, with the async and the blocking functions of the async driver
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    fn interrupt_transfers(State { p, clocks, pins }: State) {
        let mut i2c = efemb::driver(p, &clocks);
        let slave = i2c::Slave::new(pins, &clocks);
        i2c::check_transfers(&mut i2c, &slave, i2c::TRANSFERS);
        let mut i2c = efemb::BlockOn(i2c);
        i2c::check_transfers(&mut i2c, &slave, i2c::TRANSFERS);
        i2c::check_refused(&mut i2c, &slave);
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    fn interrupt_no_acknowledge(State { p, clocks, pins }: State) {
        let mut i2c = efemb::BlockOn(efemb::driver(p, &clocks));
        let slave = i2c::Slave::new(pins, &clocks);
        i2c::check_no_acknowledge(&mut i2c, &slave);
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    fn interrupt_faults(State { p, clocks, pins }: State) {
        let mut i2c = efemb::BlockOn(efemb::driver(p, &clocks));
        let slave = i2c::Slave::new(pins, &clocks);
        i2c::check_faults(&mut i2c, &slave);
    }

    /// The task only wakes up when it has to do something
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    fn interrupt_wakes(State { p, clocks, pins }: State) {
        let mut i2c = efemb::BlockOn(efemb::driver(p, &clocks));
        let slave = i2c::Slave::new(pins, &clocks);
        for (sizes, max) in [
            (&[(i2c::Direction::Write, 40)], 20 + 5),
            (&[(i2c::Direction::Read, 40)], 40 + 5),
        ] {
            efemb::polls();
            i2c::check_transfers(&mut i2c, &slave, &[sizes]);
            let polls = efemb::polls();
            info!("{}: {} polls", sizes, polls);
            assert!(polls <= max);
        }
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(10)]
    fn interrupt_cancel(State { p, clocks, pins }: State) {
        let first = efemb::driver(p, &clocks);
        let slave = i2c::Slave::new(pins, &clocks);
        drop(first);
        // SAFETY: the check drops the driver before it creates the next one
        i2c::check_cancel(
            || efemb::driver(unsafe { Peripherals::steal() }, &clocks),
            &slave,
        );
    }
}
