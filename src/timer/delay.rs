//! Blocking delays with a timer
//!
//! ```rust,ignore
//! let mut delay = Delay::new(p.Timer0, &clocks);
//! delay.delay_ms(500);
//! ```

use super::TimerInstance;
use crate::cmu::Clocks;
use embassy_hal_internal::Peri;
use embedded_hal::delay::DelayNs;

/// Blocking delay driver
///
/// Delays are at least as long as requested. They get longer if interrupts keep the CPU busy for more than 65536 cycles
/// of the `HFPERCLK`. The timer only runs during the delays.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Delay<'d, T: TimerInstance> {
    peri: Peri<'d, T>,
    /// Frequency of the timer clock, in Hz
    clock: u32,
}

impl<'d, T: TimerInstance> Delay<'d, T> {
    /// New delay driver
    ///
    /// The timer is clocked by the `HFPERCLK`, whose frequency must not change afterwards.
    pub fn new(peri: Peri<'d, T>, clocks: &Clocks) -> Self {
        super::reset(&peri);
        Self {
            peri,
            clock: clocks.hf_per_clk(),
        }
    }
}

impl<'d, T: TimerInstance> DelayNs for Delay<'d, T> {
    fn delay_ns(&mut self, ns: u32) {
        if ns == 0 {
            return;
        }

        let p = self.peri.regs();
        // Start the timer first, so that the calculation below is part of the delay
        p.cnt().write(|w| w.set_cnt(0));
        p.cmd().write(|w| w.set_start(true));

        let ticks = (u64::from(ns) * u64::from(self.clock)).div_ceil(1_000_000_000);
        // One more, since the timer starts in the middle of a clock cycle
        let mut ticks_left = ticks as u32 + 1;

        // Add up the ticks between two reads of the counter, instead of waiting for a compare match, which would be
        // missed if the counter got past the compare value before it was written
        let mut previous = 0;
        loop {
            let count = p.cnt().read().cnt();
            let elapsed = u32::from(count.wrapping_sub(previous));
            if elapsed >= ticks_left {
                break;
            }
            ticks_left -= elapsed;
            previous = count;
        }

        p.cmd().write(|w| w.set_stop(true));
    }
}
