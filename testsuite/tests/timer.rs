//! Timer tests: configuration of the channels, and PWM with all the timers
//!
//! The delays are tested in `clocks.rs`.

#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, Ordering};
use efm32_s1_hal::{interrupt::typelevel, pac};

/// How often the interrupt handler of TIMER0 has run
static TIMER0_CALLS: AtomicU32 = AtomicU32::new(0);

/// Counts the calls, and gives up after too many, so that the test can still fail
struct CountCalls;

impl typelevel::Handler<typelevel::TIMER0> for CountCalls {
    unsafe fn on_interrupt() {
        if TIMER0_CALLS.fetch_add(1, Ordering::Relaxed) > 10_000 {
            cortex_m::peripheral::NVIC::mask(pac::Interrupt::TIMER0);
        }
    }
}

efm32_s1_hal::bind_interrupts!(struct Irqs {
    TIMER0 => CountCalls, efm32_s1_hal::timer::InterruptHandler<efm32_s1_hal::peripherals::Timer0>;
    TIMER1 => efm32_s1_hal::timer::InterruptHandler<efm32_s1_hal::peripherals::Timer1>;
    // LeTimer0 is the embassy time driver if the `efemb` feature is enabled
    #[cfg(not(feature = "efemb"))]
    LETIMER0 => efm32_s1_hal::timer_le::InterruptHandler<efm32_s1_hal::peripherals::LeTimer0>;
});

#[embedded_test::tests]
mod tests {
    use crate::{Irqs, TIMER0_CALLS};
    use core::sync::atomic::Ordering;
    use cortex_m::{asm, peripheral::DWT};
    use defmt::{assert, assert_eq, unwrap};
    use efm32_s1_hal::{
        cmu::Cmu,
        gpio::{Level, Pull},
        timer::{
            pwm::{Prescaler, Pwm, Ticks},
            CaptureEdge, CaptureEvent, ChannelConfig, ChannelMode, ClockSource, Config,
            FrequencyError, Instance, Interrupt, Interrupts, Mode, Timer,
        },
        Peripherals,
    };
    use embedded_hal::pwm::SetDutyCycle;
    use testsuite::{
        chip::TIMER_3CH_REGS,
        peri,
        pin::{check_released, is_high, settle, PinId},
    };

    /// PWM frequency of the tests which don't measure it, in Hz
    const FREQUENCY: u32 = 20_000;

    #[init]
    fn init() -> Peripherals {
        testsuite::enable_cycle_counter();
        testsuite::init()
    }

    /// The levels of the pins follow the duty cycle. They are sampled during at least 40 periods.
    fn check_pwm<const N: usize>(
        name: &str,
        pwm: &mut impl SetDutyCycle,
        is_high: [&dyn Fn() -> bool; N],
        period_cycles: u32,
    ) {
        const SAMPLES: u32 = 500;
        // This fraction of the period spreads the samples evenly over it. The time between them must not depend on the
        // speed of the loop, which could always hit the same few moments of the period.
        let step = (u64::from(period_cycles) * 1_000 / 10_618) as u32;

        let max = pwm.max_duty_cycle();
        for duty in [0, max / 4, max / 2, max - max / 4, max] {
            unwrap!(pwm.set_duty_cycle(duty).ok());
            // The new duty cycle starts with the next period
            asm::delay(3 * period_cycles);

            let mut high = [0; N];
            let start = DWT::cycle_count();
            for n in 0..SAMPLES {
                while DWT::cycle_count().wrapping_sub(start) < n * step {}
                for (high, is_high) in high.iter_mut().zip(is_high) {
                    *high += u32::from(is_high());
                }
            }

            let expected = SAMPLES * u32::from(duty) / u32::from(max);
            // Constant levels are exact
            let tolerance = if duty == 0 || duty == max {
                0
            } else {
                SAMPLES / 40
            };
            for (n, high) in high.into_iter().enumerate() {
                assert!(
                    high.abs_diff(expected) <= tolerance,
                    "{} pin {}, duty {}/{}: high in {} of {} samples",
                    name,
                    n,
                    duty,
                    max,
                    high,
                    SAMPLES
                );
            }
        }
    }

    /// Check the PWM of the given channels, each on its own pin, which is released at the end
    macro_rules! check_channels {
        ($p:ident, $timer:ident: $($channel:ident $pin:ident),+) => {
            let clocks = Cmu::new($p.Cmu).freeze();
            let period = clocks.hf_core_clk() / FREQUENCY;
            $({
                let pwm = unwrap!(Pwm::new_with_frequency(peri!($p, $timer).reborrow(), &clocks, FREQUENCY));
                let pin = peri!($p, $pin).reborrow();
                let is_high = is_high(&pin);
                let mut output = pwm.channels.$channel.into_output(pin);
                check_pwm(stringify!($pin), &mut output, [&is_high], period);
                drop(output);
                check_released(peri!($p, $pin).reborrow());
            })+
        };
    }

    #[test]
    #[timeout(5)]
    fn pwm_3_channels(mut p: Peripherals) {
        check_channels!(p, TIMER_3CH: ch0 TIMER_3CH_CC0, ch1 TIMER_3CH_CC1, ch2 TIMER_3CH_CC2);
    }

    #[test]
    #[timeout(5)]
    fn pwm_4_channels(mut p: Peripherals) {
        check_channels!(p, TIMER_4CH: ch0 TIMER_4CH_CC0, ch1 TIMER_4CH_CC1, ch2 TIMER_4CH_CC2,
            ch3 TIMER_4CH_CC3);
    }

    /// Dropping an output doesn't change the other ones, and dropping the last one stops the timer
    #[test]
    #[timeout(5)]
    fn pwm_drop(mut p: Peripherals) {
        let is_running = || TIMER_3CH_REGS.status().read().running();

        let clocks = Cmu::new(p.Cmu).freeze();
        let period = clocks.hf_core_clk() / FREQUENCY;
        let pwm = unwrap!(Pwm::new_with_frequency(
            peri!(p, TIMER_3CH),
            &clocks,
            FREQUENCY
        ));
        let is_high = is_high(&peri!(p, TIMER_3CH_CC1));
        assert!(!is_running());

        // SAFETY: only used after the output on this pin is dropped
        let first_pin = unsafe { peri!(p, TIMER_3CH_CC0).clone_unchecked() };

        // The outputs have the same type, whatever their channel
        let [mut first, mut second] = [
            pwm.channels.ch0.into_output(peri!(p, TIMER_3CH_CC0)),
            pwm.channels
                .ch1
                .into_output(peri!(p, TIMER_3CH_CC1).reborrow()),
        ];
        assert!(is_running());

        unwrap!(first.set_duty_cycle_fully_on().ok());
        drop(first);
        assert!(is_running());
        check_pwm("TIMER_3CH_CC1", &mut second, [&is_high], period);
        check_released(first_pin);

        drop(second);
        assert!(!is_running());
        check_released(peri!(p, TIMER_3CH_CC1));
    }

    /// Measure the period and the pulse length of a PWM, both in core clock cycles
    fn measure(is_high: impl Fn() -> bool, periods: u32) -> (u32, u32) {
        let wait_for = |level| {
            while is_high() != level {}
            DWT::cycle_count()
        };

        // Skip the periods which started before the last change
        for _ in 0..3 {
            wait_for(false);
            wait_for(true);
        }
        wait_for(false);
        let start = wait_for(true);
        let mut end = start;
        let mut high = 0;
        for _ in 0..periods {
            high += wait_for(false).wrapping_sub(end);
            end = wait_for(true);
        }
        (end.wrapping_sub(start) / periods, high / periods)
    }

    /// Check the period of a PWM with a duty cycle of 25 %, in core clock cycles
    fn check_period(is_high: impl Fn() -> bool, periods: u32, expected: u32, tolerance: u32) {
        let (period, high) = measure(is_high, periods);
        assert!(
            period.abs_diff(expected) <= tolerance && high.abs_diff(expected / 4) <= tolerance,
            "high for {} of {} cycles, not {} of {}",
            high,
            period,
            expected / 4,
            expected
        );
    }

    /// Uncertainty of the times measured by [`check_period`], in core clock cycles
    const TOLERANCE: u32 = 40;

    /// The frequency is the requested one with all kinds of prescalers, and changing it keeps the duty cycles
    #[test]
    #[timeout(10)]
    fn pwm_frequency(p: Peripherals) {
        let clocks = Cmu::new(p.Cmu).freeze();
        let clock = clocks.hf_core_clk();
        let mut pwm = unwrap!(Pwm::new_with_frequency(
            peri!(p, TIMER_3CH),
            &clocks,
            FREQUENCY
        ));
        let quarter_is_high = is_high(&peri!(p, TIMER_3CH_CC0));
        let full_is_high = is_high(&peri!(p, TIMER_3CH_CC1));
        let mut quarter = pwm.channels.ch0.into_output(peri!(p, TIMER_3CH_CC0));
        let mut full = pwm.channels.ch1.into_output(peri!(p, TIMER_3CH_CC1));
        unwrap!(quarter.set_duty_cycle_percent(25).ok());
        unwrap!(full.set_duty_cycle_fully_on().ok());

        for (frequency, periods) in [
            (FREQUENCY, 100),
            (1_000, 20),
            (5, 1),
            (50_000, 100),
            (300, 5),
            (3_000, 20),
        ] {
            unwrap!(pwm.counter.set_frequency(frequency));
            assert!(pwm.counter.frequency().abs_diff(frequency) <= frequency / 500);

            let expected = clock / frequency;
            check_period(
                &quarter_is_high,
                periods,
                expected,
                expected / 500 + TOLERANCE,
            );

            assert_eq!(quarter.max_duty_cycle(), full.max_duty_cycle());
            for _ in 0..1_000 {
                assert!(full_is_high(), "{} Hz: low at 100 %", frequency);
            }
        }
    }

    /// The user can also choose the prescaler and the period, which is the resolution of the duty cycles
    #[test]
    #[timeout(5)]
    fn pwm_period(p: Peripherals) {
        let clocks = Cmu::new(p.Cmu).freeze();
        const PERIOD: Ticks = match Ticks::new(1_000) {
            Ok(period) => period,
            Err(_) => panic!(),
        };
        let mut pwm = Pwm::new(peri!(p, TIMER_3CH), &clocks, Prescaler::Div4, PERIOD);
        let is_high = is_high(&peri!(p, TIMER_3CH_CC0));
        let mut output = pwm.channels.ch0.into_output(peri!(p, TIMER_3CH_CC0));
        assert_eq!(output.max_duty_cycle(), 1_000);
        unwrap!(output.set_duty_cycle(250).ok());
        check_period(&is_high, 20, 4 * 1_000, TOLERANCE);

        for (prescaler, divider, ticks) in [
            (Prescaler::Div16, 16, 256),
            (Prescaler::Div1, 1, 65_535),
            (Prescaler::Div1024, 1_024, 8),
        ] {
            assert_eq!(u32::from(prescaler.divider()), divider);
            pwm.counter
                .set_period(prescaler, unwrap!(Ticks::new(ticks)));
            assert_eq!(u32::from(output.max_duty_cycle()), ticks);
            let expected = divider * ticks;
            assert_eq!(
                pwm.counter.frequency(),
                (clocks.hf_per_clk() + expected / 2) / expected
            );
            check_period(&is_high, 20, expected, TOLERANCE);
        }

        // The longest period still allows a duty cycle of 100 %
        pwm.counter.set_period(Prescaler::Div1, Ticks::MAX);
        unwrap!(output.set_duty_cycle_fully_on().ok());
        asm::delay(3 * 65_536);
        let start = DWT::cycle_count();
        while DWT::cycle_count().wrapping_sub(start) < 3 * 65_536 {
            assert!(is_high());
        }
    }

    #[test]
    #[timeout(5)]
    fn pwm_ticks_limits(_p: Peripherals) {
        for ticks in [0, 1, 65_536, 65_536 + 256, u32::MAX] {
            assert_eq!(Ticks::new(ticks), Err(FrequencyError), "{} ticks", ticks);
        }
        assert_eq!(Ticks::new(2), Ok(Ticks::MIN));
        assert_eq!(Ticks::new(65_535), Ok(Ticks::MAX));
        assert_eq!(unwrap!(Ticks::new(256)).get(), 256);
    }

    #[test]
    #[timeout(5)]
    fn pwm_frequency_limits(mut p: Peripherals) {
        let clocks = Cmu::new(p.Cmu).freeze();
        let clock = clocks.hf_per_clk();

        for frequency in [0, clock / 2 + 1, clock, u32::MAX] {
            let pwm = Pwm::new_with_frequency(peri!(p, TIMER_3CH).reborrow(), &clocks, frequency);
            assert_eq!(pwm.err(), Some(FrequencyError), "{} Hz", frequency);
        }

        // A period of two ticks is the shortest one. An error changes nothing.
        let mut pwm = unwrap!(Pwm::new_with_frequency(
            peri!(p, TIMER_3CH),
            &clocks,
            clock / 2
        ));
        assert_eq!(pwm.counter.set_frequency(0), Err(FrequencyError));
        assert_eq!(pwm.counter.frequency(), clock / 2);
        unwrap!(pwm.counter.set_frequency(1));
        assert_eq!(pwm.counter.frequency(), 1);
    }

    /// Top value of the timers in the tests of their configuration
    const TOP: u16 = 999;

    /// Run the timer for a few periods, and return which channels had a compare match
    fn compare_matches<T: Instance>(mut timer: Timer<'_, T>) -> [bool; 4] {
        timer.start();
        asm::delay(4 * u32::from(TOP));
        [
            Interrupt::Cc0,
            Interrupt::Cc1,
            Interrupt::Cc2,
            Interrupt::Cc3,
        ]
        .map(|flag| timer.get_interrupt(flag))
    }

    /// Configure each of the given channels, which must not turn on the others. A new driver turns them off again.
    macro_rules! check_config {
        ($p:ident, $timer:ident: $($channel:ident $n:literal),+) => {
            let config = Config {
                top: TOP,
                ..Default::default()
            };
            let compare = ChannelConfig {
                mode: ChannelMode::Compare,
                ..Default::default()
            };
            $({
                let mut timer = Timer::new(peri!($p, $timer).reborrow(), Irqs, &config);
                timer.channels.$channel.set_config(&compare);
                let expected = core::array::from_fn(|i| i == $n);
                assert_eq!(compare_matches(timer), expected, "{}", stringify!($channel));

                let timer = Timer::new(peri!($p, $timer).reborrow(), Irqs, &config);
                assert_eq!(compare_matches(timer), [false; 4], "{}", stringify!($channel));
            })+
        };
    }

    #[test]
    #[timeout(5)]
    fn channel_config(mut p: Peripherals) {
        check_config!(p, TIMER_3CH: ch0 0, ch1 1, ch2 2);
        check_config!(p, TIMER_4CH: ch0 0, ch1 1, ch2 2, ch3 3);
    }

    /// A compare value above the top value never matches
    #[test]
    #[timeout(5)]
    fn compare_value(mut p: Peripherals) {
        for (value, matches) in [(TOP / 2, true), (TOP, true), (TOP + 1, false)] {
            let config = Config {
                top: TOP,
                ..Default::default()
            };
            let mut timer = Timer::new(peri!(p, TIMER_3CH).reborrow(), Irqs, &config);
            timer.channels.ch1.set_config(&ChannelConfig {
                mode: ChannelMode::Compare,
                ..Default::default()
            });
            timer.channels.ch1.set_compare(value);
            assert_eq!(timer.channels.ch1.compare(), value);
            assert_eq!(compare_matches(timer), [false, matches, false, false]);
        }
    }

    /// A timer gets another configuration, and counts with it after the next start. It has the interrupts of the new
    /// configuration alone, and its channels stay as they are.
    #[test]
    #[timeout(5)]
    fn set_config(mut p: Peripherals) {
        use efm32_s1_hal::emu::{blockers, Blocker};

        /// Whether a timer is all that keeps the chip in EM1
        fn is_timer_awake() -> bool {
            let mut all = blockers();
            matches!(all.next(), Some(Blocker::Timer(_))) && all.next().is_none()
        }

        // Other timers can start this one, so it needs its clock all the time
        let first = Config {
            synchronized: true,
            top: TOP,
            interrupts: Interrupts::new(Interrupt::Overflow),
            ..Default::default()
        };
        let mut timer = Timer::new(peri!(p, TIMER_3CH).reborrow(), Irqs, &first);
        timer.channels.ch1.set_config(&ChannelConfig {
            mode: ChannelMode::Compare,
            ..Default::default()
        });
        timer.channels.ch1.set_compare(TOP / 2);
        assert!(is_timer_awake());
        timer.start();
        asm::delay(4 * u32::from(TOP));
        assert!(TIMER0_CALLS.load(Ordering::Relaxed) > 0);
        assert!(timer.get_interrupt(Interrupt::Cc1));

        // Slower, once from another value up to another top value, and without interrupts
        let second = Config {
            one_shot: true,
            prescaler: efm32_s1_hal::timer::Prescaler::Div8,
            count: 100,
            top: 2 * TOP,
            ..Default::default()
        };
        // An overflow of the running timer is pending when its configuration changes
        critical_section::with(|_| {
            asm::delay(2 * u32::from(TOP));
            TIMER0_CALLS.store(0, Ordering::Relaxed);
            timer.set_config(&second);
        });
        assert!(!timer.is_running());
        assert!(blockers().is_empty());
        assert_eq!(timer.count(), second.count);
        assert_eq!(timer.enabled_interrupts(), Interrupts::default());
        assert!(!timer.get_interrupt(Interrupt::Overflow));
        assert!(!timer.get_interrupt(Interrupt::Cc1));
        assert_eq!(timer.channels.ch1.compare(), TOP / 2);

        timer.start();
        let before = (timer.count(), DWT::cycle_count());
        asm::delay(4_000);
        let after = (timer.count(), DWT::cycle_count());
        assert!(is_timer_awake());
        // It has just started
        assert!(
            (second.count..second.count + 20).contains(&before.0),
            "{}",
            before.0
        );
        // One tick for each 8 cycles. The two counters aren't read at the same moment.
        let (ticks, cycles) = (after.0 - before.0, after.1.wrapping_sub(before.1));
        assert!(
            u32::from(ticks).abs_diff(cycles / 8) <= 2,
            "{} ticks in {} cycles",
            ticks,
            cycles
        );

        // The rest of its only period, in which the channel still compares
        asm::delay(8 * u32::from(second.top));
        assert!(!timer.is_running());
        assert!(timer.get_interrupt(Interrupt::Overflow));
        assert!(timer.get_interrupt(Interrupt::Cc1));
        assert_eq!(TIMER0_CALLS.load(Ordering::Relaxed), 0);

        // Back to the first configuration
        let mut timer = timer.with_config(&first);
        assert!(!timer.is_running());
        assert!(is_timer_awake());
        assert_eq!(timer.count(), 0);
        assert_eq!(timer.enabled_interrupts(), first.interrupts);
        assert!(!timer.get_interrupt(Interrupt::Overflow));
        timer.start();
        asm::delay(4 * u32::from(TOP));
        assert!(TIMER0_CALLS.load(Ordering::Relaxed) > 0);
        assert!(timer.count() <= TOP);

        drop(timer);
        assert!(blockers().is_empty());
    }

    /// Capture the selected edges of an unconnected pin, which are created with its pull resistor
    macro_rules! check_capture {
        ($p:ident, $timer:ident: $($channel:ident $flag:ident $pin:ident),+) => {
            $({
                let line = PinId::of(&peri!($p, $pin));
                let mut timer =
                    Timer::new(peri!($p, $timer).reborrow(), Irqs, &Config::default());
                timer.channels.$channel.set_input_pin(peri!($p, $pin).reborrow(), Pull::Down);
                timer.start();
                settle();

                for (capture_edge, capture_event, rising, falling) in [
                    (CaptureEdge::Rising, CaptureEvent::EveryEdge, true, false),
                    (CaptureEdge::Falling, CaptureEvent::EveryEdge, false, true),
                    (CaptureEdge::Both, CaptureEvent::EveryEdge, true, true),
                    (CaptureEdge::Both, CaptureEvent::Rising, true, false),
                    (CaptureEdge::Both, CaptureEvent::Falling, false, true),
                ] {
                    timer.channels.$channel.set_config(&ChannelConfig {
                        mode: ChannelMode::Capture,
                        capture_edge,
                        capture_event,
                        ..Default::default()
                    });
                    for (level, expected) in [(Level::High, rising), (Level::Low, falling)] {
                        timer.clear_interrupt(Interrupt::$flag);
                        let before = timer.count();
                        line.pull(level);
                        settle();
                        let elapsed = timer.count().wrapping_sub(before);
                        assert_eq!(
                            timer.get_interrupt(Interrupt::$flag),
                            expected,
                            "{} {} {}: {}",
                            stringify!($channel),
                            capture_edge,
                            capture_event,
                            level
                        );
                        if expected && capture_event == CaptureEvent::EveryEdge {
                            let captured = timer.channels.$channel.capture().wrapping_sub(before);
                            assert!(captured <= elapsed, "{} of {}", captured, elapsed);
                        }
                    }
                }

                drop(timer);
                assert_eq!(line.mode(), 0);
                check_released(peri!($p, $pin).reborrow());
            })+
        };
    }

    #[test]
    #[timeout(5)]
    fn capture_pin(mut p: Peripherals) {
        check_capture!(p, TIMER_3CH: ch0 Cc0 TIMER_3CH_CC0, ch1 Cc1 TIMER_3CH_CC1);
        check_capture!(p, TIMER_4CH: ch2 Cc2 TIMER_4CH_CC2, ch3 Cc3 TIMER_4CH_CC3);
    }

    /// The clocks of a timer other than the one of the chip: the edges at the input of its channel 1, and the overflows
    /// of the timer before it
    #[test]
    #[timeout(5)]
    fn clock_sources(mut p: Peripherals) {
        let pin = PinId::of(&peri!(p, TIMER_4CH_CC1));
        for (edge, per_pulse) in [
            (CaptureEdge::Rising, 1),
            (CaptureEdge::Falling, 1),
            (CaptureEdge::Both, 2),
        ] {
            let mut timer = Timer::new(
                peri!(p, TIMER_4CH).reborrow(),
                Irqs,
                &Config {
                    clock: ClockSource::Channel1,
                    ..Default::default()
                },
            );
            timer.channels.ch1.set_config(&ChannelConfig {
                capture_edge: edge,
                ..Default::default()
            });
            let input = peri!(p, TIMER_4CH_CC1).reborrow();
            timer.channels.ch1.set_input_pin(input, Pull::Down);
            settle();
            timer.start();
            for pulse in 1..=5 {
                pin.pull(Level::High);
                settle();
                pin.pull(Level::Low);
                settle();
                assert_eq!(timer.count(), pulse * per_pulse, "{}", edge);
            }
        }

        const TOP: u16 = 9_999;
        let mut first = Timer::new(
            peri!(p, TIMER_3CH).reborrow(),
            Irqs,
            &Config {
                top: TOP,
                interrupts: Interrupts::new(Interrupt::Overflow),
                ..Default::default()
            },
        );
        let mut second = Timer::new(
            peri!(p, TIMER_4CH).reborrow(),
            Irqs,
            &Config {
                clock: ClockSource::PreviousTimer,
                ..Default::default()
            },
        );
        TIMER0_CALLS.store(0, Ordering::Relaxed);
        second.start();
        first.start();
        // At least this long
        asm::delay(10 * u32::from(TOP) + u32::from(TOP) / 2);
        first.stop();
        // Its last interrupt
        asm::delay(1_000);
        let overflows = TIMER0_CALLS.load(Ordering::Relaxed);
        assert!((10..100).contains(&overflows), "{}", overflows);
        assert_eq!(u32::from(second.count()), overflows);
    }

    /// Both outputs of LETIMER0 have the same duty cycle, which stays the same if the frequency changes
    #[cfg(not(feature = "efemb"))]
    #[test]
    #[timeout(10)]
    fn letimer_pwm(mut p: Peripherals) {
        use efm32_s1_hal::{cmu::LfClockSource, timer_le};

        let clocks = Cmu::new(p.Cmu).with_lfa_clk(LfClockSource::LfRco).freeze();
        let is_high0 = is_high(&peri!(p, LETIMER_OUT0));
        let is_high1 = is_high(&peri!(p, LETIMER_OUT1));
        let is_high: [&dyn Fn() -> bool; 2] = [&is_high0, &is_high1];
        let lfa = unwrap!(clocks.lfa_clk());
        let mut pwm = unwrap!(timer_le::pwm::Pwm::new_with_frequency(p.LeTimer0, lfa, 500))
            .with_out0(peri!(p, LETIMER_OUT0).reborrow())
            .with_out1(peri!(p, LETIMER_OUT1).reborrow());
        check_pwm("LETIMER", &mut pwm, is_high, clocks.hf_core_clk() / 500);

        unwrap!(pwm.set_duty_cycle_percent(25).ok());
        for (frequency, periods) in [(100, 20), (4, 1), (1_000, 100)] {
            unwrap!(pwm.set_frequency(frequency));
            // The period is a whole number of ticks, and the oscillator isn't exact
            let expected = clocks.hf_core_clk() / pwm.frequency();
            assert!(pwm.frequency().abs_diff(frequency) <= frequency / 50);
            for is_high in is_high {
                check_period(is_high, periods, expected, expected / 20);
            }
        }

        // The resolution of the duty cycle is the period
        for (ticks, periods) in [(256, 20), (40, 100)] {
            pwm.set_period(unwrap!(Ticks::new(ticks)));
            assert_eq!(u32::from(pwm.max_duty_cycle()), ticks);
            let expected = clocks.hf_core_clk() / 32 * ticks / 1_024;
            for is_high in is_high {
                check_period(is_high, periods, expected, expected / 20);
            }
        }

        drop(pwm);
        check_released(peri!(p, LETIMER_OUT0));
        check_released(peri!(p, LETIMER_OUT1));
    }

    #[cfg(not(feature = "efemb"))]
    #[test]
    #[timeout(5)]
    fn letimer_pwm_frequency_limits(mut p: Peripherals) {
        use efm32_s1_hal::{cmu::LfClockSource, timer_le};

        let clocks = Cmu::new(p.Cmu).with_lfa_clk(LfClockSource::LfRco).freeze();
        let lfa = unwrap!(clocks.lfa_clk());
        for frequency in [0, 16_385, 32_768, u32::MAX] {
            let pwm = timer_le::pwm::Pwm::new_with_frequency(p.LeTimer0.reborrow(), lfa, frequency);
            assert_eq!(pwm.err(), Some(FrequencyError), "{} Hz", frequency);
        }

        let mut pwm = unwrap!(timer_le::pwm::Pwm::new_with_frequency(
            p.LeTimer0, lfa, 16_384
        ));
        assert_eq!(pwm.set_frequency(0), Err(FrequencyError));
        assert_eq!(pwm.frequency(), 16_384);
        unwrap!(pwm.set_frequency(1));
        assert_eq!(pwm.frequency(), 1);
    }

    /// A quadrature encoder which rests at the top value or at 0 doesn't raise the interrupt again and again (errata
    /// TIMER_E202)
    #[test]
    #[timeout(10)]
    fn quadrature_interrupts(mut p: Peripherals) {
        const TOP: u16 = 3;
        let both = Interrupts::new(Interrupt::Overflow).with_flag(Interrupt::Underflow);
        let pins = [
            PinId::of(&peri!(p, TIMER_3CH_CC0)),
            PinId::of(&peri!(p, TIMER_3CH_CC1)),
        ];
        let mut timer = Timer::new(
            peri!(p, TIMER_3CH).reborrow(),
            Irqs,
            &Config {
                mode: Mode::Quadrature,
                count: 1,
                top: TOP,
                interrupts: both,
                ..Default::default()
            },
        );
        let (cc0, cc1) = (peri!(p, TIMER_3CH_CC0), peri!(p, TIMER_3CH_CC1));
        timer.channels.ch0.set_input_pin(cc0, Pull::Down);
        timer.channels.ch1.set_input_pin(cc1, Pull::Down);
        settle();
        timer.start();
        assert!(timer.is_running());

        // One period of a quadrature signal: the level of each of the two pins changes in turn
        const STEPS: [(usize, Level); 4] = [
            (0, Level::High),
            (1, Level::High),
            (0, Level::Low),
            (1, Level::Low),
        ];
        let mut ends = 0;
        for (pin, level) in STEPS.into_iter().cycle().take(16) {
            pins[pin].pull(level);
            settle();
            let count = timer.count();
            let calls = TIMER0_CALLS.swap(0, Ordering::Relaxed);
            // One step for each period
            if count == TOP || count == 0 {
                ends += 1;
                // The handler has disabled the interrupt which it can't clear. It was already requested once more then
                assert!(calls <= 2, "{} interrupts at {}", calls, count);
                assert!(timer.enabled_interrupts() != both);
            } else {
                assert_eq!(calls, 0);
                // The flag is still set
                timer.clear_interrupts(both);
                timer.enable_interrupts(both);
                settle();
                assert_eq!(TIMER0_CALLS.load(Ordering::Relaxed), 0);
            }
        }
        assert!(ends >= 2);
    }

    /// A new driver doesn't get the interrupts of the one before it, nor the ones which were cleared
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn no_old_interrupts(mut p: Peripherals) {
        use embassy_futures::poll_once;

        // A few overflows while the pins settle, but with time between them for the program
        let config = || Config {
            prescaler: efm32_s1_hal::timer::Prescaler::Div64,
            top: 10,
            interrupts: Interrupts::new(Interrupt::Overflow),
            ..Default::default()
        };
        let overflow = || {
            settle();
            assert!(TIMER0_CALLS.swap(0, Ordering::Relaxed) > 0);
        };

        let mut timer = Timer::new(peri!(p, TIMER_3CH).reborrow(), Irqs, &config());
        timer.start();
        overflow();
        drop(timer);

        // This one isn't started yet
        let mut timer = Timer::new(peri!(p, TIMER_3CH).reborrow(), Irqs, &config());
        assert!(poll_once(timer.interrupt()).is_pending());

        timer.start();
        overflow();
        timer.stop();
        timer.clear_interrupt(Interrupt::Overflow);
        assert!(poll_once(timer.interrupt()).is_pending());

        timer.start();
        assert!(timer.interrupt().await.is_set(Interrupt::Overflow));
    }

    /// The drivers of LETIMER0 can't be created without its clock, and it's turned off when its driver is dropped
    #[cfg(not(feature = "efemb"))]
    #[test]
    #[timeout(5)]
    fn letimer_clock(mut p: Peripherals) {
        use efm32_s1_hal::{
            cmu::LfClockSource,
            pac::CMU,
            timer_le::{self, LeTimer},
        };

        let config = timer_le::Config::default();
        // SAFETY: this `Cmu` isn't used any more when the next one is created
        let clocks = Cmu::new(unsafe { p.Cmu.clone_unchecked() }).freeze();
        assert!(clocks.lfa_clk().is_none());

        let clocks = Cmu::new(p.Cmu).with_lfa_clk(LfClockSource::LfRco).freeze();
        let lfa = unwrap!(clocks.lfa_clk());
        assert_eq!(lfa.frequency(), 32_768);
        for _ in 0..2 {
            let mut timer = LeTimer::new(p.LeTimer0.reborrow(), Irqs, lfa, &config);
            timer.start();
            assert!(CMU.lfaclken0().read().letimer(0));
            drop(timer);
            assert!(!CMU.lfaclken0().read().letimer(0));
        }
    }

    /// Enabling or disabling an interrupt of LETIMER0 leaves the other ones alone
    #[cfg(not(feature = "efemb"))]
    #[test]
    #[timeout(5)]
    fn letimer_interrupts(p: Peripherals) {
        use efm32_s1_hal::{
            cmu::LfClockSource,
            timer_le::{self, Interrupt, Interrupts, LeTimer},
        };

        let clocks = Cmu::new(p.Cmu).with_lfa_clk(LfClockSource::LfRco).freeze();
        let config = timer_le::Config::default();
        let mut timer = LeTimer::new(p.LeTimer0, Irqs, unwrap!(clocks.lfa_clk()), &config);

        timer.enable_interrupt(Interrupt::Comp0);
        timer.enable_interrupt(Interrupt::Rep1);
        let both = Interrupts::new(Interrupt::Comp0).with_flag(Interrupt::Rep1);
        assert_eq!(timer.enabled_interrupts(), both);
        timer.disable_interrupt(Interrupt::Comp0);
        assert_eq!(timer.enabled_interrupts(), Interrupts::new(Interrupt::Rep1));
        timer.disable_interrupt(Interrupt::Rep1);
        assert_eq!(timer.enabled_interrupts(), Interrupts::default());
    }

    /// Each repeat mode stops LETIMER0 after another number of periods, given 2 (`REP0`) and 8 (`REP1`)
    #[cfg(not(feature = "efemb"))]
    #[test]
    #[timeout(5)]
    fn letimer_repeat_modes(mut p: Peripherals) {
        use efm32_s1_hal::{
            cmu::LfClockSource,
            timer_le::{self, LeTimer, RepeatMode},
        };

        let clocks = Cmu::new(p.Cmu).with_lfa_clk(LfClockSource::LfRco).freeze();
        let ms = clocks.hf_core_clk() / 1_000;
        // Whether the timer is still running after 1, 5, 9 and 20 periods
        for (repeat_mode, running) in [
            (RepeatMode::Free, [true, true, true, true]),
            (RepeatMode::OneShot, [true, false, false, false]),
            (RepeatMode::Buffered, [true, true, true, false]),
            (RepeatMode::Double, [true, true, false, false]),
        ] {
            let config = timer_le::Config {
                repeat_mode,
                comp0_top: true,
                comp0: 32,
                count: 32,
                rep0: 2,
                rep1: 8,
                ..Default::default()
            };
            let lfa = unwrap!(clocks.lfa_clk());
            let mut timer = LeTimer::new(p.LeTimer0.reborrow(), Irqs, lfa, &config);
            timer.start();
            let start = DWT::cycle_count();
            let measured = [1, 5, 9, 20].map(|periods| {
                while DWT::cycle_count().wrapping_sub(start) < periods * ms {}
                timer.is_running()
            });
            assert_eq!(measured, running, "{}", repeat_mode);
        }
    }
}
