//! Timer tests: configuration and PWM of all the channels, and PWM of LETIMER0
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
    use defmt::{assert, assert_eq, unwrap};
    use efm32_s1_hal::{
        timer::{CcConfig, CcCtrlMode, Config, Interrupt, Timer, TimerInstance},
        Peripherals,
    };
    use embedded_hal::pwm::SetDutyCycle;
    use testsuite::{
        peri,
        pin::{check_released, is_high},
    };

    /// Top value of the timers, for a PWM period of 1000 peripheral clock cycles
    const TOP: u16 = 999;

    #[init]
    fn init() -> Peripherals {
        testsuite::init()
    }

    /// The level of the pin follows the duty cycle
    fn check_pwm(name: &str, mut pwm: impl SetDutyCycle, is_high: impl Fn() -> bool) {
        const SAMPLES: u32 = 20_000;

        let max = pwm.max_duty_cycle();
        assert_eq!(max, TOP + 1);
        for duty in [0, max / 4, max / 2, max] {
            unwrap!(pwm.set_duty_cycle(duty).ok());
            // The new duty cycle starts with the next period
            cortex_m::asm::delay(4 * TOP as u32);

            let high = (0..SAMPLES).filter(|_| is_high()).count() as u32;
            let expected = SAMPLES * duty as u32 / max as u32;
            // Constant levels are exact
            let tolerance = match duty {
                0 => 0,
                _ if duty == max => 0,
                _ => SAMPLES / 50,
            };
            assert!(
                high.abs_diff(expected) <= tolerance,
                "{}, duty {}/{}: high in {} of {} samples",
                name,
                duty,
                max,
                high,
                SAMPLES
            );
        }
    }

    /// Check the PWM of the given channels, each on its own pin, which is released at the end
    macro_rules! check_channels {
        ($p:ident, $timer:ident: $($channel:ident $pin:ident),+) => {
            let config = Config {
                top: TOP,
                ..Default::default()
            };
            $({
                let mut timer = Timer::new(peri!($p, $timer).reborrow(), Irqs, &config);
                timer.start();
                let pin = peri!($p, $pin).reborrow();
                let is_high = is_high(&pin);
                check_pwm(stringify!($pin), timer.channels.$channel.into_pwm(pin), is_high);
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

    /// Dropping the PWM of a channel doesn't stop the one of another channel
    #[test]
    #[timeout(5)]
    fn pwm_drop_one(mut p: Peripherals) {
        let config = Config {
            top: TOP,
            ..Default::default()
        };
        let mut timer = Timer::new(peri!(p, TIMER_3CH), Irqs, &config);
        timer.start();
        let is_high = is_high(&peri!(p, TIMER_3CH_CC1));
        let mut pwm0 = timer
            .channels
            .ch0
            .into_pwm(peri!(p, TIMER_3CH_CC0).reborrow());
        let pwm1 = timer.channels.ch1.into_pwm(peri!(p, TIMER_3CH_CC1));
        unwrap!(pwm0.set_duty_cycle_fully_on().ok());
        drop(pwm0);
        check_pwm("TIMER_3CH_CC1", pwm1, is_high);
        check_released(peri!(p, TIMER_3CH_CC0));
    }

    /// Run the timer for a few periods, and return which channels had a compare match
    fn compare_matches<T: TimerInstance>(mut timer: Timer<'_, T>) -> [bool; 4] {
        timer.start();
        cortex_m::asm::delay(4 * TOP as u32);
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
    /// The PWM of LETIMER0 has a fixed duty cycle of 50 %, and a period of 1000 clock cycles
    #[cfg(not(feature = "efemb"))]
    #[test]
    #[timeout(5)]
    fn letimer_pwm(mut p: Peripherals) {
        use efm32_s1_hal::{
            cmu::{Cmu, LfClockSource},
            timer_le::{self, LeTimer},
        };

        let clocks = Cmu::new(p.Cmu).with_lfa_clk(LfClockSource::LfRco).freeze();
        let is_high = is_high(&peri!(p, LETIMER_OUT0));
        let timer = LeTimer::new(p.LeTimer0, Irqs, &timer_le::Config::default());
        let pwm = timer.into_ch0_pwm(peri!(p, LETIMER_OUT0).reborrow());

        // 10 samples per millisecond, during 10 periods
        const SAMPLES: usize = 3_050;
        let high = (0..SAMPLES)
            .filter(|_| {
                cortex_m::asm::delay(clocks.hf_core_clk() / 10_000);
                is_high()
            })
            .count();
        assert!(
            high.abs_diff(SAMPLES / 2) < SAMPLES / 20,
            "high in {} of {} samples",
            high,
            SAMPLES
        );

        drop(pwm);
        check_released(peri!(p, LETIMER_OUT0));
    }
    /// Enabling or disabling an interrupt of LETIMER0 leaves the other ones alone
    #[cfg(not(feature = "efemb"))]
    #[test]
    #[timeout(5)]
    fn letimer_interrupts(p: Peripherals) {
        use efm32_s1_hal::{
            cmu::{Cmu, LfClockSource},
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
