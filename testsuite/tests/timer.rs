//! Timer tests: configuration of the channels, and PWM with all the timers
//!
//! The delays are tested in `clocks.rs`.

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    TIMER0 => efm32_s1_hal::timer::InterruptHandler<efm32_s1_hal::peripherals::Timer0>;
    TIMER1 => efm32_s1_hal::timer::InterruptHandler<efm32_s1_hal::peripherals::Timer1>;
    // LeTimer0 is the embassy time driver if the `efemb` feature is enabled
    #[cfg(not(feature = "efemb"))]
    LETIMER0 => efm32_s1_hal::timer_le::InterruptHandler<efm32_s1_hal::peripherals::LeTimer0>;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use cortex_m::{asm, peripheral::DWT};
    use defmt::{assert, assert_eq, unwrap};
    use efm32_s1_hal::{
        cmu::Cmu,
        timer::{
            pwm::{Pwm, PwmCounter},
            CcConfig, CcCtrlMode, Config, FrequencyError, Interrupt, Timer, TimerInstance,
        },
        Peripherals,
    };
    use embedded_hal::pwm::SetDutyCycle;
    use testsuite::{
        peri,
        pin::{check_released, is_high},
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
        const SAMPLES: u32 = 4_000;

        let max = pwm.max_duty_cycle();
        for duty in [0, max / 4, max / 2, max - max / 4, max] {
            unwrap!(pwm.set_duty_cycle(duty).ok());
            // The new duty cycle starts with the next period
            asm::delay(3 * period_cycles);

            let mut high = [0; N];
            for _ in 0..SAMPLES {
                asm::delay(period_cycles / 97);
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
                let pwm = unwrap!(Pwm::new(peri!($p, $timer).reborrow(), &clocks, FREQUENCY));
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
        fn is_running<T: TimerInstance>(_counter: &PwmCounter<T>) -> bool {
            T::REGS.status().read().running()
        }

        let clocks = Cmu::new(p.Cmu).freeze();
        let period = clocks.hf_core_clk() / FREQUENCY;
        let pwm = unwrap!(Pwm::new(peri!(p, TIMER_3CH), &clocks, FREQUENCY));
        let is_high = is_high(&peri!(p, TIMER_3CH_CC1));
        assert!(!is_running(&pwm.counter));

        // SAFETY: only used after the output on this pin is dropped
        let first_pin = unsafe { peri!(p, TIMER_3CH_CC0).clone_unchecked() };

        // The outputs have the same type, whatever their channel
        let [mut first, mut second] = [
            pwm.channels.ch0.into_output(peri!(p, TIMER_3CH_CC0)),
            pwm.channels
                .ch1
                .into_output(peri!(p, TIMER_3CH_CC1).reborrow()),
        ];
        assert!(is_running(&pwm.counter));

        unwrap!(first.set_duty_cycle_fully_on().ok());
        drop(first);
        assert!(is_running(&pwm.counter));
        check_pwm("TIMER_3CH_CC1", &mut second, [&is_high], period);
        check_released(first_pin);

        drop(second);
        assert!(!is_running(&pwm.counter));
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

    /// The frequency is the requested one with all kinds of prescalers, and changing it keeps the duty cycles
    #[test]
    #[timeout(10)]
    fn pwm_frequency(p: Peripherals) {
        /// Uncertainty of the measured times, in core clock cycles
        const TOLERANCE: u32 = 40;

        let clocks = Cmu::new(p.Cmu).freeze();
        let clock = clocks.hf_core_clk();
        let mut pwm = unwrap!(Pwm::new(peri!(p, TIMER_3CH), &clocks, FREQUENCY));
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

            let (period, high) = measure(&quarter_is_high, periods);
            let expected = clock / frequency;
            assert!(
                period.abs_diff(expected) <= expected / 500 + TOLERANCE,
                "{} Hz: period of {} cycles, not {}",
                frequency,
                period,
                expected
            );
            assert!(
                high.abs_diff(expected / 4) <= expected / 500 + TOLERANCE,
                "{} Hz: high for {} of {} cycles",
                frequency,
                high,
                expected
            );

            assert_eq!(quarter.max_duty_cycle(), full.max_duty_cycle());
            for _ in 0..1_000 {
                assert!(full_is_high(), "{} Hz: low at 100 %", frequency);
            }
        }
    }

    #[test]
    #[timeout(5)]
    fn pwm_frequency_limits(mut p: Peripherals) {
        let clocks = Cmu::new(p.Cmu).freeze();
        let clock = clocks.hf_per_clk();

        for frequency in [0, clock / 2 + 1, clock, u32::MAX] {
            let pwm = Pwm::new(peri!(p, TIMER_3CH).reborrow(), &clocks, frequency);
            assert_eq!(pwm.err(), Some(FrequencyError), "{} Hz", frequency);
        }

        // A period of two ticks is the shortest one. An error changes nothing.
        let mut pwm = unwrap!(Pwm::new(peri!(p, TIMER_3CH), &clocks, clock / 2));
        assert_eq!(pwm.counter.set_frequency(0), Err(FrequencyError));
        assert_eq!(pwm.counter.frequency(), clock / 2);
        unwrap!(pwm.counter.set_frequency(1));
        assert_eq!(pwm.counter.frequency(), 1);
    }

    /// Top value of the timers in the tests of their configuration
    const TOP: u16 = 999;

    /// Run the timer for a few periods, and return which channels had a compare match
    fn compare_matches<T: TimerInstance>(mut timer: Timer<'_, T>) -> [bool; 4] {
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
            let compare = CcConfig {
                mode: CcCtrlMode::Outputcompare,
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

    /// Both outputs of LETIMER0 have the same duty cycle, which stays the same if the frequency changes
    #[cfg(not(feature = "efemb"))]
    #[test]
    #[timeout(10)]
    fn letimer_pwm(mut p: Peripherals) {
        use efm32_s1_hal::{cmu::LfClockSource, timer_le::pwm::LePwm};

        let clocks = Cmu::new(p.Cmu).with_lfa_clk(LfClockSource::LfRco).freeze();
        let is_high0 = is_high(&peri!(p, LETIMER_OUT0));
        let is_high1 = is_high(&peri!(p, LETIMER_OUT1));
        let is_high: [&dyn Fn() -> bool; 2] = [&is_high0, &is_high1];
        let mut pwm = unwrap!(LePwm::new(p.LeTimer0, &clocks, 500))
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
                let (period, high) = measure(is_high, periods);
                assert!(
                    period.abs_diff(expected) <= expected / 20,
                    "{} Hz: period of {} cycles, not {}",
                    frequency,
                    period,
                    expected
                );
                assert!(
                    high.abs_diff(expected / 4) <= expected / 20,
                    "{} Hz: high for {} of {} cycles",
                    frequency,
                    high,
                    expected
                );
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
        use efm32_s1_hal::{cmu::LfClockSource, timer_le::pwm::LePwm};

        // The clock is off
        let cmu = unsafe { p.Cmu.clone_unchecked() };
        let pwm = LePwm::new(p.LeTimer0.reborrow(), &Cmu::new(cmu).freeze(), 100);
        assert_eq!(pwm.err(), Some(FrequencyError));

        let clocks = Cmu::new(p.Cmu).with_lfa_clk(LfClockSource::LfRco).freeze();
        for frequency in [0, 16_385, 32_768, u32::MAX] {
            let pwm = LePwm::new(p.LeTimer0.reborrow(), &clocks, frequency);
            assert_eq!(pwm.err(), Some(FrequencyError), "{} Hz", frequency);
        }

        let mut pwm = unwrap!(LePwm::new(p.LeTimer0, &clocks, 16_384));
        assert_eq!(pwm.set_frequency(0), Err(FrequencyError));
        assert_eq!(pwm.frequency(), 16_384);
        unwrap!(pwm.set_frequency(1));
        assert_eq!(pwm.frequency(), 1);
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

        let _clocks = Cmu::new(p.Cmu).with_lfa_clk(LfClockSource::LfRco).freeze();
        let mut timer = LeTimer::new(p.LeTimer0, Irqs, &timer_le::Config::default());

        timer.enable_interrupt(Interrupt::Comp0);
        timer.enable_interrupt(Interrupt::Rep1);
        let both = Interrupts::new(Interrupt::Comp0).with_flag(Interrupt::Rep1);
        assert_eq!(timer.enabled_interrupts(), both);
        timer.disable_interrupt(Interrupt::Comp0);
        assert_eq!(timer.enabled_interrupts(), Interrupts::new(Interrupt::Rep1));
        timer.disable_interrupt(Interrupt::Rep1);
        assert_eq!(timer.enabled_interrupts(), Interrupts::default());
    }
}
