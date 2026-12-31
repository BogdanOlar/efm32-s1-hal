//! Embassy time driver tests
//!
//! These are the only tests which run with each of the four time drivers of the HAL, see `testsuite::time`.

#![no_std]
#![no_main]

/// The timer of the time driver, without the HAL
///
/// The "low" bits are the ones of the time which the counter of the timer has: 16 for the LETIMER, 32 for the RTCC.
mod raw {
    #[cfg(feature = "_td-letim0")]
    mod timer {
        use efm32_s1_hal::{
            interrupt::typelevel::{Interrupt, LETIMER0},
            pac,
        };

        pub const NAME: &str = "LETIMER0";
        pub const BITS: u32 = 16;
        /// `COMP0`
        pub const ALARM: u32 = 1 << 0;
        /// `COMP1`
        pub const HALF: u32 = 1 << 1;
        /// `UF`
        pub const WRAP: u32 = 1 << 2;

        /// The counter counts down, and the time is 0 when it is
        #[inline(always)]
        pub fn low() -> u64 {
            u64::from(pac::LETIMER0.cnt().read().cnt().wrapping_neg())
        }

        pub fn set_low(low: u64) {
            pac::LETIMER0
                .cnt()
                .write(|w| w.set_cnt((low as u16).wrapping_neg()));
        }

        pub fn set_alarm(low: u64) {
            pac::LETIMER0
                .comp(0)
                .write(|w| w.set_comp((low as u16).wrapping_neg()));
        }

        #[inline(always)]
        pub fn flags() -> u32 {
            pac::LETIMER0.if_().read().0
        }

        pub fn clear(flags: u32) {
            pac::LETIMER0
                .ifc()
                .write_value(pac::letimer::regs::Ifs(flags));
        }

        /// Whether the time driver gets its interrupt
        pub fn set_interrupt(enabled: bool) {
            match enabled {
                // SAFETY: the handler of the time driver is always there
                true => unsafe { LETIMER0::enable() },
                false => LETIMER0::disable(),
            }
        }
    }

    #[cfg(feature = "_td-rtcc")]
    mod timer {
        use efm32_s1_hal::{
            interrupt::typelevel::{Interrupt, RTCC},
            pac,
        };

        pub const NAME: &str = "RTCC";
        pub const BITS: u32 = 32;
        /// `CC0`
        pub const ALARM: u32 = 1 << 1;
        /// `CC1`
        pub const HALF: u32 = 1 << 2;
        /// `OF`
        pub const WRAP: u32 = 1 << 0;

        #[inline(always)]
        pub fn low() -> u64 {
            u64::from(pac::RTCC.cnt().read())
        }

        pub fn set_low(low: u64) {
            pac::RTCC.cnt().write_value(low as u32);
        }

        pub fn set_alarm(low: u64) {
            pac::RTCC.cc(0).ccv().write_value(low as u32);
        }

        #[inline(always)]
        pub fn flags() -> u32 {
            pac::RTCC.if_().read().0
        }

        pub fn clear(flags: u32) {
            pac::RTCC.ifc().write_value(pac::rtcc::regs::Ifs(flags));
        }

        /// Whether the time driver gets its interrupt
        pub fn set_interrupt(enabled: bool) {
            match enabled {
                // SAFETY: the handler of the time driver is always there
                true => unsafe { RTCC::enable() },
                false => RTCC::disable(),
            }
        }
    }

    pub use timer::*;
}

/// The time of the driver next to its counter
mod ticks {
    use super::raw;
    use cortex_m::peripheral::DWT;
    use embassy_time::Instant;

    /// The bits of the time which the counter has
    pub const MASK: u64 = (1 << raw::BITS) - 1;
    /// The time drivers count these: half of the range of the counter
    pub const HALF: u64 = 1 << (raw::BITS - 1);

    pub fn now() -> u64 {
        Instant::now().as_ticks()
    }

    /// Wait for the next tick, and return the low bits of its time
    #[inline(always)]
    pub fn next_tick() -> u64 {
        let before = raw::low();
        loop {
            let low = raw::low();
            if low != before {
                return low;
            }
        }
    }

    /// Core clock cycles of a tick
    pub fn tick_cycles() -> u32 {
        next_tick();
        let start = DWT::cycle_count();
        for _ in 0..8 {
            next_tick();
        }
        DWT::cycle_count().wrapping_sub(start) / 8
    }

    /// `a - b` for two values of the counter
    pub fn diff(a: u64, b: u64) -> i64 {
        let diff = a.wrapping_sub(b) & MASK;
        if diff >= HALF {
            diff as i64 - (MASK as i64 + 1)
        } else {
            diff as i64
        }
    }

    /// Wait for about `cycles` core clock cycles, in steps of one
    #[inline(never)]
    pub fn delay_cycles(cycles: u32) {
        match cycles % 3 {
            0 => {}
            1 => cortex_m::asm::nop(),
            _ => {
                cortex_m::asm::nop();
                cortex_m::asm::nop();
            }
        }
        // A round takes 3 cycles, and it does one more than half of the number
        cortex_m::asm::delay(cycles / 3 * 2);
    }

    /// Move the counter forward to the time `target`, in the same half period
    pub fn jump_to(target: u64) {
        // Not while the counter changes
        next_tick();
        let from = now();
        defmt::assert!(
            target > from + 2 && target / HALF == from / HALF,
            "can't jump from {} to {}",
            from,
            target
        );
        raw::set_low(target & MASK);
        let after = now();
        defmt::assert!(
            (target..=target + 2).contains(&after),
            "jumped from {} to {} instead of {}",
            from,
            after,
            target
        );
    }

    /// Jump to 4 ticks before the next half period, and return the time at which that begins
    pub fn before_boundary() -> u64 {
        let boundary = (now() / HALF + 1) * HALF;
        jump_to(boundary - 4);
        boundary
    }

    /// Read the flags and then the counter, until `flag` is set
    ///
    /// Returns what the counter showed then, as its difference to `target`, and for how many core clock cycles the
    /// counter had already shown `target` before.
    #[inline(never)]
    pub fn watch(flag: u32, target: u64) -> (i64, u32) {
        let mut reached = None;
        loop {
            let flags = raw::flags();
            let low = raw::low();
            let cycles = DWT::cycle_count();
            if flags & flag != 0 {
                return (
                    diff(low, target),
                    reached.map_or(0, |reached| cycles.wrapping_sub(reached)),
                );
            }
            if reached.is_none() && diff(low, target) >= 0 {
                reached = Some(cycles);
            }
        }
    }
}

#[embedded_test::tests]
mod tests {
    use crate::{
        raw,
        ticks::{
            before_boundary, delay_cycles, jump_to, next_tick, now, tick_cycles, watch, HALF, MASK,
        },
    };
    use cortex_m::peripheral::DWT;
    use defmt::{assert, assert_eq, info};
    use efm32_s1_hal::{
        cmu::{ClockConfig, Cmu},
        emu::WakeGuard,
        Peripherals,
    };
    use embassy_futures::select::select;
    use embassy_time::{Instant, Timer, TICK_HZ};
    use testsuite::time::{clock_config, delay_error_ppm, other_source};

    /// The HAL as the other tests have it, and the cycle counter
    fn setup() -> Peripherals {
        testsuite::enable_cycle_counter();
        let p = testsuite::init();
        // `probe-rs` finds no logs at all if the chip already sleeps in EM2 when it looks for them: at least 100 ms
        cortex_m::asm::delay(testsuite::CORE_CLOCK_MAX / 10);
        p
    }

    /// The internal oscillator with the tick rate is used by default: the LFRCO (datasheet: up to 7 %) or the ULFRCO (up
    /// to 12 %). The core clock may come from the HFRCO (2.5 %).
    #[test]
    #[timeout(5)]
    async fn default_clock() {
        let limit = match TICK_HZ {
            1_000 => 150_000,
            _ => 105_000,
        };
        assert!(delay_error_ppm(None).await < limit);
    }

    /// `init()` refuses a clock which doesn't match the tick rate of the time driver
    #[test]
    #[should_panic]
    #[timeout(5)]
    fn mismatched_clock() {
        efm32_s1_hal::init(efm32_s1_hal::Config {
            clocks: clock_config(Some(other_source())),
            ..Default::default()
        });
    }

    /// The clock builder leaves the clock of the time driver alone: with another oscillator, the time would pass at
    /// another speed
    #[test]
    #[timeout(20)]
    fn clock_stays() {
        let p = setup();
        let clocks = Cmu::new(p.Cmu).freeze();
        // Ticks in a second of the core clock
        let rate = || {
            next_tick();
            let (start, cycles) = (now(), DWT::cycle_count());
            while DWT::cycle_count().wrapping_sub(cycles) < clocks.hf_core_clk() / 10 {}
            (now() - start) * 10
        };
        let before = rate();

        // An oscillator with another frequency, for both timers
        let other = other_source();
        let changed = Cmu::new(testsuite::uart::steal().Cmu)
            .with_config(&ClockConfig {
                lfa: Some(other),
                lfe: Some(other),
                ..testsuite::clock_config()
            })
            .freeze();

        let after = rate();
        info!(
            "ticks per second: {} before, {} after the clocks were set to {}",
            before, after, other
        );
        assert!(before.abs_diff(TICK_HZ) < TICK_HZ / 5);
        assert!(
            after.abs_diff(TICK_HZ) < TICK_HZ / 5,
            "the time driver counts {} ticks per second instead of {}",
            after,
            TICK_HZ
        );

        // Only the clock of the other timer has changed
        let lfa = changed.lfa_clk().map(|clock| clock.frequency());
        let lfe = changed.lfe_clk().map(|clock| clock.frequency());
        #[cfg(feature = "_td-letim0")]
        let (kept, set) = (lfa, lfe);
        #[cfg(feature = "_td-rtcc")]
        let (kept, set) = (lfe, lfa);
        assert_eq!(kept.map(u64::from), Some(TICK_HZ));
        assert_eq!(set, Some(other.frequency()));
    }

    /// The time drivers rely on this: once a flag of the timer is set, the counter shows the value which sets it. A flag
    /// which is early would make `now()` jump ahead by the whole range of the counter, until the counter follows.
    #[test]
    #[timeout(60)]
    fn flags_are_not_early() {
        /// How often a flag came before the counter showed its value, with it, less than half a tick later, and later
        /// than that
        #[derive(Default, defmt::Format)]
        struct Seen {
            early: u32,
            at_once: u32,
            later: u32,
            tick_later: u32,
            /// The longest time for which the counter showed the value before the flag came, in core clock cycles
            max_cycles: u32,
            /// What the counter showed when the flag came, as the difference to the value
            min_diff: i64,
            max_diff: i64,
        }

        impl Seen {
            fn add(&mut self, (diff, cycles): (i64, u32), tick: u32) {
                if diff < 0 {
                    self.early += 1;
                } else if cycles == 0 {
                    self.at_once += 1;
                } else if cycles < tick / 2 {
                    self.later += 1;
                } else {
                    self.tick_later += 1;
                }
                self.max_cycles = self.max_cycles.max(cycles);
                self.min_diff = self.min_diff.min(diff);
                self.max_diff = self.max_diff.max(diff);
            }
        }

        let _p = setup();
        let tick = tick_cycles();
        info!(
            "{}: {} Hz, {} core clock cycles per tick",
            raw::NAME,
            TICK_HZ,
            tick
        );
        let mut alarm = Seen::default();
        let mut half = Seen::default();
        let mut wrap = Seen::default();

        // The time driver would clear the flags
        raw::set_interrupt(false);
        for i in 0..200 {
            let target = (next_tick() + 3) & MASK;
            raw::set_alarm(target);
            raw::clear(raw::ALARM);
            delay_cycles(i % 61);
            alarm.add(watch(raw::ALARM, target), tick);
        }
        raw::clear(raw::ALARM);

        for i in 0..100 {
            next_tick();
            raw::set_low(HALF - 4);
            delay_cycles(i % 61);
            half.add(watch(raw::HALF, HALF), tick);

            next_tick();
            raw::set_low(MASK - 3);
            delay_cycles(i % 61);
            wrap.add(watch(raw::WRAP, 0), tick);

            // The time driver counts these two half periods
            raw::set_interrupt(true);
            cortex_m::asm::delay(64);
            raw::set_interrupt(false);
        }
        raw::set_interrupt(true);

        info!("alarm: {}", alarm);
        info!("half period: {}", half);
        info!("wrap: {}", wrap);
        assert_eq!(now() / HALF, 200);
        assert_eq!([alarm.early, half.early, wrap.early], [0, 0, 0]);
    }

    /// The time goes on by a few ticks from one call to the next, also where the counter is at half of its range and
    /// where it wraps, with the interrupt of the time driver and without it
    #[test]
    #[timeout(60)]
    fn now_never_goes_back() {
        let _p = setup();
        // The interrupt handler may run between two calls
        let max_step = TICK_HZ / 300 + 2;
        let cross = |boundary: u64| {
            let mut last = now();
            assert!(last < boundary);
            while last < boundary + 3 {
                let next = now();
                assert!(
                    next >= last && next - last <= max_step,
                    "the time went from {} to {} around {}",
                    last,
                    next,
                    boundary
                );
                last = next;
            }
        };

        for i in 0..200 {
            for j in 0..2 {
                let boundary = before_boundary();
                if (i + j) % 2 == 0 {
                    cross(boundary);
                } else {
                    // The time driver has counted the half period only after this
                    critical_section::with(|_| cross(boundary));
                }
                let after = now();
                assert!(
                    after >= boundary + 3 && after <= boundary + 3 + 2 * max_step,
                    "the time is {} after {}",
                    after,
                    boundary
                );
            }
        }
        assert_eq!(now() / HALF, 400);
    }

    /// A timer which is due in a few ticks isn't missed, whenever in a tick it's set. A missed one would only fire when
    /// the next half period begins, or never.
    #[test]
    #[timeout(240)]
    async fn short_alarms() {
        let _p = setup();
        let tick = tick_cycles();
        // 20 ms
        let limit = TICK_HZ / 50 + 2;
        // Every moment of a tick at which the timer can be set. With ticks of 1 ms, only the ones around the next tick
        let (phases, step, lengths, passes) = if tick < 4_000 {
            (0..tick + tick / 8, 1, 3, 3)
        } else {
            (tick - 6_000..tick + 300, 3, 2, 1)
        };

        for stay_awake in [false, true] {
            let _guard = stay_awake.then(WakeGuard::new);
            // Late by 0, 1, 2, 3, 4 ticks, and by more
            let mut late = [0u32; 6];
            let mut worst = 0;
            for _ in 0..passes {
                for length in 1..=lengths {
                    for phase in phases.clone().step_by(step) {
                        next_tick();
                        delay_cycles(phase);
                        let at = now() + length;
                        Timer::at(Instant::from_ticks(at)).await;
                        let ticks = now() - at;
                        late[ticks.min(5) as usize] += 1;
                        worst = worst.max(ticks);
                    }
                }
            }
            info!(
                "only EM1: {}, late by 0 to 4 ticks, and by more: {}, at most {}",
                stay_awake, late, worst
            );
            assert!(worst <= limit, "a timer was {} ticks late", worst);
        }
    }

    /// Timers which are due after the counter is at half of its range or has wrapped, also several times
    #[test]
    #[timeout(120)]
    async fn alarms_across_half_periods() {
        let _p = setup();
        // 20 ms
        let limit = TICK_HZ / 50 + 2;
        let check = |at: u64| {
            let late = now() - at;
            assert!(
                late <= limit,
                "the timer for {} was {} ticks late",
                at,
                late
            );
            late
        };

        // Set shortly before a half period, and due when it begins or after that
        let mut worst = 0;
        for _ in 0..40 {
            for after in [0, 1, 2, 3, 8, 40] {
                let at = before_boundary() + after;
                Timer::at(Instant::from_ticks(at)).await;
                worst = worst.max(check(at));
            }
        }
        info!(
            "set before a half period: at most {} ticks late, the time is {}",
            worst,
            now()
        );

        // Around 3/4 of the range of the counter, from where on the time drivers enable the interrupt of the alarm later.
        // And further ahead than the counter can count
        for ahead in [
            HALF + HALF / 2 - 0x100,
            HALF + HALF / 2 + 0x100,
            2 * HALF + 0x100,
            5 * HALF + HALF / 2,
        ] {
            let mut worst = 0;
            for _ in 0..10 {
                let at = now() + ahead;
                let advance = async {
                    // The timer was polled before this, so the alarm is set
                    while (now() / HALF + 1) * HALF <= at {
                        let boundary = before_boundary();
                        while now() < boundary + 2 {}
                    }
                    if at > now() + 16 {
                        jump_to(at - 6);
                    }
                    core::future::pending::<()>().await
                };
                select(Timer::at(Instant::from_ticks(at)), advance).await;
                worst = worst.max(check(at));
            }
            info!("{} ticks ahead: at most {} ticks late", ahead, worst);
        }
    }
}
