//! PWM on the outputs of a low energy timer
//!
//! ```rust,ignore
//! const PERIOD: Ticks = Ticks::new(256).unwrap(); // checked at compile time
//! let mut pwm = Pwm::new(p.LeTimer0, &clocks, PERIOD)?
//!     .with_out0(p.PF4)
//!     .with_out1(p.PF5);
//! pwm.set_duty_cycle_percent(25)?;
//!
//! // Or choose a frequency in Hz
//! pwm.set_frequency(10)?;
//! ```

use super::{LeTimer, LeTimerInstance, LeTimerPin};
pub use crate::timer::{FrequencyError, pwm::Ticks};
use crate::{
    cmu::Clocks,
    gpio::{Drive, Flex},
    interrupt::typelevel::Interrupt as _,
    pac::letimer::vals::{Out0loc, Out1loc, Ufoa0, Ufoa1},
    timer::{div_round, scale_duty},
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
pub struct Pwm<'d, T: LeTimerInstance> {
    timer: LeTimer<'d, T>,
    out0: Option<Flex<'d>>,
    out1: Option<Flex<'d>>,
    /// Frequency of the timer clock, in Hz
    clock: u32,
    /// Also the duty cycle of 100 %
    period: Ticks,
    duty: u16,
}

impl<'d, T: LeTimerInstance> Pwm<'d, T> {
    /// New PWM driver, with a period in ticks of the `LFACLK`, and a duty cycle of 0
    ///
    /// See [`Pwm::set_period`]. The timer is clocked by the `LFACLK`, which must be configured, and must not change
    /// afterwards. This only fails if it's off.
    pub fn new(peri: Peri<'d, T>, clocks: &Clocks, period: Ticks) -> Result<Self, FrequencyError> {
        // The registers of the timer can only be accessed with its clock
        let clock = clocks.lfa_clk().ok_or(FrequencyError)?;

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

    /// New PWM driver, with a frequency in Hz, up to half of [`Clocks::lfa_clk`], and a duty cycle of 0
    ///
    /// See [`Pwm::set_frequency`] for the limits, and [`Pwm::new`] for the clock.
    pub fn new_with_frequency(
        peri: Peri<'d, T>,
        clocks: &Clocks,
        frequency: u32,
    ) -> Result<Self, FrequencyError> {
        let clock = clocks.lfa_clk().ok_or(FrequencyError)?;
        Self::new(peri, clocks, frequency_to_ticks(clock, frequency)?)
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
    /// It can differ from the requested one, see [`Pwm::set_frequency`]. It's 0 for less than 0.5 Hz, which only
    /// [`Pwm::set_period`] can reach.
    pub fn frequency(&self) -> u32 {
        div_round(self.clock, u64::from(self.period.get())).unwrap_or(0) as u32
    }

    /// Change the frequency, in Hz
    ///
    /// The highest frequency is `LFACLK / 2`, and the lowest one is 1 Hz. Everything in between is accepted, but the
    /// period is rounded to a whole number of clock cycles: the result is within 1 % of the requested frequency up to
    /// `LFACLK / 50`, and can be 25 % off near the highest one. [`Pwm::frequency`] returns the actual frequency.
    ///
    /// The duty cycle stays the same, but [`SetDutyCycle::max_duty_cycle`] changes. One period can have another length
    /// than the old and the new one.
    pub fn set_frequency(&mut self, frequency: u32) -> Result<(), FrequencyError> {
        self.set_period(frequency_to_ticks(self.clock, frequency)?);
        Ok(())
    }

    /// Change the period, in ticks of the `LFACLK`, instead of the frequency
    ///
    /// This chooses the resolution of the duty cycle: the number of ticks is also the [`SetDutyCycle::max_duty_cycle`],
    /// and the top value of the timer (`COMP0`) is one less. The frequency is `LFACLK / ticks`.
    ///
    /// The duty cycle stays the same, rounded to the new resolution. One period can have another length than the old
    /// and the new one.
    pub fn set_period(&mut self, period: Ticks) {
        self.duty = scale_duty(self.duty, self.period.get(), period.get());
        self.period = period;
        self.update();
    }

    /// Write the period and the duty cycle to the timer
    fn update(&mut self) {
        // The outputs are active for `COMP1` ticks, and idle for at least one (RM 19.3.6.3). So 100 % is a constant
        // idle level, since `COMP1` is never reached, with the inverted polarity.
        let full = self.duty >= self.period.get();

        let p = self.timer.peri.regs();
        p.comp0().write(|w| w.set_comp0(self.period.get() - 1));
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

/// Period of the timer for a frequency in Hz
fn frequency_to_ticks(clock: u32, frequency: u32) -> Result<Ticks, FrequencyError> {
    // The shortest period is 2 ticks. Don't round shorter ones up to it
    if frequency > clock / 2 {
        return Err(FrequencyError);
    }

    div_round(clock, u64::from(frequency))
        .and_then(|ticks| Ticks::new(ticks as u32))
        .ok_or(FrequencyError)
}

impl<'d, T: LeTimerInstance> SetDutyCycle for Pwm<'d, T> {
    fn max_duty_cycle(&self) -> u16 {
        self.period.get()
    }

    /// The change can shorten or skip one pulse, since the timer doesn't wait for the end of the period
    fn set_duty_cycle(&mut self, duty: u16) -> Result<(), Self::Error> {
        self.duty = duty;
        self.update();
        Ok(())
    }
}

impl<'d, T: LeTimerInstance> ErrorType for Pwm<'d, T> {
    type Error = Infallible;
}

impl<'d, T: LeTimerInstance> Drop for Pwm<'d, T> {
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
