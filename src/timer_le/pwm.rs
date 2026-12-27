//! PWM on the outputs of a low energy timer
//!
//! ```rust,ignore
//! let mut pwm = LePwm::new(p.LeTimer0, &clocks, 10)?
//!     .with_out0(p.PF4)
//!     .with_out1(p.PF5);
//! pwm.set_duty_cycle_percent(25)?;
//! ```

use super::{LeTimer, LeTimerInstance, LeTimerPin};
use crate::{
    cmu::Clocks,
    gpio::{Drive, Flex},
    interrupt::typelevel::Interrupt as _,
    pac::letimer::vals::{Out0loc, Out1loc, Ufoa0, Ufoa1},
    timer::{FrequencyError, div_round, scale_duty},
};
use core::convert::Infallible;
use embassy_hal_internal::Peri;
use embedded_hal::pwm::{ErrorType, SetDutyCycle};

/// PWM driver for a low energy timer
///
/// The timer has a single PWM signal, which can be output on two pins: `COMP0` is its period, and `COMP1` its duty
/// cycle. Dropping the driver disconnects the pins, and stops the timer.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LePwm<'d, T: LeTimerInstance> {
    timer: LeTimer<'d, T>,
    out0: Option<Flex<'d>>,
    out1: Option<Flex<'d>>,
    /// Frequency of the timer clock, in Hz
    clock: u32,
    /// Period in ticks, which is also the duty cycle of 100 %
    period: u16,
    duty: u16,
}

impl<'d, T: LeTimerInstance> LePwm<'d, T> {
    /// New PWM driver, with a frequency in Hz, up to half of [`Clocks::lfa_clk`], and a duty cycle of 0
    ///
    /// See [`LePwm::set_frequency`] for the limits. The timer is clocked by the `LFACLK`, which must be configured, and
    /// must not change afterwards. If it's off, no frequency can be reached.
    pub fn new(peri: Peri<'d, T>, clocks: &Clocks, frequency: u32) -> Result<Self, FrequencyError> {
        let clock = clocks.lfa_clk().unwrap_or(0);
        let period = le_period(clock, frequency)?;

        // The driver doesn't use the interrupt, which may not be bound
        T::Interrupt::disable();
        let mut timer = LeTimer::new_uninit(peri);
        timer.reset();
        let p = timer.peri.regs();
        // The outputs only work if the repeat counters aren't 0 (RM 19.3.4). They don't change in the free-running
        // mode.
        p.rep0().write(|w| w.set_rep0(1));
        p.rep1().write(|w| w.set_rep1(1));

        let mut pwm = Self {
            timer,
            out0: None,
            out1: None,
            clock,
            period,
            duty: 0,
        };
        pwm.update();
        pwm.timer.start();
        Ok(pwm)
    }

    /// Output the PWM on `pin`, as output 0 of the timer
    ///
    /// The pin is configured as a push-pull output.
    #[must_use]
    pub fn with_out0(mut self, pin: Peri<'d, impl LeTimerPin<T, 0>>) -> Self {
        let p = self.timer.peri.regs();
        p.routeloc0()
            .modify(|w| w.set_out0loc(Out0loc::from_bits(pin.loc())));
        p.routepen().modify(|w| w.set_out0pen(true));
        let pin = self.out0.insert(Flex::new(pin));
        pin.set_as_output(Drive::Primary);
        self
    }

    /// Output the PWM on `pin`, as output 1 of the timer
    ///
    /// The pin is configured as a push-pull output.
    #[must_use]
    pub fn with_out1(mut self, pin: Peri<'d, impl LeTimerPin<T, 1>>) -> Self {
        let p = self.timer.peri.regs();
        p.routeloc0()
            .modify(|w| w.set_out1loc(Out1loc::from_bits(pin.loc())));
        p.routepen().modify(|w| w.set_out1pen(true));
        let pin = self.out1.insert(Flex::new(pin));
        pin.set_as_output(Drive::Primary);
        self
    }

    /// Actual frequency in Hz, rounded
    ///
    /// It can differ from the requested one, see [`LePwm::set_frequency`].
    pub fn frequency(&self) -> u32 {
        div_round(self.clock, u64::from(self.period)).unwrap_or(0) as u32
    }

    /// Change the frequency, in Hz
    ///
    /// The highest frequency is `LFACLK / 2`, and the lowest one is 1 Hz. Everything in between is accepted, but the
    /// period is rounded to a whole number of clock cycles: the result is within 1 % of the requested frequency up to
    /// `LFACLK / 50`, and can be 25 % off near the highest one. [`LePwm::frequency`] returns the actual frequency.
    ///
    /// The duty cycle stays the same, but [`SetDutyCycle::max_duty_cycle`] changes. One period can have another length
    /// than the old and the new one.
    pub fn set_frequency(&mut self, frequency: u32) -> Result<(), FrequencyError> {
        let new = le_period(self.clock, frequency)?;
        self.duty = scale_duty(self.duty, self.period, new);
        self.period = new;
        self.update();
        Ok(())
    }

    /// Write the period and the duty cycle to the timer
    fn update(&mut self) {
        // The outputs are active for `COMP1` ticks, and idle for at least one (RM 19.3.6.3). So 100 % is a constant
        // idle level, since `COMP1` is never reached, with the inverted polarity.
        let full = self.duty >= self.period;

        let p = self.timer.peri.regs();
        p.comp0().write(|w| w.set_comp0(self.period - 1));
        p.comp1().write(|w| w.set_comp1(self.duty));
        p.ctrl().write(|w| {
            w.set_comp0top(true);
            w.set_opol0(full);
            w.set_opol1(full);
            w.set_ufoa0(Ufoa0::Pwm);
            w.set_ufoa1(Ufoa1::Pwm);
        });
    }
}

/// Period of the timer in ticks. It's at most `u16::MAX`, since it's also the maximum duty cycle.
fn le_period(clock: u32, frequency: u32) -> Result<u16, FrequencyError> {
    // The shortest period is 2 ticks. Don't round shorter ones up to it
    if frequency > clock / 2 {
        return Err(FrequencyError);
    }

    div_round(clock, u64::from(frequency))
        .and_then(|period| u16::try_from(period).ok())
        .ok_or(FrequencyError)
}

impl<'d, T: LeTimerInstance> SetDutyCycle for LePwm<'d, T> {
    fn max_duty_cycle(&self) -> u16 {
        self.period
    }

    /// The change can shorten or skip one pulse, since the timer doesn't wait for the end of the period
    fn set_duty_cycle(&mut self, duty: u16) -> Result<(), Self::Error> {
        self.duty = duty;
        self.update();
        Ok(())
    }
}

impl<'d, T: LeTimerInstance> ErrorType for LePwm<'d, T> {
    type Error = Infallible;
}

impl<'d, T: LeTimerInstance> Drop for LePwm<'d, T> {
    fn drop(&mut self) {
        // Disconnect the pins first, so that they don't glitch to their GPIO output level when they aren't routed any
        // more
        self.out0 = None;
        self.out1 = None;
        self.timer
            .peri
            .regs()
            .routepen()
            .write_value(Default::default());
        self.timer.stop();
    }
}
