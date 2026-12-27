//! PWM on the outputs of a timer
//!
//! ```rust,ignore
//! let mut pwm = Pwm::new(p.Timer0, &clocks, 1_000)?;
//! let mut led = pwm.channels.ch0.into_output(p.PF4);
//! led.set_duty_cycle_percent(25)?;
//!
//! // Still possible after taking the channels
//! pwm.counter.set_frequency(2_000)?;
//! ```

use super::{CcCtrlMode, FrequencyError, Presc, TimerInstance, TimerPin, div_round, scale_duty};
use crate::{
    cmu::Clocks,
    gpio::{Drive, Flex},
};
use core::convert::Infallible;
use embassy_hal_internal::Peri;
use embedded_hal::pwm::{ErrorType, SetDutyCycle};

/// PWM driver, with the same frequency for all the channels of the timer
///
/// The timer runs while there is at least one [`PwmOutput`].
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Pwm<'d, T: TimerInstance> {
    /// Sets the frequency
    pub counter: PwmCounter<'d, T>,
    /// The channels, which can be converted to outputs
    pub channels: T::PwmChannels<'d>,
}

impl<'d, T: TimerInstance> Pwm<'d, T> {
    /// New PWM driver, with a frequency in Hz, up to half of [`Clocks::hf_per_clk`]
    ///
    /// See [`PwmCounter::set_frequency`] for the limits. The timer is clocked by the `HFPERCLK`, whose frequency must
    /// not change afterwards.
    pub fn new(peri: Peri<'d, T>, clocks: &Clocks, frequency: u32) -> Result<Self, FrequencyError> {
        super::reset(&peri);
        let channels = super::SealedChannels::new(&peri);
        let mut counter = PwmCounter {
            peri,
            clock: clocks.hf_per_clk(),
        };
        counter.set_frequency(frequency)?;

        Ok(Self { counter, channels })
    }
}

/// Counter of a [`Pwm`], which sets the frequency of all its outputs
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct PwmCounter<'d, T: TimerInstance> {
    peri: Peri<'d, T>,
    /// Frequency of the timer clock before the timer's prescaler, in Hz
    clock: u32,
}

impl<'d, T: TimerInstance> PwmCounter<'d, T> {
    /// Actual frequency in Hz, rounded
    ///
    /// It can differ from the requested one, see [`PwmCounter::set_frequency`].
    pub fn frequency(&self) -> u32 {
        let p = self.peri.regs();
        let presc = p.ctrl().read().presc().to_bits();
        div_round(self.clock, u64::from(max_duty(p)) << presc).unwrap_or(0) as u32
    }

    /// Change the frequency, in Hz
    ///
    /// The highest frequency is `HFPERCLK / 2`, and the lowest one is `HFPERCLK / 67_107_840`, which is less than 1 Hz
    /// unless the `HFPERCLK` is faster than 67 MHz. Everything in between is accepted, but the period is rounded to a
    /// whole number of timer ticks: the result is within 1 % of the requested frequency up to `HFPERCLK / 50`, and can
    /// be 25 % off near the highest one. [`PwmCounter::frequency`] returns the actual frequency.
    ///
    /// The outputs keep their duty cycles, but [`SetDutyCycle::max_duty_cycle`] changes. One period can have another
    /// length than the old and the new one.
    pub fn set_frequency(&mut self, frequency: u32) -> Result<(), FrequencyError> {
        // The shortest period is 2 ticks. Don't round shorter ones up to it
        if frequency > self.clock / 2 {
            return Err(FrequencyError);
        }

        // The smallest prescaler has the best resolution. The period is at most `u16::MAX`, since a duty cycle of 100 %
        // is a compare value of one period
        let (presc, new) = (0..=Presc::Div1024.to_bits())
            .filter_map(|presc| {
                Some((presc, div_round(self.clock, u64::from(frequency) << presc)?))
            })
            .find_map(|(presc, period)| Some((presc, u16::try_from(period).ok()?)))
            .ok_or(FrequencyError)?;

        let p = self.peri.regs();
        // The outputs can be in use by code with another priority
        critical_section::with(|_| {
            let old = max_duty(p);
            let outputs = p.routepen().read();
            for channel in (0..4).filter(|&n| outputs.cc_pen(n)) {
                let duty = p.cc(channel).ccvb().read().ccvb();
                p.cc(channel)
                    .ccvb()
                    .write(|w| w.set_ccvb(scale_duty(duty, old, new)));
            }
            // The buffer is only loaded while the timer is running
            if !p.status().read().running() {
                p.top().write(|w| w.set_top(new - 1));
            }
            p.topb().write(|w| w.set_topb(new - 1));
            p.ctrl().modify(|w| w.set_presc(Presc::from_bits(presc)));
        });
        Ok(())
    }
}

/// Period of the timer in ticks, which is also the compare value for a duty cycle of 100 %
///
/// `TOPB` always holds the latest top value, even if it wasn't loaded to `TOP` yet.
fn max_duty(regs: crate::pac::timer::Timer) -> u16 {
    regs.topb().read().topb().saturating_add(1)
}

/// PWM channel, which isn't connected to a pin yet
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct PwmChannel<'d, T: TimerInstance, const CN: u8> {
    peri: Peri<'d, T>,
}

impl<'d, T: TimerInstance, const CN: u8> PwmChannel<'d, T, CN> {
    /// The channel is turned off. The clock of the timer must be enabled.
    pub(super) fn new(peri: &Peri<'d, T>) -> Self {
        // SAFETY: each channel only changes its own registers, and the shared ones in a critical section
        let peri = unsafe { peri.clone_unchecked() };
        peri.regs()
            .cc(CN as usize)
            .ctrl()
            .write_value(Default::default());
        Self { peri }
    }

    /// Output the PWM on `pin`, with a duty cycle of 0
    ///
    /// The pin is configured as a push-pull output. Dropping the [`PwmOutput`] disconnects it.
    pub fn into_output(self, pin: Peri<'d, impl TimerPin<T, CN>>) -> PwmOutput<'d, T> {
        let p = self.peri.regs();
        let channel = CN as usize;
        let loc = pin.loc();

        critical_section::with(|_| {
            // Writing the compare value also discards the one in the buffer, so the buffer comes last
            p.cc(channel).ccv().write(|w| w.set_ccv(0));
            p.cc(channel).ccvb().write(|w| w.set_ccvb(0));
            p.cc(channel).ctrl().write(|w| w.set_mode(CcCtrlMode::Pwm));
            p.routeloc0().modify(|w| w.set_cc_loc(channel, loc));
            p.routepen().modify(|w| w.set_cc_pen(channel, true));
            if !p.status().read().running() {
                p.cnt().write(|w| w.set_cnt(0));
                p.cmd().write(|w| w.set_start(true));
            }
        });

        let mut pin = Flex::new(pin);
        pin.set_as_output(Drive::Primary);

        PwmOutput {
            peri: self.peri,
            pin,
            channel: CN,
        }
    }
}

/// PWM output on a pin, see [`PwmChannel::into_output`]
///
/// All the outputs of a timer have the same type, so they can be stored in an array. Dropping an output disconnects its
/// pin, and dropping the last one also stops the timer.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct PwmOutput<'d, T: TimerInstance> {
    peri: Peri<'d, T>,
    pin: Flex<'d>,
    channel: u8,
}

impl<'d, T: TimerInstance> SetDutyCycle for PwmOutput<'d, T> {
    fn max_duty_cycle(&self) -> u16 {
        max_duty(self.peri.regs())
    }

    /// The new duty cycle starts with the next period
    fn set_duty_cycle(&mut self, duty: u16) -> Result<(), Self::Error> {
        self.peri
            .regs()
            .cc(self.channel as usize)
            .ccvb()
            .write(|w| w.set_ccvb(duty));

        Ok(())
    }
}

impl<'d, T: TimerInstance> ErrorType for PwmOutput<'d, T> {
    type Error = Infallible;
}

impl<'d, T: TimerInstance> Drop for PwmOutput<'d, T> {
    fn drop(&mut self) {
        // Disconnect the pin first, so that it doesn't glitch to its GPIO output level when it isn't routed any more
        self.pin.set_as_disconnected();

        let p = self.peri.regs();
        critical_section::with(|_| {
            p.routepen()
                .modify(|w| w.set_cc_pen(self.channel as usize, false));
            p.cc(self.channel as usize)
                .ctrl()
                .write_value(Default::default());
            if p.routepen().read().0 == 0 {
                p.cmd().write(|w| w.set_stop(true));
            }
        });
    }
}
