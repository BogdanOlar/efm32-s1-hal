//! Profiler tests
//!
//! The time driver runs from the LFRCO, and the core maybe from the HFRCO, so their times differ by up to 10 % (datasheet).

#![no_std]
#![no_main]

use core::{
    sync::atomic::{AtomicU32, Ordering::Relaxed},
    time::Duration,
};
use efm32_s1_hal::{bind_interrupts, interrupt, peripherals, profile, profile::Task, timer};
use embassy_executor::{InterruptExecutor, Spawner};
use embassy_time::{Instant, Ticker};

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

bind_interrupts!(struct Irqs {
    CRYOTIMER => InterruptExecutorHandler;
    TIMER0 => WorkHandler, timer::InterruptHandler<peripherals::Timer0>;
});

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

fn task(id: u32) -> Task {
    defmt::unwrap!(profile::tasks().find(|task| task.id == id))
}

/// The trace as `tools/live/live.py` sees it, see `src/profile/trace.rs` of the HAL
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
    }

    unsafe extern "C" {
        #[link_name = "EFM32_S1_HAL_TRACE"]
        static HEADER: Header;
    }

    pub fn header() -> &'static Header {
        // SAFETY: the HAL defines it, and it's never mutably borrowed
        unsafe { &HEADER }
    }

    pub const WAKE_UP: u32 = 1;
    pub const WAKE_UP_DEEP: u32 = 2;
    pub const SLEEP: u32 = 3;
    pub const TASK_START: u32 = 4;
    pub const TASK_END: u32 = 5;
    pub const INTERRUPT_START: u32 = 6;
    pub const INTERRUPT_END: u32 = 7;

    /// The cycle counter, the kind and the value of the events in the buffer
    pub fn events() -> impl Iterator<Item = (u32, u32, u32)> {
        let written = header().written.load(Relaxed);
        let capacity = header().capacity.load(Relaxed);
        (written.saturating_sub(capacity)..written).map(move |n| {
            let event =
                (header().events.load(Relaxed) + 8 * (n % capacity)) as *const [AtomicU32; 2];
            // SAFETY: the buffer has `capacity` events
            let [cycles, what] = unsafe { &*event };
            let what = what.load(Relaxed);
            (cycles.load(Relaxed), what >> 29, what & (u32::MAX >> 3))
        })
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
        let stats = profile::stats();
        info!("{}", stats);

        for (id, polls, work_ms) in [(ids[0], 20, 2), (ids[1], 10, 6)] {
            let task = task(id);
            info!("{}", task);
            assert_eq!(task.polls, polls);
            assert!(is_close(task.active, polls as u64 * work_ms));
            assert!(is_close(task.longest_poll, work_ms));
        }
        assert!(is_close(stats.active, 100));
        assert!(
            profile::tasks().map(|task| task.active).sum::<Duration>() <= profile::stats().active
        );
        // These two, and the test
        assert_eq!(profile::tasks().count(), 3);
    }

    /// The time in which the executor of an interrupt interrupts a task isn't counted twice
    #[test]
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
        let stats = profile::stats();
        let interrupting = task(id);
        let own = unwrap!(profile::tasks().find(|task| task.id != id));
        info!("{}", stats);
        info!("{}", interrupting);
        info!("{}", own);

        assert!(is_close(stats.active, 100));
        assert!(stats.sleep < Duration::from_millis(10));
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
    #[timeout(5)]
    async fn too_many_tasks(_p: Peripherals) {
        for _ in 0..20 {
            spawner().await.spawn(unwrap!(worker(50, 1).ok()));
        }
        Timer::after_millis(10).await;
        profile::reset();
        Timer::after_millis(100).await;
        let stats = profile::stats();
        info!("{}", stats);

        assert!(is_close(stats.active, 40));
        assert_eq!(profile::tasks().count(), profile::MAX_TASKS);
        assert!(profile::tasks().map(|task| task.active).sum::<Duration>() < stats.active);
    }

    /// Interrupts count as active time, also if they don't wake up a task
    #[test]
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
    #[timeout(5)]
    async fn trace(_p: Peripherals) {
        static TRACE: profile::TraceBuffer<100> = profile::TraceBuffer::new();
        let token = unwrap!(worker(10, 3).ok());
        let worker = token.id() & (u32::MAX >> 3);
        spawner().await.spawn(token);

        for deep in [false, true] {
            set_deep_sleep(deep);
            // Between two periods
            Timer::after_millis(5).await;
            profile::start_trace(&TRACE);
            Timer::after_millis(50).await;
            set_deep_sleep(false);

            let header = trace::header();
            assert_eq!(header.magic.load(Relaxed), 0x7ACE_0001);
            assert_eq!(header.tick_hz.load(Relaxed) as u64, embassy_time::TICK_HZ);
            let core_clock = header.core_clock.load(Relaxed);
            assert!(header.written.load(Relaxed) < header.capacity.load(Relaxed));

            // Whatever runs, with the interrupted ones below it
            let (mut running, mut count) = ([(0, 0, 0); 4], 0);
            let (mut is_awake, mut last_tick, mut polls, mut wakeups) = (false, 0, 0, [0; 2]);
            for (cycles, kind, value) in trace::events() {
                match kind {
                    trace::WAKE_UP | trace::WAKE_UP_DEEP | trace::SLEEP => {
                        assert_eq!(is_awake, kind == trace::SLEEP);
                        assert_eq!(count, 0);
                        assert!(value >= last_tick);
                        last_tick = value;
                        is_awake = !is_awake;
                        if is_awake {
                            wakeups[usize::from(kind == trace::WAKE_UP_DEEP)] += 1;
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
            }
            info!("{} polls, wakeups from EM1 and EM2: {}", polls, wakeups);
            assert_eq!(polls, 5);
            // The last event is the start of this poll
            assert_eq!(count, 1);
            assert_eq!(wakeups[1] > 0, deep);
        }
    }

    /// The oldest events are overwritten
    #[test]
    #[timeout(5)]
    async fn trace_wrap(_p: Peripherals) {
        static TRACE: profile::TraceBuffer<7> = profile::TraceBuffer::new();
        profile::start_trace(&TRACE);
        for _ in 0..5 {
            Timer::after_millis(2).await;
        }
        assert!(trace::header().written.load(Relaxed) > 20);
        assert_eq!(trace::events().count(), 7);

        let first = unwrap!(trace::events().next()).0;
        let mut last = 0;
        for (cycles, _, _) in trace::events() {
            assert!(cycles.wrapping_sub(first) >= last);
            last = cycles.wrapping_sub(first);
        }
        assert_eq!(unwrap!(trace::events().last()).1, trace::TASK_START);
    }

    /// The CPU waits for `tools/live/live.py` before it enters EM2, for up to 50 ms, unless a task is ready
    #[test]
    #[timeout(5)]
    async fn trace_wait(_p: Peripherals) {
        static TRACE: profile::TraceBuffer<100> = profile::TraceBuffer::new();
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
        let stats = profile::stats();
        info!("{}", stats);
        assert!(stats.sleep < Duration::from_millis(10));
        // One for each timer. After waiting, the CPU can wake up once more before it sleeps
        assert!((26..=31).contains(&stats.deep_sleeps));
    }

    /// The script can find out when the CPU wakes up again
    #[test]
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
