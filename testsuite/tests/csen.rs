//! Capacitive sense driver tests
//!
//! The inputs are unconnected pins. Their pull-down resistor stands in for a finger.

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    ACMP0 => efm32_s1_hal::acmp::InterruptHandler<efm32_s1_hal::peripherals::Acmp0>;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use cortex_m::peripheral::DWT;
    use defmt::{assert, assert_eq, info, unwrap};
    use efm32_s1_hal::{
        acmp::{self, Acmp},
        csen::{
            Average, Config, CsenBlocking, Discharge, Drive, Error, Gain, Input, Resolution, WarmUp,
        },
        Peripherals,
    };
    use testsuite::{
        chip::{CSEN_BUS, CSEN_SENSE_BUS},
        csen::{is_same, is_touched, touch},
        csen_inputs, peri,
        pin::check_released,
    };

    /// The functions of [`Config`] work in a constant
    const AVERAGED: Config = Config::new()
        .with_resolution(Resolution::Bits16)
        .with_average(Average::X16);

    #[init]
    fn init() -> Peripherals {
        testsuite::enable_cycle_counter();
        testsuite::init()
    }

    /// Each input alone, and which one is touched
    #[test]
    fn read(p: Peripherals) {
        let (mut inputs, pins) = csen_inputs!(p);
        let mut csen = CsenBlocking::new(p.Csen, &Config::default());

        let mut untouched = [0; 4];
        for (input, value) in inputs.iter_mut().zip(&mut untouched) {
            *value = unwrap!(csen.read(input));
            // Neither the lowest nor the highest value
            assert!((1_000..60_000).contains(value), "{}", value);
            assert!(is_same(unwrap!(csen.read(input)), *value));
        }
        info!("untouched: {}", untouched);

        for (touched, pin) in pins.into_iter().enumerate() {
            touch(pin, true);
            for (n, input) in inputs.iter_mut().enumerate() {
                let value = unwrap!(csen.read(input));
                match n == touched {
                    true => assert!(is_touched(untouched[n], value), "{}", value),
                    false => assert!(is_same(value, untouched[n]), "{}", value),
                }
            }
            touch(pin, false);
        }
    }

    /// All of them in one call
    #[test]
    fn scan(mut p: Peripherals) {
        let (mut inputs, pins) = csen_inputs!(p);
        // Other inputs which are connected to ground make no difference for pins which aren't next to each other. The
        // board test of the slider checks that.
        for config in [AVERAGED, AVERAGED.with_ground_inactive(true)] {
            let mut csen = CsenBlocking::new(p.Csen.reborrow(), &config);
            let mut untouched = [0; 4];
            for (input, value) in inputs.iter_mut().zip(&mut untouched) {
                *value = unwrap!(csen.read(input));
            }

            let values = unwrap!(csen.scan(&mut inputs));
            assert!(values.iter().zip(untouched).all(|(a, b)| is_same(*a, b)));

            touch(pins[2], true);
            let values = unwrap!(csen.scan(&mut inputs));
            for (n, (value, untouched)) in values.into_iter().zip(untouched).enumerate() {
                assert_eq!(is_touched(untouched, value), n == 2);
                assert_eq!(is_same(untouched, value), n != 2);
            }
            touch(pins[2], false);
        }
        assert_eq!(
            unwrap!(CsenBlocking::new(p.Csen, &AVERAGED).scan(&mut [])),
            []
        );
    }

    /// Several inputs as one
    #[test]
    fn bonded(p: Peripherals) {
        let (mut inputs, pins) = csen_inputs!(p);
        // All four are too much for the highest gain
        let mut csen = CsenBlocking::new(p.Csen, &AVERAGED.with_gain(Gain::X4));

        let single = unwrap!(csen.read(&mut inputs[0]));
        assert!(is_same(unwrap!(csen.read_bonded(&mut inputs[..1])), single));

        // More pins have more capacitance
        let mut last = single;
        for count in 2..=4 {
            let value = unwrap!(csen.read_bonded(&mut inputs[..count]));
            info!("{} inputs: {}", count, value);
            assert!(value > last + 5_000 && value < 60_000);
            last = value;
        }

        // A finger on any of them
        for pin in pins {
            touch(pin, true);
            let value = unwrap!(csen.read_bonded(&mut inputs));
            assert!(value > last + 2_000, "{}", value);
            touch(pin, false);
        }
        assert!(is_same(unwrap!(csen.read_bonded(&mut inputs)), last));

        // No input reads like too much capacitance: all the bits of the resolution
        for (resolution, highest) in [
            (Resolution::Bits10, 0xFFC0),
            (Resolution::Bits12, 0xFFF0),
            (Resolution::Bits14, 0xFFFC),
            (Resolution::Bits16, 0xFFFF),
        ] {
            for gain in [Gain::X1, Gain::X8] {
                let config = Config::new().with_resolution(resolution).with_gain(gain);
                csen.set_config(&config);
                assert_eq!(csen.read_bonded(&mut []), Ok(highest));
            }
        }
    }

    /// What changes the values
    #[test]
    fn analog_settings(p: Peripherals) {
        let (mut inputs, pins) = csen_inputs!(p);
        let mut csen = CsenBlocking::new(p.Csen, &AVERAGED);
        let default = unwrap!(csen.read(&mut inputs[0]));

        // A touched input has enough capacitance for each gain
        touch(pins[0], true);
        let mut last = 0;
        for gain in [
            Gain::X1,
            Gain::X2,
            Gain::X3,
            Gain::X4,
            Gain::X5,
            Gain::X6,
            Gain::X7,
            Gain::X8,
        ] {
            csen.set_config(&AVERAGED.with_gain(gain));
            let value = unwrap!(csen.read(&mut inputs[0]));
            info!("{}: {}", gain, value);
            assert!(value > last + 500 && value < 60_000);
            last = value;
        }
        touch(pins[0], false);

        // The current only matters if there is a resistor
        for drive in [Drive::Eighth7, Drive::Eighth4, Drive::Eighth1] {
            csen.set_config(&AVERAGED.with_drive(drive));
            let value = unwrap!(csen.read(&mut inputs[0]));
            info!("{}: {} instead of {}", drive, value, default);
            assert!(value.abs_diff(default) < 1_000);
        }

        for (name, config) in [
            ("discharge", AVERAGED.with_discharge(Discharge::T7)),
            ("warm-up", AVERAGED.with_warm_up(WarmUp::Cycles6)),
            ("filter", AVERAGED.with_noise_filter(true)),
            ("not kelvin", AVERAGED.with_kelvin_sense(false)),
        ] {
            csen.set_config(&config);
            let value = unwrap!(csen.read(&mut inputs[0]));
            info!("{}: {} instead of {}", name, value, default);
            assert!((1_000..60_000).contains(&value));
            assert!(is_same(unwrap!(csen.read(&mut inputs[0])), value));
        }
    }

    /// The bits of a value, and how long it takes
    #[test]
    fn resolution_and_average(p: Peripherals) {
        let (mut inputs, _) = csen_inputs!(p);
        let mut csen = CsenBlocking::new(p.Csen, &Config::default());
        let mut measure = |config: Config| {
            csen.set_config(&config);
            let start = DWT::cycle_count();
            let value = unwrap!(csen.read(&mut inputs[1]));
            (value, DWT::cycle_count().wrapping_sub(start))
        };

        let (exact, _) = measure(AVERAGED);
        let mut last = 0;
        for (resolution, bits) in [
            (Resolution::Bits10, 10),
            (Resolution::Bits12, 12),
            (Resolution::Bits14, 14),
            (Resolution::Bits16, 16),
        ] {
            let (value, cycles) = measure(Config::new().with_resolution(resolution));
            info!("{}: {:x} in {} cycles", resolution, value, cycles);
            assert!(is_same(value, exact));
            assert_eq!(u32::from(value) & (0xFFFF >> bits), 0);
            assert!(cycles > last);
            last = cycles;
        }

        let (_, single) = measure(Config::default());
        let mut last = single;
        for (average, samples) in [
            (Average::X2, 2),
            (Average::X4, 4),
            (Average::X8, 8),
            (Average::X16, 16),
            (Average::X32, 32),
            (Average::X64, 64),
        ] {
            let (value, cycles) = measure(Config::new().with_average(average));
            info!("{}: {} in {} cycles", average, value, cycles);
            assert!(is_same(value, exact));
            // Each measurement also has a warm-up
            assert!(cycles > last * 3 / 2 && cycles < single * samples);
            last = cycles;
        }

        // The filter needs two samples
        let (_, two) = measure(Config::new().with_average(Average::X2));
        let (_, filtered) = measure(Config::new().with_noise_filter(true));
        assert!(filtered.abs_diff(two) < single / 4);
    }

    /// Another peripheral on an analog bus of the input
    #[test]
    fn conflict(p: Peripherals) {
        let (mut inputs, _) = csen_inputs!(p);
        let mut csen = CsenBlocking::new(p.Csen, &Config::default());
        let untouched = unwrap!(csen.scan(&mut inputs));

        let mut acmp = Acmp::new(
            p.Acmp0,
            Irqs,
            &acmp::Config {
                bias_prog: unwrap!(acmp::BiasProg::try_from_u8(7)),
                input_sel: acmp::InputSelection {
                    pos_sel: acmp::InputSelect::VaDiv,
                    neg_sel: acmp::InputSelect::VbDiv,
                    ..Default::default()
                },
                enabled: true,
                ..Default::default()
            },
        );
        for (bus, kelvin_sense, is_conflict) in [
            (CSEN_BUS, true, true),
            (CSEN_BUS, false, true),
            (CSEN_SENSE_BUS, true, true),
            (CSEN_SENSE_BUS, false, false),
        ] {
            acmp.set_input_pos(bus);
            csen.set_config(&Config::default().with_kelvin_sense(kelvin_sense));
            let expected = match is_conflict {
                true => Err(Error::Conflict),
                false => Ok(()),
            };
            assert_eq!(csen.read(&mut inputs[0]).map(|_| ()), expected);
            assert_eq!(csen.scan(&mut inputs).map(|_| ()), expected);
            assert_eq!(csen.read_bonded(&mut inputs).map(|_| ()), expected);
            // The other ones still work
            assert!(inputs[1..].iter_mut().all(|input| csen.read(input).is_ok()));
            assert!(csen.scan(unwrap!(inputs.last_chunk_mut::<3>())).is_ok());
        }

        acmp.set_input_pos(acmp::InputSelect::VaDiv);
        csen.set_config(&Config::default());
        let values = unwrap!(csen.scan(&mut inputs));
        assert!(values.iter().zip(untouched).all(|(a, b)| is_same(*a, b)));
    }

    /// The pins are released, and the module can be used again
    #[test]
    fn drop(mut p: Peripherals) {
        let mut pin = peri!(p, CSEN_INPUT0);
        let mut input = Input::new(pin.reborrow());
        let mut csen = CsenBlocking::new(p.Csen.reborrow(), &Config::default());
        let value = unwrap!(csen.read(&mut input));
        core::mem::drop(csen);
        core::mem::drop(input);
        check_released(pin.reborrow());

        let mut input = Input::new(pin);
        let mut csen = CsenBlocking::new(p.Csen, &Config::default());
        assert!(is_same(unwrap!(csen.read(&mut input)), value));
    }
}
