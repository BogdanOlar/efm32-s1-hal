//! Async capacitive sense driver tests
//!
//! The inputs are unconnected pins. Their pull-down resistor stands in for a finger.

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    CSEN => efm32_s1_hal::csen::InterruptHandler;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use core::time::Duration as CoreDuration;
    use defmt::{assert, assert_eq, info, unwrap};
    use efm32_s1_hal::{
        cmu::{Clocks, Cmu, HfClkLePrescaler, LfBClockSource},
        csen::{
            Average, Config, Csen, CsenBlocking, Error, Gain, Period, Resolution, Wake, Weight,
            Window,
        },
        emu::{blockers, Blocker},
        pac::{CMU, EMU},
        Peripherals,
    };
    use embassy_futures::{join::join, poll_once};
    use embassy_time::{with_timeout, Duration, Instant, Timer};
    use testsuite::{
        csen::{self, is_same, is_touched, touch, TOUCH},
        csen_inputs,
    };

    /// Takes 7 ms for the four inputs
    const SLOW: Config = Config::new()
        .with_resolution(Resolution::Bits16)
        .with_average(Average::X64);
    /// The four inputs together are too much for the highest gain
    const BONDED: Config = Config::new()
        .with_resolution(Resolution::Bits16)
        .with_average(Average::X16)
        .with_gain(Gain::X2);

    #[init]
    fn init() -> Clocks {
        csen::init()
    }

    /// All the peripherals. Each test uses them only once at a time
    fn steal() -> Peripherals {
        // SAFETY: see above
        unsafe { Peripherals::steal() }
    }

    /// Whether the chip was in EM2 or EM3 since the last call
    fn was_in_deep_sleep() -> bool {
        let is_set = EMU.if_().read().em23wakeup();
        EMU.ifc().write(|w| w.set_em23wakeup(true));

        // The profiler counts it, and then clears the flag
        #[cfg(feature = "profile")]
        let is_set = {
            let is_counted = efm32_s1_hal::profile::stats().deep_sleeps > 0;
            efm32_s1_hal::profile::reset();
            is_set || is_counted
        };
        is_set
    }

    /// Whether the timer of the module has its clock
    fn is_timer_on() -> bool {
        CMU.lfbclken0().read().csen()
    }

    fn period(clocks: &Clocks, millis: u64) -> Period {
        Period::new(unwrap!(clocks.lfb_clk()), CoreDuration::from_millis(millis))
    }

    /// The same values as the blocking driver, while the chip sleeps
    #[test]
    async fn read(_clocks: Clocks) {
        let mut p = steal();
        let (mut inputs, pins) = csen_inputs!(p);

        for config in [Config::default(), SLOW, SLOW.with_ground_inactive(true)] {
            let mut blocking = CsenBlocking::new(p.Csen.reborrow(), &config);
            let expected = unwrap!(blocking.scan(&mut inputs));
            let bonded = unwrap!(blocking.read_bonded(&mut inputs[..2]));
            drop(blocking);

            let mut csen = Csen::new(p.Csen.reborrow(), Irqs, &config);
            for (input, expected) in inputs.iter_mut().zip(expected) {
                assert!(is_same(unwrap!(csen.read(input).await), expected));
            }
            assert!(is_same(
                unwrap!(csen.read_bonded(&mut inputs[..2]).await),
                bonded
            ));

            was_in_deep_sleep();
            let values = unwrap!(csen.scan(&mut inputs).await);
            let has_slept = was_in_deep_sleep();
            info!("{}, slept: {}", values, has_slept);
            assert!(values.iter().zip(expected).all(|(a, b)| is_same(*a, b)));
            // The default takes less time than the executor needs to fall asleep
            assert!(has_slept || config == Config::default());
            assert!(blockers().is_empty());

            touch(pins[3], true);
            let values = unwrap!(csen.scan(&mut inputs).await);
            for (n, (value, untouched)) in values.into_iter().zip(expected).enumerate() {
                assert_eq!(is_touched(untouched, value), n == 3);
            }
            touch(pins[3], false);
        }
    }

    /// A measurement which is dropped before its end
    #[test]
    async fn cancelled(clocks: Clocks) {
        let p = steal();
        let (mut inputs, _) = csen_inputs!(p);
        let mut csen = Csen::new(p.Csen, Irqs, &SLOW);
        let expected = unwrap!(csen.scan(&mut inputs).await);
        let bonded = unwrap!(csen.read_bonded(&mut inputs[..2]).await);

        // An input takes 1.7 ms
        for micros in [0, 100, 1_000, 3_000, 5_000] {
            if micros <= 1_000 {
                let read = csen.read(&mut inputs[0]);
                assert!(with_timeout(Duration::from_micros(micros), read)
                    .await
                    .is_err());
                assert!(is_same(
                    unwrap!(csen.read(&mut inputs[1]).await),
                    expected[1]
                ));
            }

            let scan = csen.scan(&mut inputs);
            assert!(with_timeout(Duration::from_micros(micros), scan)
                .await
                .is_err());
            let values = unwrap!(csen.scan(&mut inputs).await);
            assert!(values.iter().zip(expected).all(|(a, b)| is_same(*a, b)));
        }

        // While it waits for the timer, and for a value which doesn't come
        for millis in [0, 5, 30] {
            let wait = csen.wait(&mut inputs[..2], period(&clocks, 20), Wake::Above(60_000));
            assert!(with_timeout(Duration::from_millis(millis), wait)
                .await
                .is_err());
            assert!(!is_timer_on());
            assert!(blockers().is_empty());
            // No measurement of the timer comes later
            assert!(is_same(
                unwrap!(csen.read_bonded(&mut inputs[..2]).await),
                bonded
            ));
            assert!(is_same(
                unwrap!(csen.read(&mut inputs[0]).await),
                expected[0]
            ));
        }

        assert!(poll_once(csen.read(&mut inputs[0])).is_pending());
        drop(csen);
        assert!(!CMU.hfperclken1().read().csen());
    }

    /// The periods which the timer can reach, and how long they really are
    #[test]
    async fn periods(clocks: Clocks) {
        let p = steal();
        let (mut inputs, _) = csen_inputs!(p);
        let mut csen = Csen::new(p.Csen, Irqs, &BONDED);
        let clock = unwrap!(clocks.lfb_clk());
        let expected = unwrap!(csen.read_bonded(&mut inputs).await);
        info!("{} Hz, all four: {}", clock.frequency(), expected);
        assert!((1_000..60_000).contains(&expected));

        // In cycles of the clock: the shortest one, the longest one with each of the dividers, and what's in between
        let unit = 1_000_000_000 / u64::from(clock.frequency());
        for (asked, cycles) in [
            (0, 16),
            (1, 16),
            (16, 16),
            (23, 16),
            (25, 32),
            (255 * 16, 255 * 16),
            (255 * 16 + 9, 128 * 32),
            (2_000 * 16, 250 * 128),
            (300 * 128, 150 * 256),
            (1_000_000, 244 * 4096),
            (256 * 16_384 + 1, 256 * 16_384),
            (u64::MAX / unit, 256 * 16_384),
        ] {
            let period = Period::new(clock, CoreDuration::from_nanos(asked * unit + unit / 2));
            let nanos = period.period().as_nanos() as u64;
            assert!(
                nanos.abs_diff(cycles * unit) <= 1_000 + cycles,
                "{}: {}",
                asked,
                nanos
            );
        }
        let longest = Period::new(clock, CoreDuration::MAX);
        assert_eq!(
            longest,
            Period::new(clock, CoreDuration::from_secs(1_000_000))
        );

        // Above 0 is any value: the first one
        for millis in [1, 7, 60, 250] {
            let period = period(&clocks, millis);
            let expected_micros = period.period().as_micros() as u64;
            assert!(expected_micros.abs_diff(millis * 1000) <= millis * 1000 / 8);

            was_in_deep_sleep();
            let start = Instant::now();
            let value = unwrap!(csen.wait(&mut inputs, period, Wake::Above(0)).await);
            let micros = start.elapsed().as_micros();
            let has_slept = was_in_deep_sleep();
            info!(
                "{} us: {} us, slept: {}",
                expected_micros, micros, has_slept
            );
            assert!(is_same(value, expected));
            // The first one comes up to one cycle of the divided clock early. The measurements take 0.5 ms each, and the
            // registers of the clock need a few of its cycles
            assert!(micros > expected_micros * 3 / 4 && micros < expected_micros * 5 / 4 + 3_000);
            assert!(has_slept || millis == 1);
            assert!(!is_timer_on());
        }
    }

    /// Wait for a value above or below a threshold
    #[test]
    async fn wait_for_threshold(clocks: Clocks) {
        let p = steal();
        let (mut inputs, pins) = csen_inputs!(p);
        let mut csen = Csen::new(p.Csen, Irqs, &BONDED);
        let period = period(&clocks, 10);
        let untouched = unwrap!(csen.read_bonded(&mut inputs).await);
        let threshold = untouched + TOUCH / 4;

        for pin in pins {
            // Already there, on both sides of the threshold
            for (wake, is_there) in [
                (Wake::Above(threshold), false),
                (Wake::AtMost(threshold), true),
                (Wake::Above(untouched - TOUCH / 4), true),
                (Wake::AtMost(untouched - TOUCH / 4), false),
            ] {
                let wait = csen.wait(&mut inputs, period, wake);
                let result = with_timeout(Duration::from_millis(100), wait).await;
                assert_eq!(result.is_ok(), is_there, "{}", wake);
                if let Ok(value) = result {
                    assert!(is_same(unwrap!(value), untouched));
                }
            }

            // Touched, and released
            for (is_touched, wake) in [
                (true, Wake::Above(threshold)),
                (false, Wake::AtMost(threshold)),
            ] {
                was_in_deep_sleep();
                let start = Instant::now();
                let (value, _) = join(csen.wait(&mut inputs, period, wake), async {
                    Timer::after_millis(75).await;
                    assert!(is_timer_on());
                    assert!(blockers().is_empty());
                    touch(pin, is_touched);
                })
                .await;
                let (value, millis) = (unwrap!(value), start.elapsed().as_millis());
                info!("{}: {} after {} ms", wake, value, millis);
                assert_eq!(value > threshold, is_touched);
                assert!((75..=87).contains(&millis));
                assert!(was_in_deep_sleep());
            }
        }

        // No input would read like too much capacitance, which looks like a touch
        assert_eq!(csen.read_bonded(&mut []).await, Err(Error::NoInput));
        for wake in [Wake::Above(60_000), Wake::AtMost(60_000)] {
            let wait = csen.wait(&mut [], period, wake);
            let result = with_timeout(Duration::from_millis(100), wait).await;
            assert_eq!(result.ok(), Some(Err(Error::NoInput)), "{}", wake);
        }
    }

    /// Wait for a value which differs from the ones before
    #[test]
    async fn wait_for_change(clocks: Clocks) {
        let p = steal();
        let (mut inputs, pins) = csen_inputs!(p);
        let mut csen = Csen::new(p.Csen, Irqs, &BONDED);
        let period = period(&clocks, 5);
        let untouched = unwrap!(csen.read_bonded(&mut inputs).await);

        assert_eq!(Window::new(511), Some(Window::MAX));
        assert_eq!(Window::new(512), None);

        for weight in [Weight::W1, Weight::W4, Weight::W16, Weight::W64] {
            for window in [Window::MAX, unwrap!(Window::new(200))] {
                let wake = Wake::Change { window, weight };
                // Nothing happens
                let wait = csen.wait(&mut inputs, period, wake);
                assert!(with_timeout(Duration::from_millis(100), wait)
                    .await
                    .is_err());

                // In both directions
                for is_touched in [true, false] {
                    let before = unwrap!(csen.read_bonded(&mut inputs).await);
                    let start = Instant::now();
                    let (value, _) = join(csen.wait(&mut inputs, period, wake), async {
                        Timer::after_millis(52).await;
                        touch(pins[1], is_touched);
                    })
                    .await;
                    let (value, millis) = (unwrap!(value), start.elapsed().as_millis());
                    info!("{}, {}: {} after {} ms", weight, window, value, millis);
                    // A measurement during which the pin changes has a value in between, which can already be outside
                    // of the window
                    let limit = if window == Window::MAX { 511 } else { 200 };
                    match is_touched {
                        true => assert!(value > before + limit && value < before + 3 * TOUCH),
                        false => assert!(value < before - limit && value > untouched - limit),
                    }
                    assert!((52..=59).contains(&millis));
                }
                assert!(is_same(
                    unwrap!(csen.read_bonded(&mut inputs).await),
                    untouched
                ));
            }
        }
    }

    /// A clock which stops in EM2
    #[test]
    async fn high_frequency_clock(_clocks: Clocks) {
        let p = steal();
        let clocks = Cmu::new(p.Cmu)
            .with_lfb_clk(LfBClockSource::HfClkLe(HfClkLePrescaler::Div4))
            .freeze();
        let (mut inputs, pins) = csen_inputs!(p);
        let mut csen = Csen::new(p.Csen, Irqs, &BONDED);
        let untouched = unwrap!(csen.read_bonded(&mut inputs).await);

        let period = period(&clocks, 20);
        info!("{}", period);
        was_in_deep_sleep();
        let start = Instant::now();
        let wake = Wake::Above(untouched + TOUCH / 4);
        let (value, _) = join(csen.wait(&mut inputs, period, wake), async {
            Timer::after_millis(70).await;
            assert!(blockers().eq([Blocker::Csen]));
            touch(pins[0], true);
        })
        .await;
        let millis = start.elapsed().as_millis();
        info!("{} after {} ms", value, millis);
        assert!(unwrap!(value) > untouched + TOUCH / 4);
        assert!((70..=92).contains(&millis));
        assert!(!was_in_deep_sleep());
        assert!(blockers().is_empty());

        // The measurements themselves don't need it
        csen.set_config(&SLOW);
        unwrap!(csen.scan(&mut inputs).await);
        assert!(was_in_deep_sleep());
    }
}
