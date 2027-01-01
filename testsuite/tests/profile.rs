//! Profiler tests
//!
//! The time driver runs from the LFRCO, and the core maybe from the HFRCO, so their times differ by up to 10 % (datasheet).

#![no_std]
#![no_main]
// Each part of the profiler has its feature, and a test only exists with the parts which it needs
#![cfg_attr(not(feature = "profile"), allow(dead_code, unused_imports))]

use core::{
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    time::Duration,
};
#[cfg(feature = "profile-tasks")]
use efm32_s1_hal::profile::Task;
use efm32_s1_hal::{
    bind_interrupts,
    cmu::{Cmu, LfClockSource},
    interrupt, peripherals, profile, rtcc, timer, Peri,
};
use embassy_executor::{InterruptExecutor, Spawner};
use embassy_time::{Instant, Ticker};
use testsuite::executor;

static INTERRUPT_EXECUTOR: InterruptExecutor = InterruptExecutor::new();

struct InterruptExecutorHandler;

impl interrupt::typelevel::Handler<interrupt::typelevel::CRYOTIMER> for InterruptExecutorHandler {
    unsafe fn on_interrupt() {
        INTERRUPT_EXECUTOR.on_interrupt();
    }
}

/// Works for 2 ms, and doesn't wake up a task
struct WorkHandler;

static WORK_INTERRUPTS: AtomicU32 = AtomicU32::new(0);

impl interrupt::typelevel::Handler<interrupt::typelevel::TIMER0> for WorkHandler {
    unsafe fn on_interrupt() {
        work(2);
        WORK_INTERRUPTS.fetch_add(1, Relaxed);
    }
}

/// Wakes up no task
struct TickHandler;

/// What the [`TickHandler`] does, and how often it ran
static TICK_MODE: AtomicU32 = AtomicU32::new(TICK_ONLY);
static TICKS: AtomicU32 = AtomicU32::new(0);
const TICK_ONLY: u32 = 0;
/// The next sleep is of the other kind than the one before
const TICK_SWITCHES_SLEEP: u32 = 1;
/// The script of the live view wants to read the trace, once
const TICK_ASKS_FOR_READ: u32 = 2;
/// The handler takes this many cycles more
const TICK_WORKS: u32 = 3;
const TICK_WORK: u32 = 4000;
/// The handler notes the last word of the trace, as somebody would find it if the handler never ended
const TICK_LOOKS: u32 = 4;
static TICK_SAW: AtomicU32 = AtomicU32::new(0);

impl interrupt::typelevel::Handler<interrupt::typelevel::RTCC> for TickHandler {
    unsafe fn on_interrupt() {
        let ticks = TICKS.fetch_add(1, Relaxed);
        match TICK_MODE.load(Relaxed) {
            TICK_SWITCHES_SLEEP => set_deep_sleep(ticks.is_multiple_of(2)),
            #[cfg(feature = "profile-trace")]
            TICK_ASKS_FOR_READ => {
                trace::header().read_at.store(1, Relaxed);
                TICK_MODE.store(TICK_ONLY, Relaxed);
            }
            TICK_WORKS => cortex_m::asm::delay(TICK_WORK),
            #[cfg(feature = "profile-trace")]
            TICK_LOOKS => TICK_SAW.store(trace::last_word(), Relaxed),
            _ => {}
        }
    }
}

bind_interrupts!(struct Irqs {
    CRYOTIMER => InterruptExecutorHandler;
    RTCC => TickHandler, rtcc::InterruptHandler;
    TIMER0 => WorkHandler, timer::InterruptHandler<peripherals::Timer0>;
});

/// Runs once, so that the profiler knows it
#[embassy_executor::task(pool_size = 16)]
async fn idler() {
    core::future::pending().await
}

/// Work for some time, in each period
#[embassy_executor::task(pool_size = 20)]
async fn worker(period_ms: u64, work_ms: u64) {
    let mut ticker = Ticker::every(embassy_time::Duration::from_millis(period_ms));
    loop {
        ticker.next().await;
        work(work_ms);
    }
}

fn work(ms: u64) {
    let end = Instant::now() + embassy_time::Duration::from_millis(ms);
    while Instant::now() < end {}
}

#[cfg(feature = "profile-tasks")]
fn task(id: u32) -> Task {
    defmt::unwrap!(profile::tasks().find(|task| task.id == id))
}

/// The trace as `tools/live/live.py` sees it, see `src/profile/trace.rs` of the HAL
#[cfg(feature = "profile-trace")]
mod trace {
    use super::*;

    #[repr(C)]
    pub struct Header {
        pub magic: AtomicU32,
        pub events: AtomicU32,
        pub capacity: AtomicU32,
        pub written: AtomicU32,
        pub tick_hz: AtomicU32,
        pub core_clock: AtomicU32,
        pub counter: AtomicU32,
        pub direction: AtomicU32,
        pub next_alarm: AtomicU32,
        pub read_at: AtomicU32,
        pub is_new: AtomicU32,
        pub sync: AtomicU32,
        pub usarts: AtomicU32,
        pub reading: AtomicU32,
        pub tasks: [AtomicU32; profile::MAX_TASKS],
    }

    unsafe extern "C" {
        #[link_name = "EFM32_S1_HAL_TRACE_V7"]
        static HEADER: Header;
    }

    pub fn header() -> &'static Header {
        // SAFETY: the HAL defines it, and it's never mutably borrowed
        unsafe { &HEADER }
    }

    /// What the header starts with once the trace was started, and what the script calls the program with
    pub const MAGIC: u32 = 0x7ACE_0007;

    pub const WAKE_UP: u32 = 1;
    pub const WAKE_UP_DEEP: u32 = 2;
    pub const SLEEP: u32 = 3;
    pub const TASK_START: u32 = 4;
    pub const TASK_END: u32 = 5;
    pub const INTERRUPT_START: u32 = 6;
    pub const INTERRUPT_END: u32 = 7;
    pub const STAMP: u32 = 8;
    pub const TICK: u32 = 9;
    pub const BLOCKERS: u32 = 10;
    pub const BLOCKER: u32 = 11;
    pub const SLEEP_DEEP: u32 = 12;
    /// A handler or a poll which wrote nothing else: the word of its start, which its end has changed
    pub const INTERRUPT: u32 = 13;
    pub const TASK: u32 = 14;

    /// The newest word of the buffer, as it is
    pub fn last_word() -> u32 {
        let index =
            header().written.load(Relaxed).wrapping_sub(1) % header().capacity.load(Relaxed);
        let word = (header().events.load(Relaxed) + 4 * index) as *const AtomicU32;
        // SAFETY: the buffer has `capacity` words
        unsafe { &*word }.load(Relaxed)
    }

    /// The kind and the value of the words in the buffer
    pub fn words() -> impl Iterator<Item = (u32, u32)> {
        let written = header().written.load(Relaxed);
        let capacity = header().capacity.load(Relaxed);
        (written.saturating_sub(capacity)..written).map(move |n| {
            let word = (header().events.load(Relaxed) + 4 * (n % capacity)) as *const AtomicU32;
            // SAFETY: the buffer has `capacity` words
            let word = unsafe { &*word }.load(Relaxed);
            (word >> 28, word & (u32::MAX >> 4))
        })
    }

    /// What happened at a time
    #[derive(Clone, Copy)]
    pub struct Event {
        /// Value of the cycle counter, of which the lowest 4 bits are missing
        pub cycles: u32,
        pub kind: u32,
        /// The embassy tick, the address of the task, the number of the interrupt, or what starts or stops to keep the chip in EM1
        pub value: u32,
        /// The words of `emu::blockers` after this event. Of the guards, only the time stamps have the number: `1` otherwise
        pub blockers: [u32; 4],
    }

    /// The events in the buffer, from the first one on whose time is known. The word for a whole handler or poll is two
    /// of them, its start and its end
    pub fn events() -> impl Iterator<Item = Event> {
        let (mut stamp, mut tick, mut blockers) = (None, None, [0; 4]);
        let events = words().map(move |(kind, value)| {
            match kind {
                STAMP => (stamp, tick, blockers) = (Some(value), None, [0; 4]),
                TICK => tick = Some(value),
                BLOCKERS => blockers[(value >> 26) as usize] = value & (u32::MAX >> 6),
                _ => {}
            }
            if matches!(kind, STAMP | TICK | BLOCKERS) {
                return [None, None];
            }
            let (id, time) = (value >> 20, value & 0xF_FFFF);
            // How long it took is above the time of its start
            let (kind, time, took) = match kind {
                INTERRUPT => (INTERRUPT_START, time & 0x1FFF, Some(time >> 13)),
                TASK => (TASK_START, time & 0x1FFF, Some(time >> 13)),
                _ => (kind, time, None),
            };
            let Some(before) = stamp else {
                return [None, None];
            };
            let now = before.wrapping_add(time);
            // The next event counts from its end
            stamp = Some(now.wrapping_add(took.unwrap_or(0)));
            let value = match kind {
                WAKE_UP | WAKE_UP_DEEP | SLEEP | SLEEP_DEEP => {
                    // Each one counts from the one before
                    let now = defmt::unwrap!(tick, "no tick before {}", kind) + id;
                    tick = Some(now);
                    now
                }
                TASK_START | TASK_END => header().tasks[id as usize].load(Relaxed),
                INTERRUPT_START | INTERRUPT_END => id,
                BLOCKER => {
                    let (word, bit, is_on) = ((id >> 5 & 3) as usize, 1 << (id & 31), id >> 7);
                    blockers[word] = match (word, is_on) {
                        (3, _) => is_on,
                        (_, 0) => blockers[word] & !bit,
                        _ => blockers[word] | bit,
                    };
                    id
                }
                _ => defmt::panic!("word of the kind {}", kind),
            };
            let event = Event {
                cycles: now.wrapping_mul(16),
                kind,
                value,
                blockers,
            };
            let end = took.map(|took| Event {
                cycles: now.wrapping_add(took).wrapping_mul(16),
                kind: kind + 1,
                ..event
            });
            [Some(event), end]
        });
        events.flatten().flatten()
    }

    /// How many words of this kind are in the buffer
    pub fn count(kind: u32) -> usize {
        words().filter(|word| word.0 == kind).count()
    }
}

fn is_close(measured: Duration, expected_ms: u64) -> bool {
    let expected = Duration::from_millis(expected_ms);
    measured.abs_diff(expected) < expected / 8
}

/// The executor sleeps in EM2 instead of EM1
fn set_deep_sleep(enabled: bool) {
    // SAFETY: nothing else in the tests uses this core peripheral
    let mut core = unsafe { cortex_m::Peripherals::steal() };
    if enabled {
        core.SCB.set_sleepdeep();
    } else {
        core.SCB.clear_sleepdeep();
    }
}

async fn spawner() -> Spawner {
    // SAFETY: the tests only spawn tasks on the executor which they run on
    unsafe { Spawner::for_current_executor().await }
}

/// An interrupt every 7.8 ms which wakes up no task, also in EM2
fn ticks(
    rtcc: Peri<'static, peripherals::Rtcc>,
    cmu: Peri<'static, peripherals::Cmu>,
) -> rtcc::RtTimer<'static> {
    let clocks = Cmu::new(cmu).with_lfe_clk(LfClockSource::LfRco).freeze();
    let config = rtcc::Config {
        prescaler: rtcc::Prescaler::Div256,
        interrupts: rtcc::Interrupts::new(rtcc::Interrupt::CntTick),
        ..Default::default()
    };
    let mut timer = rtcc::RtTimer::new(rtcc, Irqs, defmt::unwrap!(clocks.lfe_clk()), &config);
    timer.start();
    timer
}

#[embedded_test::tests]
mod tests {
    use super::*;
    use cortex_m::peripheral::DWT;
    use defmt::{assert, assert_eq, info, unwrap};
    use efm32_s1_hal::{pac, Peripherals};
    use embassy_time::Timer;

    /// Without `deep_sleep`: the tests choose the mode with [`set_deep_sleep`]
    #[init]
    fn init() -> Peripherals {
        efm32_s1_hal::init(efm32_s1_hal::Config {
            clocks: testsuite::clock_config(),
            supply: testsuite::SUPPLY,
            ..Default::default()
        })
    }

    /// The time is split between EM0, EM1 and EM2
    #[test]
    #[cfg(feature = "profile-stats")]
    #[timeout(5)]
    async fn sleep(_p: Peripherals) {
        for deep in [false, true, false] {
            set_deep_sleep(deep);
            let mut ticker = Ticker::every(embassy_time::Duration::from_millis(10));
            ticker.next().await;
            profile::reset();
            for _ in 0..20 {
                ticker.next().await;
                work(3);
            }
            let stats = profile::stats();
            set_deep_sleep(false);
            info!("{}", stats);

            assert!(is_close(stats.total, 203));
            assert!(is_close(stats.active, 60));
            let (asleep, not_used) = if deep {
                (stats.deep_sleep, stats.sleep)
            } else {
                (stats.sleep, stats.deep_sleep)
            };
            assert!(is_close(asleep, 143));
            assert!(not_used < Duration::from_millis(5));
            assert_eq!(stats.wakeups, 20);
            assert_eq!(stats.deep_sleeps, if deep { 20 } else { 0 });
        }
    }

    /// Each task has its own time, which is part of the active time
    #[test]
    #[cfg(feature = "profile-tasks")]
    #[timeout(5)]
    async fn tasks(_p: Peripherals) {
        let tokens = [unwrap!(worker(10, 2).ok()), unwrap!(worker(20, 6).ok())];
        let ids = [tokens[0].id(), tokens[1].id()];
        for token in tokens {
            spawner().await.spawn(token);
        }
        // Between two periods
        Timer::after_millis(9).await;
        profile::reset();
        Timer::after_millis(200).await;

        for (id, polls, work_ms) in [(ids[0], 20, 2), (ids[1], 10, 6)] {
            let task = task(id);
            info!("{}", task);
            assert_eq!(task.polls, polls);
            assert!(is_close(task.active, polls as u64 * work_ms));
            assert!(is_close(task.longest_poll, work_ms));
        }
        #[cfg(feature = "profile-stats")]
        {
            let stats = profile::stats();
            info!("{}", stats);
            assert!(is_close(stats.active, 100));
            assert!(profile::tasks().map(|task| task.active).sum::<Duration>() <= stats.active);
        }
        // These two, and the test
        assert_eq!(profile::tasks().count(), 3);
    }

    /// The time in which the executor of an interrupt interrupts a task isn't counted twice
    #[test]
    #[cfg(feature = "profile-tasks")]
    #[timeout(5)]
    async fn interrupt_executor(_p: Peripherals) {
        let _ = Irqs;
        let token = unwrap!(worker(10, 4).ok());
        let id = token.id();
        INTERRUPT_EXECUTOR
            .start(pac::Interrupt::CRYOTIMER)
            .spawn(token);
        // Between two periods
        Timer::after_millis(7).await;
        profile::reset();
        work(100);
        #[cfg(feature = "profile-stats")]
        let stats = profile::stats();
        let interrupting = task(id);
        let own = unwrap!(profile::tasks().find(|task| task.id != id));
        info!("{}", interrupting);
        info!("{}", own);

        #[cfg(feature = "profile-stats")]
        {
            info!("{}", stats);
            assert!(is_close(stats.active, 100));
            assert!(stats.sleep < Duration::from_millis(10));
        }
        assert_eq!(interrupting.polls, 10);
        assert!(is_close(interrupting.active, 40));
        assert!(is_close(interrupting.longest_poll, 4));
        // The current poll counts too
        assert_eq!(own.polls, 1);
        assert!(is_close(own.active, 60));
        assert!(is_close(own.longest_poll, 60));
    }

    /// A debug probe switches off the cycle counter when it disconnects
    #[test]
    #[cfg(feature = "profile-stats")]
    #[timeout(5)]
    async fn cycle_counter_disabled(_p: Peripherals) {
        profile::reset();
        for _ in 0..10 {
            Timer::after_millis(2).await;
            work(5);
            // SAFETY: nothing else uses this core peripheral at the same time
            let mut core = unsafe { cortex_m::Peripherals::steal() };
            core.DCB.disable_trace();
            // The poll isn't measured, but it doesn't add a wrong time either
            work(5);
        }
        let stats = profile::stats();
        info!("{}", stats);

        assert!(DWT::cycle_counter_enabled());
        assert!(stats.active < Duration::from_millis(60));
        assert!(stats.total > Duration::from_millis(115));

        // It's enabled again after the next sleep
        Timer::after_millis(2).await;
        profile::reset();
        work(20);
        assert!(is_close(profile::stats().active, 20));
    }

    /// The tasks which don't fit are only part of the active time
    #[test]
    #[cfg(feature = "profile-tasks")]
    #[timeout(5)]
    async fn too_many_tasks(_p: Peripherals) {
        for _ in 0..20 {
            spawner().await.spawn(unwrap!(worker(50, 1).ok()));
        }
        Timer::after_millis(10).await;
        profile::reset();
        Timer::after_millis(100).await;
        #[cfg(feature = "profile-stats")]
        let stats = profile::stats();

        assert_eq!(profile::tasks().count(), profile::MAX_TASKS);
        let active = profile::tasks().map(|task| task.active).sum::<Duration>();
        // Two polls of the 15 which fit next to the test
        assert!(is_close(active, 30));
        #[cfg(feature = "profile-stats")]
        {
            info!("{}", stats);
            assert!(is_close(stats.active, 40));
            assert!(active < stats.active);
        }
    }

    /// Interrupts count as active time, also if they don't wake up a task
    #[test]
    #[cfg(all(feature = "profile-stats", feature = "profile-interrupts"))]
    #[timeout(5)]
    async fn interrupts(p: Peripherals) {
        let mut timer = timer::Timer::new(
            p.Timer0,
            Irqs,
            // Every 8 to 21 ms, depending on the clock
            &timer::Config {
                prescaler: timer::Prescaler::Div1024,
                top: 400,
                interrupts: timer::Interrupts::new(timer::Interrupt::Overflow),
                ..Default::default()
            },
        );
        timer.start();
        profile::reset();
        Timer::after_millis(200).await;
        let stats = profile::stats();
        timer.stop();
        let interrupts = WORK_INTERRUPTS.load(Relaxed);
        info!("{}, {} interrupts", stats, interrupts);

        assert!(interrupts >= 8);
        assert!(is_close(stats.active, 2 * interrupts as u64));
        assert_eq!(stats.wakeups, 1);
    }

    /// The events are complete and in the right order
    #[test]
    #[cfg(feature = "profile-trace")]
    #[timeout(5)]
    async fn trace(_p: Peripherals) {
        static TRACE: profile::TraceBuffer<128> = profile::TraceBuffer::new();
        let token = unwrap!(worker(10, 3).ok());
        let worker = token.id();
        spawner().await.spawn(token);

        for deep in [false, true] {
            set_deep_sleep(deep);
            // Between two periods
            Timer::after_millis(5).await;
            profile::start_trace(&TRACE);
            Timer::after_millis(50).await;
            set_deep_sleep(false);

            let header = trace::header();
            assert_eq!(header.magic.load(Relaxed), trace::MAGIC);
            assert_eq!(header.tick_hz.load(Relaxed) as u64, embassy_time::TICK_HZ);
            let core_clock = header.core_clock.load(Relaxed);
            let written = header.written.load(Relaxed);
            info!("{} words", written);
            assert!(written < header.capacity.load(Relaxed));
            // It starts with the time
            assert_eq!(unwrap!(trace::words().next()).0, trace::STAMP);
            assert_eq!(header.sync.load(Relaxed), 0);

            // Whatever runs, with the interrupted ones below it
            let (mut running, mut count) = ([(0, 0, 0); 4], 0);
            let (mut is_awake, mut last_tick, mut polls, mut wakeups) = (false, 0, 0, [0; 2]);
            let (mut last_cycles, mut last_kind) = (None, trace::STAMP);
            for trace::Event {
                cycles,
                kind,
                value,
                blockers,
            } in trace::events()
            {
                // An event takes hundreds of cycles
                assert!(cycles.wrapping_sub(last_cycles.unwrap_or(cycles)) < core_clock);
                last_cycles = Some(cycles);
                match kind {
                    trace::WAKE_UP | trace::WAKE_UP_DEEP | trace::SLEEP | trace::SLEEP_DEEP => {
                        let is_sleep = matches!(kind, trace::SLEEP | trace::SLEEP_DEEP);
                        assert_eq!(is_awake, is_sleep);
                        assert_eq!(count, 0);
                        // A poll without a task isn't part of the trace, unless it has ended a sleep in EM2
                        assert!(last_kind != trace::WAKE_UP);
                        assert!(value >= last_tick);
                        last_tick = value;
                        is_awake = !is_awake;
                        if is_awake {
                            wakeups[usize::from(kind == trace::WAKE_UP_DEEP)] += 1;
                        } else {
                            // The sleep says which kind it is. The tests run without `Config::deep_sleep`, which is the
                            // bit 25 of the second word, whatever they do to the mode themselves
                            assert_eq!(kind == trace::SLEEP_DEEP, deep);
                            assert_eq!(blockers, [0, 1 << 25, 0, 0]);
                        }
                    }
                    trace::TASK_START | trace::INTERRUPT_START => {
                        assert!(is_awake);
                        running[count] = (cycles, kind, value);
                        count += 1;
                    }
                    // The trace starts while this task runs
                    trace::TASK_END if count == 0 => assert_eq!(polls, 0),
                    trace::TASK_END | trace::INTERRUPT_END => {
                        count -= 1;
                        let (start, start_kind, start_value) = running[count];
                        assert_eq!((start_kind + 1, start_value), (kind, value));
                        if kind == trace::TASK_END && value == worker {
                            polls += 1;
                            let time =
                                cycles.wrapping_sub(start) as u64 * 1_000_000 / core_clock as u64;
                            assert!(is_close(Duration::from_micros(time), 3));
                        }
                    }
                    _ => defmt::panic!("event {}", kind),
                }
                last_kind = kind;
            }
            info!("{} polls, wakeups from EM1 and EM2: {}", polls, wakeups);
            assert_eq!(polls, 5);
            // The last event is the start of this poll
            assert_eq!(count, 1);
            assert_eq!(wakeups[1] > 0, deep);
            // The time between two events is short enough
            let stamps = trace::words().filter(|word| word.0 == trace::STAMP).count();
            assert_eq!(stamps, 1);
        }
    }

    /// A task which another task has woken up runs at once, and the CPU doesn't sleep before it
    #[test]
    #[cfg(any(feature = "profile-stats", feature = "profile-trace"))]
    #[timeout(5)]
    async fn tasks_in_a_row(_p: Peripherals) {
        #[cfg(feature = "profile-trace")]
        {
            static TRACE: profile::TraceBuffer<128> = profile::TraceBuffer::new();
            profile::start_trace(&TRACE);
        }
        profile::reset();
        for _ in 0..20 {
            embassy_futures::yield_now().await;
        }

        #[cfg(feature = "profile-stats")]
        {
            let stats = profile::stats();
            info!("{}", stats);
            assert_eq!(stats.wakeups, 0);
        }
        #[cfg(feature = "profile-trace")]
        {
            // The trace starts with a wake-up
            let sleeps = [
                trace::WAKE_UP,
                trace::WAKE_UP_DEEP,
                trace::SLEEP,
                trace::SLEEP_DEEP,
            ];
            let is_sleep = |event: &trace::Event| sleeps.contains(&event.kind);
            assert_eq!(trace::events().filter(is_sleep).count(), 1);
            let starts = trace::events().filter(|event| event.kind == trace::TASK_START);
            assert_eq!(starts.count(), 20);
            // A poll which writes nothing else is one word: the one of its start, which its end has changed. Not the
            // one in which the trace has started, whose start isn't there, nor this one, which hasn't ended
            let words = [trace::TASK, trace::TASK_START, trace::TASK_END];
            assert_eq!(words.map(trace::count), [19, 1, 1]);
        }
    }

    /// After an interrupt which wakes up no task, the executor polls without one. That's nothing for the profiler, unless
    /// it shows that a sleep in EM2 is over, or that the next sleep is of another kind than the last one: without
    /// `profile-interrupts`, nothing else tells
    #[test]
    #[cfg(feature = "profile-stats")]
    #[timeout(5)]
    async fn sleeps_without_a_task(p: Peripherals) {
        let _timer = ticks(p.Rtcc, p.Cmu);
        for mode in [TICK_ONLY, TICK_SWITCHES_SLEEP] {
            set_deep_sleep(mode == TICK_ONLY);
            Timer::after_millis(1).await;
            TICK_MODE.store(mode, Relaxed);
            profile::reset();
            let before = TICKS.load(Relaxed);
            Timer::after_millis(400).await;
            let stats = profile::stats();
            let ticks = TICKS.load(Relaxed) - before;
            TICK_MODE.store(TICK_ONLY, Relaxed);
            set_deep_sleep(false);
            info!("{}, {} interrupts", stats, ticks);

            assert!((49..=53).contains(&ticks));
            assert!(is_close(stats.total, 400));
            assert!(stats.active < Duration::from_millis(5));
            assert_eq!(stats.wakeups, 1);
            if mode == TICK_ONLY {
                // Each of them ends a sleep, and so does the timer of the test
                assert!((ticks..=ticks + 1).contains(&stats.deep_sleeps));
                assert!(stats.sleep < Duration::from_millis(5));
            } else {
                assert!((ticks / 2 - 1..=ticks / 2 + 1).contains(&stats.deep_sleeps));
                assert!(is_close(stats.sleep, 200));
                assert!(is_close(stats.deep_sleep, 200));
            }
        }
    }

    /// The script of the live view also gets its turn before a sleep which follows an interrupt handler
    #[test]
    #[cfg(all(feature = "profile-trace", feature = "profile-interrupts"))]
    #[timeout(5)]
    async fn trace_wait_after_interrupt(p: Peripherals) {
        static TRACE: profile::TraceBuffer<128> = profile::TraceBuffer::new();
        profile::start_trace(&TRACE);
        let _timer = ticks(p.Rtcc, p.Cmu);
        let read_at = &trace::header().read_at;

        set_deep_sleep(true);
        TICK_MODE.store(TICK_ASKS_FOR_READ, Relaxed);
        Timer::after_millis(100).await;
        set_deep_sleep(false);
        // It has waited for 50 ms, and tries again later. The task had already let the CPU sleep
        assert_eq!(TICK_MODE.load(Relaxed), TICK_ONLY);
        assert!(read_at.load(Relaxed) > 1);
    }

    /// The script of the live view never stops the CPU, and can't reach the memory of an EFM32PG1B which sleeps in EM2. It
    /// calls the program through a register of the debug hardware, and the program then waits for it before it sleeps
    #[test]
    #[cfg(feature = "profile-trace")]
    #[timeout(5)]
    async fn trace_call() {
        static TRACE: profile::TraceBuffer<128> = profile::TraceBuffer::new();
        // SAFETY: nothing else uses this register while the CPU runs
        let dcb = unsafe { &*cortex_m::peripheral::DCB::PTR };
        let read_at = &trace::header().read_at;
        set_deep_sleep(true);

        // A program without a trace doesn't answer, and leaves the call for later
        unsafe { dcb.dcrdr.write(trace::MAGIC) };
        Timer::after_millis(20).await;
        assert_eq!(dcb.dcrdr.read(), trace::MAGIC);
        assert_eq!(read_at.load(Relaxed), 0);

        // Another value is no call
        profile::start_trace(&TRACE);
        unsafe { dcb.dcrdr.write(trace::MAGIC + 1) };
        Timer::after_millis(20).await;
        assert_eq!(dcb.dcrdr.read(), trace::MAGIC + 1);
        assert_eq!(read_at.load(Relaxed), 0);

        unsafe { dcb.dcrdr.write(trace::MAGIC) };
        Timer::after_millis(100).await;
        set_deep_sleep(false);
        // The call is answered once. The program has waited for 50 ms instead of sleeping, and tries again later
        assert_eq!(dcb.dcrdr.read(), 0);
        assert!(read_at.load(Relaxed) > 1);
    }

    /// Whatever starts is in the trace from then on: somebody who looks at the trace of a program which hangs in an
    /// interrupt handler or in a task finds that one as the last thing which has started. So a handler has a word when
    /// it starts, and so has a poll of a task. Only its end makes one word of the two, if it can
    #[test]
    #[cfg(all(feature = "profile-trace", feature = "profile-interrupts"))]
    #[timeout(5)]
    async fn trace_interrupts(p: Peripherals) {
        static TRACE: profile::TraceBuffer<128> = profile::TraceBuffer::new();
        let _timer = ticks(p.Rtcc, p.Cmu);
        let rtcc = pac::Interrupt::RTCC as u32;

        for mode in [TICK_LOOKS, TICK_WORKS] {
            TICK_MODE.store(mode, Relaxed);
            TICK_SAW.store(0, Relaxed);
            profile::start_trace(&TRACE);
            Timer::after_millis(50).await;
            // This poll is in the trace before it ends
            let polls = [trace::TASK_START, trace::TASK_END, trace::TASK];
            let tasks = trace::words().filter(|word| polls.contains(&word.0));
            assert_eq!(unwrap!(tasks.last()).0, trace::TASK_START);

            if mode == TICK_LOOKS {
                // While the handler runs, the newest word is the one of its start
                let saw = TICK_SAW.load(Relaxed);
                assert_eq!(
                    (saw >> 28, saw >> 20 & 0xFF),
                    (trace::INTERRUPT_START, rtcc)
                );
            }
            let (mut count, mut from_sleep, mut start, mut last) = (0, 0, None, None);
            for event in trace::events() {
                match (event.kind, event.value) {
                    (trace::INTERRUPT_START, number) if number == rtcc => {
                        assert!(start.is_none());
                        start = Some(event.cycles);
                        if let Some((trace::WAKE_UP, cycles)) = last {
                            // The CPU woke up for this handler, which the profiler noticed just before it
                            from_sleep += 1;
                            let since = event.cycles.wrapping_sub(cycles);
                            assert!(since < 500, "{} cycles", since);
                        }
                    }
                    (trace::INTERRUPT_END, number) if number == rtcc => {
                        count += 1;
                        let took = event.cycles.wrapping_sub(unwrap!(start.take()));
                        // What the handlers and the profiler take anyway, and the work, which is slower with a wait
                        // state of the flash
                        let expected = match mode {
                            TICK_WORKS => TICK_WORK..4 * TICK_WORK + 2000,
                            _ => 50..2000,
                        };
                        assert!(expected.contains(&took), "{} cycles", took);
                    }
                    _ => {}
                }
                last = Some((event.kind, event.cycles));
            }
            // One every 7.8 ms, while the task sleeps
            info!("{} interrupts, {} from sleep", count, from_sleep);
            assert!((5..=7).contains(&count));
            assert!(from_sleep >= 4);
            // The end of a short handler changes the word of its start into the one for both, so that the probe has one
            // word less to read. A longer one doesn't fit there, and its end has its own word
            let whole = trace::words()
                .filter(|&(kind, value)| kind == trace::INTERRUPT && value >> 20 == rtcc)
                .count();
            assert_eq!(whole, if mode == TICK_LOOKS { count } else { 0 });
        }
    }

    /// The time of an executor starts with its first task, also if another one has interrupted it before that. Each
    /// task only gets the time in which nothing has interrupted it
    #[test]
    #[cfg(feature = "profile-tasks")]
    #[timeout(5)]
    async fn nested_polls(_p: Peripherals) {
        const OUTER: u32 = executor::TASK;
        const INNER: u32 = executor::TASK + 4;

        profile::reset();
        work(2);
        // The executor of an interrupt, and one of another interrupt before it has found its task
        executor::poll_start();
        work(2);
        executor::poll_start();
        executor::task_start(INNER);
        work(4);
        executor::task_end(INNER);
        executor::idle();
        executor::task_start(OUTER);
        work(4);
        // One which finds no task
        executor::poll_start();
        work(4);
        executor::idle();
        executor::task_end(OUTER);
        executor::idle();
        work(4);

        let own = unwrap!(profile::tasks().find(|task| ![INNER, OUTER].contains(&task.id)));
        for (task, ms) in [(task(INNER), 4), (task(OUTER), 8), (own, 8)] {
            info!("{}", task);
            assert_eq!(task.polls, 1);
            assert!(is_close(task.active, ms));
            assert!(is_close(task.longest_poll, ms));
        }
        #[cfg(feature = "profile-stats")]
        assert!(is_close(profile::stats().active, 20));
    }

    /// Reading the results keeps the interrupts off for no longer than the profiler does anyway: the numbers are
    /// converted after the critical section
    #[test]
    #[cfg(any(feature = "profile-stats", feature = "profile-tasks"))]
    #[timeout(30)]
    async fn latency(_p: Peripherals) {
        /// Cycles of the core clock. The hooks of the profiler take up to 545 of them at once with a trace, see
        /// `profile_cost.rs`
        const LIMIT: u32 = 500;

        // All the tasks which the profiler can tell apart
        while let Ok(token) = idler() {
            spawner().await.spawn(token);
        }
        Timer::after_millis(1).await;

        #[cfg(feature = "profile-stats")]
        {
            let stats = testsuite::race::longest_delay(|| {
                core::hint::black_box(profile::stats());
            });
            info!("stats {} cycles", stats);
            assert!(stats < LIMIT);
        }
        #[cfg(feature = "profile-tasks")]
        {
            assert_eq!(profile::tasks().count(), profile::MAX_TASKS);
            let tasks = testsuite::race::longest_delay(|| {
                core::hint::black_box(profile::tasks().count());
            });
            info!("tasks {} cycles", tasks);
            assert!(tasks < LIMIT);
        }
        let reset = testsuite::race::longest_delay(profile::reset);
        info!("reset {} cycles", reset);
        assert!(reset < LIMIT);
    }

    /// The oldest words are overwritten. The rest can be read from the next time on
    #[test]
    #[cfg(feature = "profile-trace")]
    #[timeout(5)]
    async fn trace_wrap(_p: Peripherals) {
        // Only a power of two is used
        static TRACE: profile::TraceBuffer<20> = profile::TraceBuffer::new();
        profile::start_trace(&TRACE);
        assert_eq!(trace::header().capacity.load(Relaxed), 16);
        for n in 0..12 {
            // Each wake-up takes 3 to 6 words. The last two have the time
            trace::header().sync.store((n >= 10) as u32, Relaxed);
            Timer::after_millis(2).await;
        }
        assert!(trace::header().written.load(Relaxed) > 30);
        assert_eq!(trace::words().count(), 16);

        // A word can be two events
        let count = trace::events().count();
        info!("{} events", count);
        assert!((4..=28).contains(&count));
        let first = unwrap!(trace::events().next());
        assert_eq!(unwrap!(trace::events().last()).kind, trace::TASK_START);
        let mut last = 0;
        for event in trace::events() {
            assert!(event.cycles.wrapping_sub(first.cycles) >= last);
            last = event.cycles.wrapping_sub(first.cycles);
        }
    }

    /// The script gets the time when it asks for it, and for an event which is too long after the one before
    #[test]
    #[cfg(feature = "profile-trace")]
    #[timeout(5)]
    async fn trace_stamps(_p: Peripherals) {
        static TRACE: profile::TraceBuffer<128> = profile::TraceBuffer::new();
        profile::start_trace(&TRACE);
        let header = trace::header();
        let stamps = || trace::words().filter(|word| word.0 == trace::STAMP).count();
        Timer::after_millis(2).await;
        assert_eq!(stamps(), 1);

        header.sync.store(1, Relaxed);
        Timer::after_millis(2).await;
        assert_eq!(header.sync.load(Relaxed), 0);
        assert_eq!(stamps(), 2);
        Timer::after_millis(2).await;
        assert_eq!(stamps(), 2);

        // The cycle counter runs in EM1. The time between two events only has 20 bits, in units of 16 cycles. The time driver
        // can wake up the CPU once per second, and one of the parts is still too long
        let core_clock = header.core_clock.load(Relaxed) as u64;
        let ms = 2400 * (16 << 20) / core_clock;
        let before = trace::events().count();
        let start = Instant::now();
        Timer::after_millis(ms).await;
        let elapsed = start.elapsed().as_millis();
        assert!(stamps() >= 3);
        let asleep = unwrap!(trace::events()
            .skip(before)
            .find(|event| event.kind == trace::SLEEP));
        let awake = unwrap!(trace::events()
            .filter(|event| event.kind == trace::WAKE_UP)
            .last());
        let cycles = awake.cycles.wrapping_sub(asleep.cycles) as u64;
        let slept = Duration::from_micros(cycles * 1_000_000 / core_clock);
        info!("slept {} of {} ms", slept.as_millis(), elapsed);
        assert!(is_close(slept, elapsed));
        // The tick is right too, although it was also too long after the one before
        let ticks = (awake.value - asleep.value) as u64;
        let slept = Duration::from_micros(ticks * 1_000_000 / embassy_time::TICK_HZ);
        assert!(is_close(slept, elapsed));
    }

    /// The trace tells for each sleep what keeps the chip in EM1
    #[test]
    #[cfg(feature = "profile-trace")]
    #[timeout(5)]
    async fn trace_blockers(p: Peripherals) {
        use efm32_s1_hal::emu::{blockers, WakeGuard};

        static TRACE: profile::TraceBuffer<128> = profile::TraceBuffer::new();
        /// Bits of the second word of the blockers: TIMER0, and `Config::deep_sleep` is off
        const TIMER0: u32 = 1 << 0;
        const DISABLED: u32 = 1 << 25;

        let mut timer = timer::Timer::new(p.Timer0, Irqs, &timer::Config::default());
        profile::start_trace(&TRACE);
        Timer::after_millis(2).await;
        timer.start();
        info!("Keeps the chip in EM1: {}", blockers());
        Timer::after_millis(2).await;
        Timer::after_millis(2).await;
        let guards = [WakeGuard::new(), WakeGuard::new()];
        timer.stop();
        Timer::after_millis(2).await;
        // The script has lost some words, and asks for a time stamp
        trace::header().sync.store(1, Relaxed);
        Timer::after_millis(2).await;
        drop(guards);
        // Nothing keeps the chip in EM1 here, whatever the HAL knows
        set_deep_sleep(true);
        Timer::after_millis(2).await;
        set_deep_sleep(false);
        Timer::after_millis(2).await;

        // The time driver may wake up the CPU in between
        let (mut changes, mut count) = ([([0; 4], false); 8], 0);
        let sleeps = [trace::SLEEP, trace::SLEEP_DEEP];
        for event in trace::events().filter(|event| sleeps.contains(&event.kind)) {
            let change = (event.blockers, event.kind == trace::SLEEP_DEEP);
            if count == 0 || changes[count - 1] != change {
                changes[count] = change;
                count += 1;
            }
        }
        let expected = [
            ([0, DISABLED, 0, 0], false),
            ([0, DISABLED | TIMER0, 0, 0], false),
            // The events only tell that there is a guard, and the words after a time stamp how many
            ([0, DISABLED, 0, 1], false),
            ([0, DISABLED, 0, 2], false),
            ([0, DISABLED, 0, 0], true),
            ([0, DISABLED, 0, 0], false),
        ];
        assert_eq!(changes[..count], expected);
        // The words only come with a time stamp, and only the ones which aren't 0: the second one at the start, and it
        // and the number of guards later
        let words = trace::words().filter(|word| word.0 == trace::BLOCKERS);
        assert_eq!(words.count(), 3);

        // Each start and end has its own time, also while the CPU is awake: TIMER0 is the bit 0 of the word 1, and the guards
        // are the bit 0 of the word 3. Only the first and the last guard count
        const ON: u32 = 1 << 7;
        let mut changes = trace::events().filter(|event| event.kind == trace::BLOCKER);
        let expected = [ON | 1 << 5, ON | 3 << 5, 1 << 5, 3 << 5];
        let mut last = None;
        for value in expected {
            let event = unwrap!(changes.next());
            assert_eq!(event.value, value);
            // The timer stops right after the guards were created, and everything else is 2 ms apart
            let since = last.map_or(0, |last: u32| event.cycles.wrapping_sub(last));
            assert!(
                last.is_none()
                    || value == 1 << 5
                    || since > trace::header().core_clock.load(Relaxed) / 1000
            );
            last = Some(event.cycles);
        }
        assert!(changes.next().is_none());
    }

    /// The CPU waits for `tools/live/live.py` before it enters EM2, for up to 50 ms, unless a task is ready
    #[test]
    #[cfg(feature = "profile-trace")]
    #[timeout(5)]
    async fn trace_wait(_p: Peripherals) {
        static TRACE: profile::TraceBuffer<128> = profile::TraceBuffer::new();
        profile::start_trace(&TRACE);
        let read_at = &trace::header().read_at;
        assert_eq!(read_at.load(Relaxed), 0);

        // The probe can also read in EM1
        read_at.store(1, Relaxed);
        Timer::after_millis(80).await;
        assert_eq!(read_at.load(Relaxed), 1);

        set_deep_sleep(true);
        profile::reset();
        for n in 1..=5 {
            // The script doesn't come. It tries again 1 s later, but only a few times. Tasks which run meanwhile aren't delayed, and
            // don't make it wait for longer
            read_at.store(1, Relaxed);
            let start = Instant::now();
            let period = [80, 10][n % 2];
            for ms in (period..=80).step_by(period) {
                Timer::after_millis(period as u64).await;
                assert!(ms > 40 || read_at.load(Relaxed) == 1);
            }
            let elapsed = start.elapsed().as_millis();
            assert!((80..100).contains(&elapsed));
            let retry_at = read_at.load(Relaxed);
            let in_ms = (retry_at as u64).saturating_sub(Instant::now().as_ticks()) * 1_000
                / embassy_time::TICK_HZ;
            assert_eq!(n == 5, retry_at == 0);
            assert!(n == 5 || (900..950).contains(&in_ms));
        }
        set_deep_sleep(false);

        // Counted as if it had been asleep
        #[cfg(feature = "profile-stats")]
        {
            let stats = profile::stats();
            info!("{}", stats);
            assert!(stats.sleep < Duration::from_millis(10));
            // One for each timer. After waiting, the CPU can wake up once more before it sleeps
            assert!((26..=31).contains(&stats.deep_sleeps));
        }
    }

    /// The CPU goes on waiting as long as the script shows that it's still reading, also for longer than 50 ms
    #[test]
    #[cfg(feature = "profile-trace")]
    #[timeout(5)]
    async fn trace_wait_while_reading(_p: Peripherals) {
        static TRACE: profile::TraceBuffer<128> = profile::TraceBuffer::new();
        profile::start_trace(&TRACE);
        let read_at = &trace::header().read_at;

        // The "script" is an interrupt every 4 to 11 ms, depending on the clock
        let mut reading = || {
            trace::header().reading.fetch_add(1, Relaxed);
        };
        set_deep_sleep(true);
        profile::reset();
        read_at.store(1, Relaxed);
        testsuite::race::interrupted_every(200_000, &mut reading, Timer::after_millis(150)).await;
        assert_eq!(read_at.load(Relaxed), 1);

        // It has stopped reading, and doesn't come back
        Timer::after_millis(80).await;
        assert!(read_at.load(Relaxed) > 1);
        set_deep_sleep(false);
    }

    /// The script can find out when the CPU wakes up again
    #[test]
    #[cfg(feature = "profile-trace")]
    #[timeout(5)]
    async fn trace_next_alarm(_p: Peripherals) {
        let at = Instant::now() + embassy_time::Duration::from_millis(20);
        let mut other = 0;
        embassy_futures::join::join(Timer::at(at), async {
            Timer::after_millis(5).await;
            other = trace::header().next_alarm.load(Relaxed);
        })
        .await;
        assert_eq!(other as u64, at.as_ticks());
    }
}
