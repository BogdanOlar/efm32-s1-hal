//! PWM on the outputs of a timer
//!
//! ```rust,ignore
//! let period = Ticks::new(1_000)?;
//! let mut pwm = Pwm::new(p.Timer0, &clocks, Prescaler::Div16, period);
//! let mut led = pwm.channels.ch0.into_output(p.PF4);
//! led.set_duty_cycle_percent(25)?;
//!
//! // Or choose a frequency in Hz. This is still possible after taking the channels.
//! pwm.counter.set_frequency(2_000)?;
//! ```

use super::{ChannelPin, Instance, SealedChannels, channels, div_round, scale_duty};
pub use super::{FrequencyError, Prescaler};
use crate::{
    cmu::Clocks,
    emu::HfUser,
    gpio::{Drive, Flex},
    pac::timer::vals::{CcCtrlMode, CcLoc},
};
use core::convert::Infallible;
use embassy_hal_internal::Peri;
use embedded_hal::pwm::{ErrorType, SetDutyCycle};

/// PWM driver, with the same frequency for all the channels of the timer
///
/// The timer runs while there is at least one [`Output`]. The chip sleeps in EM1 meanwhile, see [`crate::emu`].
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Pwm<'d, T: Instance> {
    /// Sets the frequency
    pub counter: Counter<'d, T>,
    /// The channels, which can be converted to outputs
    pub channels: T::PwmChannels<'d>,
}

impl<'d, T: Instance> Pwm<'d, T> {
    /// New PWM driver, with a prescaler and a period in timer ticks
    ///
    /// See [`Counter::set_period`]. The timer is clocked by the `HFPERCLK`, whose frequency must not change afterwards.
    pub fn new(peri: Peri<'d, T>, clocks: &Clocks, prescaler: Prescaler, period: Ticks) -> Self {
        let mut pwm = Self::new_stopped(peri, clocks);
        pwm.counter.set_period(prescaler, period);
        pwm
    }

    /// New PWM driver, with a frequency in Hz, up to half of [`Clocks::hf_per_clk`]
    ///
    /// See [`Counter::set_frequency`] for the limits. The timer is clocked by the `HFPERCLK`, whose frequency must not
    /// change afterwards.
    pub fn new_with_frequency(
        peri: Peri<'d, T>,
        clocks: &Clocks,
        frequency: u32,
    ) -> Result<Self, FrequencyError> {
        let mut pwm = Self::new_stopped(peri, clocks);
        pwm.counter.set_frequency(frequency)?;
        Ok(pwm)
    }

    /// New PWM driver, whose period isn't set yet
    fn new_stopped(peri: Peri<'d, T>, clocks: &Clocks) -> Self {
        super::reset(&peri);
        Self {
            channels: SealedChannels::new(&peri),
            counter: Counter {
                peri,
                clock: clocks.hf_per_clk(),
            },
        }
    }
}

/// Counter of a [`Pwm`], which sets the frequency of all its outputs
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Counter<'d, T: Instance> {
    peri: Peri<'d, T>,
    /// Frequency of the timer clock before the timer's prescaler, in Hz
    clock: u32,
}

impl<'d, T: Instance> Counter<'d, T> {
    /// Actual frequency in Hz, rounded
    ///
    /// It can differ from the requested one, see [`Counter::set_frequency`]. It's 0 for less than 0.5 Hz, which only
    /// [`Counter::set_period`] can reach.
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
    /// be 25 % off near the highest one. [`Counter::frequency`] returns the actual frequency.
    ///
    /// The outputs keep their duty cycles, but [`SetDutyCycle::max_duty_cycle`] changes. One period can have another
    /// length than the old and the new one.
    pub fn set_frequency(&mut self, frequency: u32) -> Result<(), FrequencyError> {
        let (prescaler, period) = frequency_to_period(self.clock, frequency)?;
        self.set_period(prescaler, period);
        Ok(())
    }

    /// Change the prescaler and the period, in timer ticks, instead of the frequency
    ///
    /// This chooses the resolution of the duty cycle: the number of ticks is also the [`SetDutyCycle::max_duty_cycle`]
    /// of the outputs, and the top value of the timer (`TOP`) is one less. The frequency is
    /// `HFPERCLK / (prescaler * ticks)`.
    ///
    /// The outputs keep their duty cycles, rounded to the new resolution. One period can have another length than the
    /// old and the new one.
    pub fn set_period(&mut self, prescaler: Prescaler, period: Ticks) {
        let ticks = period.get();
        let p = self.peri.regs();
        // The outputs can be in use by code with another priority
        critical_section::with(|_| {
            let old = max_duty(p);
            let outputs = p.routepen().read();
            for channel in (0..4).filter(|&n| outputs.cc_pen(n)) {
                let duty = p.cc(channel).ccvb().read().ccvb();
                p.cc(channel)
                    .ccvb()
                    .write(|w| w.set_ccvb(scale_duty(duty, old, ticks)));
            }
            // The buffer is only loaded while the timer is running
            if !p.status().read().running() {
                p.top().write(|w| w.set_top(ticks - 1));
            }
            p.topb().write(|w| w.set_topb(ticks - 1));
            p.ctrl().modify(|w| w.set_presc(prescaler.to_pac()));
        });
    }
}

/// Prescaler and period of the timer for a frequency in Hz, with the `clock` of the timer before its prescaler
fn frequency_to_period(clock: u32, frequency: u32) -> Result<(Prescaler, Ticks), FrequencyError> {
    // The shortest period is 2 ticks. Don't round shorter ones up to it
    if frequency > clock / 2 {
        return Err(FrequencyError);
    }

    // The smallest prescaler has the best resolution
    Prescaler::ALL
        .into_iter()
        .find_map(|prescaler| {
            let ticks = div_round(clock, u64::from(frequency) * u64::from(prescaler.divider()))?;
            Some((prescaler, Ticks::new(ticks as u32).ok()?))
        })
        .ok_or(FrequencyError)
}

/// PWM period, in ticks of the timer: from 2 to 65535
///
/// The number of ticks is also the [`SetDutyCycle::max_duty_cycle`]. That's why it can't be 65536, which wouldn't fit
/// in the 16 bits of a duty cycle.
///
/// ```rust,ignore
/// let period = Ticks::new(256)?;
/// ```
///
/// [`Ticks::new`] also works in a constant, with a `match` instead of the `?`. It's then checked at compile time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Ticks(u16);

impl Ticks {
    /// Shortest period
    pub const MIN: Self = Self(2);
    /// Longest period
    pub const MAX: Self = Self(u16::MAX);

    /// Period with the given number of ticks. Fails if it's less than [`Ticks::MIN`] or more than [`Ticks::MAX`].
    pub const fn new(ticks: u32) -> Result<Self, FrequencyError> {
        if ticks < Self::MIN.0 as u32 || ticks > Self::MAX.0 as u32 {
            return Err(FrequencyError);
        }
        Ok(Self(ticks as u16))
    }

    /// Number of ticks
    pub const fn get(self) -> u16 {
        self.0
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
pub struct Channel<'d, T: Instance, const CN: u8> {
    peri: Peri<'d, T>,
}

impl<'d, T: Instance, const CN: u8> Channel<'d, T, CN> {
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
    /// The pin is configured as a push-pull output. Dropping the [`Output`] disconnects it.
    #[must_use]
    pub fn into_output(self, pin: Peri<'d, impl ChannelPin<T, CN>>) -> Output<'d, T> {
        let p = self.peri.regs();
        let channel = CN as usize;
        let loc = CcLoc::from_bits(pin.loc());

        critical_section::with(|_| {
            // Writing the compare value also discards the one in the buffer, so the buffer comes last
            p.cc(channel).ccv().write(|w| w.set_ccv(0));
            p.cc(channel).ccvb().write(|w| w.set_ccvb(0));
            p.cc(channel).ctrl().write(|w| w.set_mode(CcCtrlMode::Pwm));
            p.routeloc0().modify(|w| w.set_cc_loc(channel, loc));
            p.routepen().modify(|w| w.set_cc_pen(channel, true));
            if !p.status().read().running() {
                HfUser::Timer(T::INDEX).start();
                p.cnt().write(|w| w.set_cnt(0));
                p.cmd().write(|w| w.set_start(true));
            }
        });

        let mut pin = Flex::new(pin);
        pin.set_as_output(Drive::Primary);

        Output {
            peri: self.peri,
            pin,
            channel: CN,
        }
    }
}

channels!(Channels3, Channel, 3: ch0 0, ch1 1, ch2 2);
channels!(Channels4, Channel, 4: ch0 0, ch1 1, ch2 2, ch3 3);

/// PWM output on a pin, see [`Channel::into_output`]
///
/// All the outputs of a timer have the same type, so they can be stored in an array. Dropping an output disconnects its
/// pin, and dropping the last one also stops the timer.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Output<'d, T: Instance> {
    peri: Peri<'d, T>,
    pin: Flex<'d>,
    channel: u8,
}

impl<'d, T: Instance> SetDutyCycle for Output<'d, T> {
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

impl<'d, T: Instance> ErrorType for Output<'d, T> {
    type Error = Infallible;
}

impl<'d, T: Instance> Drop for Output<'d, T> {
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
                HfUser::Timer(T::INDEX).stop();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_limits() {
        assert_eq!(Ticks::new(2), Ok(Ticks::MIN));
        assert_eq!(Ticks::new(65_535), Ok(Ticks::MAX));
        for ticks in [0, 1, 65_536, u32::MAX] {
            assert_eq!(Ticks::new(ticks), Err(FrequencyError));
        }

        // Checked at compile time, as the documentation says
        const PERIOD: Ticks = match Ticks::new(256) {
            Ok(ticks) => ticks,
            Err(_) => panic!(),
        };
        assert_eq!(PERIOD.get(), 256);
    }

    /// The limits which the documentation of `Counter::set_frequency` names
    #[test]
    fn frequency_limits() {
        for clock in [19_000_000, 40_000_000, 50_000_000] {
            assert_eq!(
                frequency_to_period(clock, clock / 2),
                Ok((Prescaler::Div1, Ticks::MIN))
            );
            assert_eq!(
                frequency_to_period(clock, clock / 2 + 1),
                Err(FrequencyError)
            );
            assert_eq!(frequency_to_period(clock, 0), Err(FrequencyError));
            // 1 Hz is the lowest frequency which can be asked for, and a prescaler reaches it
            let (prescaler, ticks) = frequency_to_period(clock, 1).unwrap();
            assert_eq!(
                div_round(clock, prescaler.divider().into()),
                Some(ticks.get().into())
            );
        }

        // The lowest frequency is the clock / (1024 * 65535), which is 1 Hz with 67 MHz
        assert!(frequency_to_period(67_107_840, 1).is_ok());
        assert_eq!(frequency_to_period(67_200_000, 1), Err(FrequencyError));
    }

    #[test]
    fn frequency_accuracy() {
        for clock in [19_000_000, 40_000_000, 50_000_000] {
            let mut frequency = 1;
            while frequency <= clock / 2 {
                let (prescaler, ticks) = frequency_to_period(clock, frequency).unwrap();
                let period = u64::from(prescaler.divider()) * u64::from(ticks.get());
                // The smallest prescaler with which the period fits
                if prescaler != Prescaler::Div1 {
                    assert!(period > 65_535 * u64::from(prescaler.divider()) / 2);
                }

                // In 1/1000 of a percent
                let actual = u64::from(clock) * 1000 / period;
                let error =
                    actual.abs_diff(u64::from(frequency) * 1000) * 100 / u64::from(frequency);
                let limit = if frequency <= clock / 50 {
                    1_000
                } else {
                    25_000
                };
                assert!(error <= limit, "{frequency} Hz at {clock} Hz: {error}");

                frequency += frequency / 19 + 1;
            }
        }
    }
}
