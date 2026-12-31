//! Async parts of the capacitive sense driver

use super::{Config, Error, Input, LowLevel, mask};
use crate::{
    Peri, Registers,
    cmu::{self, LfbClock, PeripheralClock},
    emu::{HfGuard, HfUser},
    interrupt::{self, typelevel::Interrupt as _},
    pac::csen::vals::{Emasample, Pcpresc, Stm},
    peripherals,
};
use core::{future::poll_fn, time::Duration};
use embassy_hal_internal::drop::OnDrop;
use embassy_sync::waitqueue::AtomicWaker;

/// Of the task which waits for a measurement
static WAKER: AtomicWaker = AtomicWaker::new();

/// Interrupt handler of the capacitive sense module, to be bound to `CSEN` with [`crate::bind_interrupts!`]
///
/// It disables the interrupts of the module which are raised, and wakes up the task which waits for a measurement.
pub struct InterruptHandler {
    _private: (),
}

impl interrupt::typelevel::Handler<interrupt::typelevel::CSEN> for InterruptHandler {
    unsafe fn on_interrupt() {
        // The driver can have been dropped meanwhile, and the registers can't be accessed without the clock
        if PeripheralClock::Csen.is_enabled() {
            // The task looks at the flags
            peripherals::Csen::REGS.ien().write(|_| {});
            WAKER.wake();
        }
    }
}

/// Capacitive sense driver whose task sleeps during the measurements
///
/// The module has its own clock, so the chip can be in EM2 meanwhile, and it's only on during a measurement. Dropping the
/// driver also turns the clock of its registers off.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Csen<'d> {
    low_level: LowLevel<'d>,
}

impl<'d> Csen<'d> {
    /// Create the driver
    ///
    /// The interrupt `CSEN` must be bound to [`InterruptHandler`] with [`crate::bind_interrupts!`], and is enabled in the
    /// NVIC.
    pub fn new(
        peri: Peri<'d, peripherals::Csen>,
        _irq: impl interrupt::typelevel::Binding<interrupt::typelevel::CSEN, InterruptHandler> + 'd,
        config: &Config,
    ) -> Self {
        let low_level = LowLevel::new(peri, config);

        interrupt::typelevel::CSEN::unpend();
        // SAFETY: the interrupt is bound to `InterruptHandler` (checked by the `Binding`)
        unsafe { interrupt::typelevel::CSEN::enable() };

        Self { low_level }
    }

    /// Change the configuration
    pub fn set_config(&mut self, config: &Config) {
        self.low_level.set_config(config);
    }

    /// Measure an input
    pub async fn read(&mut self, input: &mut Input<'_>) -> Result<u16, Error> {
        self.low_level.start_single(input, 0);
        self.low_level.wait_async(false).await
    }

    /// Measure each of the inputs, one after the other
    pub async fn scan<const N: usize>(
        &mut self,
        inputs: &mut [Input<'_>; N],
    ) -> Result<[u16; N], Error> {
        let all = mask(inputs);
        let mut values = [0; N];
        for (input, value) in inputs.iter().zip(&mut values) {
            self.low_level.start_single(input, all);
            *value = self.low_level.wait_async(false).await?;
        }
        Ok(values)
    }

    /// Measure the capacitance of all the inputs together, which the module connects to each other meanwhile
    ///
    /// This shows that one of several pads is touched with a single measurement. Their capacitance may need a lower
    /// [`Gain`](super::Gain): the value can't get higher than 65535.
    ///
    /// # Errors
    ///
    /// [`Error::NoInput`] if `inputs` is empty: the module would measure the highest value, as with too much capacitance.
    pub async fn read_bonded(&mut self, inputs: &mut [Input<'_>]) -> Result<u16, Error> {
        if inputs.is_empty() {
            return Err(Error::NoInput);
        }
        self.low_level.start_bonded(inputs);
        self.low_level.wait_async(false).await
    }

    /// Measure the inputs together once per `period`, until the value is what `wake` asks for. Returns the newest value
    ///
    /// The module does this by itself, with its timer: the task sleeps until the end, and so does the chip, in EM2. This is
    /// for waiting until any of the pads is touched, with very little current.
    ///
    /// The first measurement comes after one period. Each call starts from scratch, so it returns after the first
    /// measurement if the value is already there.
    ///
    /// The timer needs the low frequency B clock, hence the [`Period`]. If its source isn't the LFXO or the LFRCO, the chip
    /// stays in EM1 meanwhile.
    ///
    /// # Errors
    ///
    /// [`Error::NoInput`] if `inputs` is empty, as for [`Self::read_bonded`].
    ///
    /// ```rust,ignore
    /// let period = Period::new(clocks.lfb_clk()?, Duration::from_millis(100));
    /// let wake = Wake::Change { window: Window::MAX, weight: Weight::W16 };
    /// loop {
    ///     csen.wait(&mut pads, period, wake).await?;
    ///     // Find out which one it is
    ///     let values = csen.scan(&mut pads).await?;
    /// }
    /// ```
    pub async fn wait(
        &mut self,
        inputs: &mut [Input<'_>],
        period: Period,
        wake: Wake,
    ) -> Result<u16, Error> {
        if inputs.is_empty() {
            return Err(Error::NoInput);
        }
        let low_level = &mut self.low_level;
        let regs = low_level.peri.regs();

        let mut ctrl = low_level.ctrl;
        match wake {
            Wake::Above(threshold) | Wake::AtMost(threshold) => {
                regs.cmpthr().write(|w| w.set_cmpthr(threshold));
                ctrl.set_cmpen(true);
                ctrl.set_cmppol(matches!(wake, Wake::AtMost(_)));
            }
            Wake::Change { window, weight } => {
                // The average starts with the current value
                low_level.start_bonded(inputs);
                let value = low_level.wait_async(false).await?;
                regs.emactrl()
                    .write(|w| w.set_emasample(Emasample::from_bits(weight as u8)));
                // The register has the average times its weight: measured, the manual doesn't tell
                regs.ema()
                    .write(|w| w.set_ema(u32::from(value) << weight as u8));
                regs.cmpthr().write(|w| w.set_cmpthr(window.0));
                ctrl.set_emacmpen(true);
            }
        }
        ctrl.set_stm(Stm::Timer);
        ctrl.set_mcen(true);
        regs.timctrl().modify(|w| {
            w.set_pcpresc(Pcpresc::from_bits(period.prescaler));
            w.set_pctop(period.top);
        });

        cmu::set_csen_timer_divider(period.divider);
        PeripheralClock::CsenTimer.enable();
        // Also at the end, and if the future is dropped. `wait_async` has stopped the module by then.
        let _clock = OnDrop::new(|| PeripheralClock::CsenTimer.disable());
        let _guard = (!cmu::is_lfb_clk_on_in_em2()).then(|| HfGuard::new(HfUser::Csen));

        low_level.start(ctrl, super::Singlesel::from_bits(0), mask(inputs));
        let result = low_level.wait_async(true).await;
        // The timer would start the next measurement
        low_level.stop();
        result
    }
}

/// How often [`Csen::wait`] measures: a period which the timer of the module can reach
///
/// It's only right for the [`Clocks`](crate::cmu::Clocks) with which it was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Period {
    /// `CSEN` in `CMU_LFBPRESC0`: the clock is divided by 16, shifted by this
    divider: u8,
    /// `PCPRESC`: then it's divided by 1, shifted by this
    prescaler: u8,
    /// `PCTOP`: the timer counts one more cycle than this
    top: u8,
    micros: u64,
}

impl Period {
    /// The clock is always divided by at least this
    const DIVIDER_MIN: u64 = 16;
    /// How far the two dividers can shift that together
    const SHIFT_MAX: u32 = 3 + 7;
    /// The timer has 8 bits
    const COUNT_MAX: u64 = 256;

    /// The period which is closest to `period`
    ///
    /// Takes the clock of the timer, from [`Clocks::lfb_clk`](crate::cmu::Clocks::lfb_clk). The period is a number of up
    /// to 256 times 16 clock cycles, or twice, 4 times, and so on up to 1024 times as much. With 32768 Hz, that's from
    /// 0.5 ms to 128 s. See [`Period::period`] for the result.
    pub fn new(clock: LfbClock, period: Duration) -> Self {
        let clock = u64::from(clock.frequency());
        let micros = period
            .as_secs()
            .saturating_mul(1_000_000)
            .saturating_add(period.subsec_micros().into());
        let cycles = micros.saturating_mul(clock) / 1_000_000;

        let count = |shift: u32| {
            let unit = Self::DIVIDER_MIN << shift;
            ((cycles.saturating_add(unit / 2)) / unit).clamp(1, Self::COUNT_MAX)
        };
        let shift = (0..Self::SHIFT_MAX)
            .find(|shift| count(*shift) < Self::COUNT_MAX)
            .unwrap_or(Self::SHIFT_MAX);
        let divider = shift.min(3);

        Self {
            divider: divider as u8,
            prescaler: (shift - divider) as u8,
            top: (count(shift) - 1) as u8,
            micros: (count(shift) * (Self::DIVIDER_MIN << shift) * 1_000_000 + clock / 2) / clock,
        }
    }

    /// The real period, after rounding
    pub fn period(self) -> Duration {
        Duration::from_micros(self.micros)
    }
}

/// Which value ends [`Csen::wait`]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Wake {
    /// A value above this one
    Above(u16),
    /// A value which is this one or below it
    AtMost(u16),
    /// A value which differs from the average of the earlier ones by more than `window`. A slow change, such as with the
    /// temperature, moves the average instead
    ///
    /// The average is an exponential one: each measurement changes it by 1 / `weight` of its difference to it. It starts
    /// with a measurement at the beginning of the call.
    Change {
        /// The largest difference which doesn't count
        window: Window,
        /// How slowly the average follows the values
        weight: Weight,
    },
}

/// A difference to the average value which [`Wake::Change`] ignores, of up to 511
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Window(u16);

impl Window {
    /// The largest one, 511: the module only uses 9 bits of its threshold for this (RM 41.13.1, `EMACMPEN`)
    pub const MAX: Self = Self(0x1FF);

    /// A window of this size, or `None` if it's above 511
    pub const fn new(size: u16) -> Option<Self> {
        if size <= Self::MAX.0 {
            Some(Self(size))
        } else {
            None
        }
    }
}

/// How slowly the average of [`Wake::Change`] follows the values: each one counts with one part in this many
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum Weight {
    /// The average is the last value
    W1,
    /// 1/2
    W2,
    /// 1/4
    W4,
    /// 1/8
    W8,
    /// 1/16
    W16,
    /// 1/32
    W32,
    /// 1/64
    W64,
}

impl LowLevel<'_> {
    /// Wait for the value of the measurement which was started, or with `compare` for the first one which the comparator
    /// accepts
    async fn wait_async(&mut self, compare: bool) -> Result<u16, Error> {
        let regs = self.peri.regs();
        // If the future is dropped
        let cancel = OnDrop::new(|| {
            regs.ien().write(|_| {});
            regs.ctrl().write(|_| {});
        });

        let result = poll_fn(|cx| {
            WAKER.register(cx.waker());
            let result = self.poll(compare);
            if result.is_pending() {
                // A flag which was raised since `poll` causes the interrupt right away
                regs.ien().write_value(Self::interrupts(compare));
            }
            result
        })
        .await;

        cancel.defuse();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmu::Clocks;

    fn period(clock: u32, period: Duration) -> Period {
        let clocks = Clocks::for_test(19_000_000, Some(clock));
        Period::new(clocks.lfb_clk().unwrap(), period)
    }

    /// Number of clock cycles which the registers stand for
    fn cycles(period: Period) -> u64 {
        (u64::from(period.top) + 1) * (Period::DIVIDER_MIN << (period.divider + period.prescaler))
    }

    /// The limits which the documentation names for 32768 Hz
    #[test]
    fn period_limits() {
        let shortest = period(32_768, Duration::ZERO);
        assert_eq!(cycles(shortest), 16);
        assert_eq!(shortest.period(), Duration::from_micros(488));

        let longest = period(32_768, Duration::MAX);
        assert_eq!(
            (longest.divider, longest.prescaler, longest.top),
            (3, 7, 255)
        );
        assert_eq!(longest.period(), Duration::from_secs(128));
        assert_eq!(period(32_768, Duration::from_secs(128)), longest);
        assert_eq!(period(32_768, Duration::from_secs(1000)), longest);
    }

    #[test]
    fn period_rounding() {
        // 3276.8 clock cycles: the closest number is 205 * 16
        let tenth = period(32_768, Duration::from_millis(100));
        assert_eq!((tenth.divider, tenth.prescaler, tenth.top), (0, 0, 204));
        assert_eq!(tenth.period(), Duration::from_micros(100_098));

        // With the ULFRCO: 63 * 16 clock cycles
        let second = period(1_000, Duration::from_secs(1));
        assert_eq!(cycles(second), 1008);
        assert_eq!(second.period(), Duration::from_millis(1008));

        let mut micros = 500;
        while micros < 128_000_000 {
            let period = period(32_768, Duration::from_micros(micros));
            assert!(period.divider <= 3 && period.prescaler <= 7);
            // The prescaler only starts when the divider is at its end, and both are as small as possible
            let shift = period.divider + period.prescaler;
            assert!(period.prescaler == 0 || period.divider == 3);
            assert!(shift == 0 || period.top >= 127, "{micros}");

            let real = (cycles(period) * 1_000_000 + 16_384) / 32_768;
            assert_eq!(period.period(), Duration::from_micros(real));
            // Half a step of the timer, and the clock cycle which is cut off before that
            let step = (Period::DIVIDER_MIN << shift) * 1_000_000 / 32_768;
            assert!(real.abs_diff(micros) <= step / 2 + 32, "{micros}: {real}");

            micros += micros / 13 + 1;
        }
    }
}
