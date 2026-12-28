//! Profiler tests
//!
//! The time driver runs from the LFRCO, and the core maybe from the HFRCO, so their times differ by up to 10 % (datasheet).

#![no_std]
#![no_main]

use core::time::Duration;
use efm32_s1_hal::{bind_interrupts, interrupt, profile, profile::Task};
use embassy_executor::{InterruptExecutor, Spawner};
use embassy_time::{Instant, Ticker};

static INTERRUPT_EXECUTOR: InterruptExecutor = InterruptExecutor::new();

struct InterruptExecutorHandler;

impl interrupt::typelevel::Handler<interrupt::typelevel::CRYOTIMER> for InterruptExecutorHandler {
    unsafe fn on_interrupt() {
        INTERRUPT_EXECUTOR.on_interrupt();
    }
}

bind_interrupts!(struct Irqs {
    CRYOTIMER => InterruptExecutorHandler;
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

    #[init]
    fn init() -> Peripherals {
        testsuite::init()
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
}
