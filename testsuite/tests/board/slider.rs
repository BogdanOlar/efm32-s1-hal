//! Capacitive sense driver tests with the touch slider of the board
//!
//! Nobody touches it: the pull-down resistor of a pad stands in for a finger.

#![no_std]
#![no_main]

#[embedded_test::tests]
mod tests {
    use defmt::{assert, assert_eq, info, unwrap};
    use efm32_s1_hal::{
        csen::{Average, Config, CsenBlocking, Gain, Input, Resolution},
        Peripherals,
    };
    use testsuite::{
        csen::{is_same, is_touched, touch},
        pin::PinId,
        slider,
    };

    const CONFIG: Config = Config::new()
        .with_resolution(Resolution::Bits16)
        .with_average(Average::X64);

    #[init]
    fn init() -> Peripherals {
        testsuite::init()
    }

    /// The four pads, and their pins
    macro_rules! pads {
        ($p:ident) => {{
            let pins = (
                slider!($p, PAD0),
                slider!($p, PAD1),
                slider!($p, PAD2),
                slider!($p, PAD3),
            );
            let ids = [
                PinId::of(&pins.0),
                PinId::of(&pins.1),
                PinId::of(&pins.2),
                PinId::of(&pins.3),
            ];
            let pads = [
                Input::new(pins.0),
                Input::new(pins.1),
                Input::new(pins.2),
                Input::new(pins.3),
            ];
            (pads, ids)
        }};
    }

    /// Which pad is touched
    #[test]
    fn scan(p: Peripherals) {
        let (mut pads, pins) = pads!(p);
        let mut csen = CsenBlocking::new(p.Csen, &CONFIG);
        let untouched = unwrap!(csen.scan(&mut pads));
        info!("untouched: {}", untouched);
        // About the same as a pin alone: the pads are small
        assert!(untouched
            .iter()
            .all(|value| (15_000..45_000).contains(value)));

        for (touched, pin) in pins.into_iter().enumerate() {
            touch(pin, true);
            let values = unwrap!(csen.scan(&mut pads));
            for (n, (value, untouched)) in values.into_iter().zip(untouched).enumerate() {
                assert_eq!(is_touched(untouched, value), n == touched);
                assert_eq!(is_same(untouched, value), n != touched);
            }
            touch(pin, false);
        }

        // All of them at once
        csen.set_config(&CONFIG.with_gain(Gain::X2));
        let all = unwrap!(csen.read_bonded(&mut pads));
        touch(pins[2], true);
        let touched = unwrap!(csen.read_bonded(&mut pads));
        info!("together: {}, touched: {}", all, touched);
        assert!(all < 50_000 && touched > all + 2_000);
        touch(pins[2], false);
    }

    /// The pads are next to each other: one has more capacitance while the other ones are connected to ground
    #[test]
    fn ground_inactive(p: Peripherals) {
        let (mut pads, _) = pads!(p);
        let mut csen = CsenBlocking::new(p.Csen, &CONFIG);
        let mut sum = |config: Config| {
            csen.set_config(&config);
            let values = unwrap!(csen.scan(&mut pads));
            values.into_iter().map(u32::from).sum::<u32>()
        };

        for _ in 0..4 {
            let floating = sum(CONFIG);
            let grounded = sum(CONFIG.with_ground_inactive(true));
            info!("{} and {}", floating, grounded);
            // Measured: 90 to 150 more
            assert!(grounded > floating + 40 && grounded < floating + 1_000);
        }
    }
}
