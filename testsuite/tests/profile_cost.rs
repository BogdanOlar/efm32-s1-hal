//! What the profiler costs, in cycles of the core clock
//!
//! Without the profiler, this checks what the executor and the HAL need by themselves (`testsuite::chip`). With it, what
//! comes on top has to be what the documentation of `efm32_s1_hal::profile` says, for each set of its features: change both
//! together. All the numbers are logged with `COST` in front, to compare one version of the profiler with another one.
//!
//! No test can let the CPU sleep and measure the cycles around that, since the cycle counter stops or goes on with the
//! sleep mode. So a task of the test lets the executor go idle and come back at once, which is everything of a wake-up
//! but the sleep. What only an executor does at a moment of its own, the test does itself with the hooks.
//!
//! The numbers are the ones of the EFM32PG1B with its internal oscillator, at 19 MHz. They are the same in every build
//! there, since the flash has no wait state. With one, the same code takes 10 to 40 % more cycles, and some more or less
//! with where it ends up in the flash: the other chips and clocks only have to be near.

#![no_std]
#![no_main]

use core::{
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    task::{Context, Poll},
};
use cortex_m::peripheral::{DWT, NVIC};
use defmt::{assert, error, info, unwrap};
use efm32_s1_hal::{bind_interrupts, emu::WakeGuard, interrupt, pac};
use embassy_executor::{raw, Spawner};
use embassy_futures::yield_now;
use testsuite::chip;
#[cfg(feature = "_profile")]
use testsuite::executor;

static INTERRUPTS: AtomicU32 = AtomicU32::new(0);

/// Counts its calls, and wakes up nothing
struct CountHandler;

impl interrupt::typelevel::Handler<interrupt::typelevel::CRYOTIMER> for CountHandler {
    unsafe fn on_interrupt() {
        INTERRUPTS.fetch_add(1, Relaxed);
    }
}

/// Also starts and stops to keep the chip in EM1, which a trace records
struct GuardHandler;

impl interrupt::typelevel::Handler<interrupt::typelevel::PCNT0> for GuardHandler {
    unsafe fn on_interrupt() {
        INTERRUPTS.fetch_add(1, Relaxed);
        drop(WakeGuard::new());
    }
}

bind_interrupts!(struct Irqs {
    CRYOTIMER => CountHandler;
    PCNT0 => GuardHandler;
});

static IS_YIELDING: AtomicBool = AtomicBool::new(false);

/// A second task for each turn of the executor
#[embassy_executor::task]
async fn yielder() {
    while IS_YIELDING.load(Relaxed) {
        yield_now().await;
    }
}

/// The cycles which `f` takes
#[cfg(feature = "_profile")]
#[inline(always)]
fn cycles(f: impl FnOnce()) -> u32 {
    let start = DWT::cycle_count();
    f();
    DWT::cycle_count().wrapping_sub(start)
}

/// The fewest cycles of a few calls, since an interrupt of the time driver can come during one
#[inline(always)]
fn fewest(mut f: impl FnMut()) -> u32 {
    let mut fewest = u32::MAX;
    for _ in 0..64 {
        // Not `cycles(&mut f)`: that's a call of a function, which the compiler may count in or not
        let start = DWT::cycle_count();
        f();
        fewest = fewest.min(DWT::cycle_count().wrapping_sub(start));
    }
    fewest
}

/// Lets the executor go idle while no task is ready, and poll this task again at once. For the profiler, that's the CPU
/// which falls asleep, and wakes up for a task: all of it except the time asleep, which nothing here could measure
struct Nap {
    /// As after EM2 or EM3, and not EM1
    is_deep: bool,
    is_done: bool,
}

impl Nap {
    fn new(is_deep: bool) -> Self {
        Self {
            is_deep,
            is_done: false,
        }
    }
}

impl Future for Nap {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.is_done {
            return Poll::Ready(());
        }
        self.is_done = true;
        // The executor has the task again, but neither the profiler knows nor the executor's `wfe`, which needs an event
        // to come back at once
        raw::wake_task_no_pend(raw::task_from_waker(cx.waker()));
        cortex_m::asm::sev();
        // The flag by which the profiler tells a wake-up from EM2 or EM3. Both take the same time
        match self.is_deep {
            true => pac::EMU.ifs().write(|w| w.set_em23wakeup(true)),
            false => pac::EMU.ifc().write(|w| w.set_em23wakeup(true)),
        }
        Poll::Pending
    }
}

/// A turn of the executor, in which it polls all the tasks of the test and goes idle: the fewest cycles from one `turn`
/// to the next
async fn turns<F: Future<Output = ()>>(turn: impl Fn() -> F) -> u32 {
    const TURNS: u32 = 64;

    let mut fewest = u32::MAX;
    for _ in 0..8 {
        let start = DWT::cycle_count();
        for _ in 0..TURNS {
            turn().await;
        }
        fewest = fewest.min(DWT::cycle_count().wrapping_sub(start) / TURNS);
    }
    fewest
}

/// An interrupt whose handler is bound, and does next to nothing
#[inline(always)]
fn interrupt() {
    let before = INTERRUPTS.load(Relaxed);
    NVIC::pend(pac::Interrupt::CRYOTIMER);
    cortex_m::asm::isb();
    assert!(INTERRUPTS.load(Relaxed) == before + 1);
}

/// An interrupt whose handler also starts and stops to keep the chip in EM1
#[inline(always)]
fn busy_interrupt() {
    let before = INTERRUPTS.load(Relaxed);
    NVIC::pend(pac::Interrupt::PCNT0);
    cortex_m::asm::isb();
    assert!(INTERRUPTS.load(Relaxed) == before + 1);
}

/// What a program does all the time, in cycles
#[derive(Clone, Copy)]
struct Cycles {
    /// A turn of the executor before which the CPU slept in EM1, and after which it sleeps again, with one task
    nap: u32,
    /// The same with EM2 or EM3
    deep_nap: u32,
    /// A turn of the executor for a task which another task has woken up, so without a sleep
    turn: u32,
    /// Each further task of a turn
    task: u32,
    /// An interrupt during a task
    interrupt: u32,
    /// Something starts to keep the chip in EM1, and stops
    guard: u32,
    /// An interrupt during a task whose handler does that
    #[cfg_attr(not(feature = "_profile"), allow(dead_code))]
    busy_interrupt: u32,
}

impl Cycles {
    /// Without the profiler
    const BASE: Self = Self {
        nap: chip::NAP_CYCLES,
        deep_nap: chip::DEEP_NAP_CYCLES,
        turn: chip::TURN_CYCLES,
        task: chip::TASK_CYCLES,
        interrupt: chip::INTERRUPT_CYCLES,
        guard: chip::GUARD_CYCLES,
        // Only compared with the other ones of the same build
        busy_interrupt: 0,
    };

    async fn measure() -> Self {
        // Nothing else keeps the chip in EM1 in this test
        let guard = WakeGuard::new();
        let nap = turns(|| Nap::new(false)).await;
        drop(guard);
        let deep_nap = turns(|| Nap::new(true)).await;
        let one = turns(yield_now).await;

        // SAFETY: the test only spawns tasks on the executor which it runs on
        let spawner = unsafe { Spawner::for_current_executor().await };
        IS_YIELDING.store(true, Relaxed);
        spawner.spawn(unwrap!(yielder().ok()));
        yield_now().await;
        let both = turns(yield_now).await;
        // Until the task is over, for the next call
        IS_YIELDING.store(false, Relaxed);
        for _ in 0..2 {
            yield_now().await;
        }

        Self {
            nap,
            deep_nap,
            turn: one,
            task: both.saturating_sub(one),
            interrupt: fewest(interrupt),
            guard: fewest(|| drop(WakeGuard::new())),
            busy_interrupt: fewest(busy_interrupt),
        }
    }

    /// What `self` takes more than `base`
    #[cfg(feature = "_profile")]
    fn more_than(self, base: Self) -> Self {
        Self {
            nap: self.nap.saturating_sub(base.nap),
            deep_nap: self.deep_nap.saturating_sub(base.deep_nap),
            turn: self.turn.saturating_sub(base.turn),
            task: self.task.saturating_sub(base.task),
            interrupt: self.interrupt.saturating_sub(base.interrupt),
            guard: self.guard.saturating_sub(base.guard),
            busy_interrupt: self.busy_interrupt,
        }
    }
}

/// Checks numbers against the ones which are expected, and logs both
struct Checks {
    /// What was measured, for the log
    phase: &'static str,
    failed: u32,
}

impl Checks {
    /// The chip and the clock which the expected numbers are from
    const IS_EXACT: bool = cfg!(all(feature = "efm32pg1b", not(feature = "_board")));
    /// How much less than expected is fine, in percent
    const BELOW: u32 = if Self::IS_EXACT { 7 } else { 10 };
    /// How much more
    const ABOVE: u32 = if Self::IS_EXACT { 7 } else { 45 };
    /// Cycles which are fine in both directions, for the small numbers. With a wait state, what the test subtracts isn't
    /// the same in every build either
    const CYCLES: u32 = if Self::IS_EXACT { 5 } else { 60 };

    fn new(phase: &'static str) -> Self {
        Self { phase, failed: 0 }
    }

    /// `cycles` are expected to be in a range
    fn between(&mut self, name: &str, cycles: u32, [lowest, highest]: [u32; 2]) {
        let allowed_lowest = (lowest * (100 - Self::BELOW) / 100).saturating_sub(Self::CYCLES);
        let allowed_highest = highest * (100 + Self::ABOVE) / 100 + Self::CYCLES;
        info!(
            "COST {=str} {=str} {} expected {} to {}",
            self.phase, name, cycles, lowest, highest
        );
        if !(allowed_lowest..=allowed_highest).contains(&cycles) {
            error!(
                "{=str} {=str}: {} cycles, allowed are {} to {}",
                self.phase, name, cycles, allowed_lowest, allowed_highest
            );
            self.failed += 1;
        }
    }

    /// `cycles` are expected to be a number
    fn about(&mut self, name: &str, cycles: u32, expected: u32) {
        self.between(name, cycles, [expected, expected]);
    }

    /// What isn't expected to be a number
    #[cfg(feature = "_profile")]
    fn log(&self, name: &str, cycles: u32) {
        info!("COST {=str} {=str} {}", self.phase, name, cycles);
    }

    fn finish(self) {
        assert!(
            self.failed == 0,
            "{} numbers aren't the expected ones",
            self.failed
        );
    }
}

/// What the documentation of `efm32_s1_hal::profile` says. Where there are two numbers, the first one is without a trace,
/// and the second one while a trace runs
#[cfg(feature = "_profile")]
mod documented {
    const STATS: bool = cfg!(feature = "profile-stats");
    const TASKS: bool = cfg!(feature = "profile-tasks");
    const TRACE: bool = cfg!(feature = "profile-trace");
    pub const INTERRUPTS: bool = cfg!(feature = "profile-interrupts");

    /// A row of the table: what the features add
    pub struct Row {
        /// To a wake-up from EM1 for one task
        pub wake_up: [u32; 2],
        /// For each further task of a turn
        pub task: [u32; 2],
        /// To an interrupt whose handler is bound, with `profile-interrupts`
        pub interrupt: [u32; 2],
    }

    #[rustfmt::skip]
    pub const ROW: Row = match (STATS, TASKS, TRACE) {
        // `profile-interrupts` alone: the executor calls hooks which do nothing
        (false, false, false) => Row { wake_up: [30, 30], task: [0, 0], interrupt: [0, 0] },
        (true, false, false) => Row { wake_up: [290, 290], task: [70, 70], interrupt: [125, 125] },
        (false, true, false) => Row { wake_up: [280, 280], task: [165, 165], interrupt: [0, 0] },
        (true, true, false) => Row { wake_up: [430, 430], task: [200, 200], interrupt: [125, 125] },
        (false, false, true) => Row { wake_up: [470, 660], task: [165, 220], interrupt: [115, 175] },
        (true, false, true) => Row { wake_up: [510, 705], task: [170, 230], interrupt: [145, 205] },
        (false, true, true) => Row { wake_up: [515, 710], task: [205, 260], interrupt: [115, 175] },
        (true, true, true) => Row { wake_up: [560, 760], task: [220, 275], interrupt: [140, 200] },
    };

    /// Whether the profiler has something to do when the CPU wakes up or falls asleep
    pub const SLEEPS: bool = STATS || TRACE;
    /// `profile-interrupts` adds up to this much to a wake-up
    pub const INTERRUPTS_WAKE_UP: u32 = if INTERRUPTS && SLEEPS { 60 } else { 0 };
    /// A wake-up from EM2 or EM3 takes up to this much more than one from EM1
    pub const DEEP: [u32; 2] = if STATS { [135, 105] } else { [10, 10] };
    /// A turn for a task which another task has woken up takes at least this much less than a wake-up
    pub const TURN: [u32; 2] = match (STATS, TRACE) {
        (_, true) => [100, 250],
        (true, false) => [70, 70],
        (false, false) => [20, 20],
    };
    /// An interrupt which wakes up the CPU takes up to this much more than one during a task
    pub const INTERRUPT_ASLEEP: [u32; 2] = [160, 275];
    /// Something starts or stops to keep the chip in EM1, which only `profile-trace` wants to know: without a trace, and
    /// the range while one runs
    pub const BLOCKER: Option<(u32, [u32; 2])> = if TRACE { Some((17, [88, 90])) } else { None };
    /// The end of a handler whose word can't be the one of its start too, since something else was written in between,
    /// takes this much more while a trace runs: the range
    pub const OWN_END: [u32; 2] = [40, 65];
    /// The range of the longest time with the interrupts off
    pub const INTERRUPTS_OFF: [[u32; 2]; 2] = if TASKS || TRACE {
        [[220, 315], [375, 415]]
    } else if STATS {
        [[70, 80]; 2]
    } else {
        // Nothing but the test itself
        [[70, 75]; 2]
    };
}

/// What the hooks take which no turn of the test reaches
#[cfg(feature = "_profile")]
struct Hooks {
    /// The executor polls without a task, after which the CPU sleeps again
    empty_poll: u32,
    /// An interrupt which wakes up the CPU, and no task
    interrupt_asleep: u32,
}

/// Each hook of a wake-up by itself, with an interrupt which wakes up the CPU and a poll without a task
#[cfg(feature = "_profile")]
fn hooks(checks: &Checks) -> Hooks {
    const NAMES: [&str; 6] = [
        "hook_task_end",
        "hook_idle",
        "empty_poll",
        "interrupt_asleep",
        "hook_poll_start",
        "hook_task_start",
    ];

    let mut fewest = [u32::MAX; 6];
    for _ in 0..64 {
        let turn = [
            cycles(|| executor::task_end(executor::TASK)),
            cycles(executor::idle),
            cycles(|| {
                executor::poll_start();
                executor::idle();
            }),
            cycles(interrupt),
            cycles(executor::poll_start),
            cycles(|| executor::task_start(executor::TASK)),
        ];
        for (fewest, cycles) in fewest.iter_mut().zip(turn) {
            *fewest = (*fewest).min(cycles);
        }
    }
    for (name, cycles) in NAMES.iter().zip(fewest) {
        checks.log(name, cycles);
    }
    Hooks {
        empty_poll: fewest[2],
        interrupt_asleep: fewest[3],
    }
}

#[cfg(feature = "_profile")]
async fn check(checks: &mut Checks, phase: &'static str, is_tracing: bool) {
    use documented::*;

    checks.phase = phase;
    let cycles = Cycles::measure().await;
    let more = cycles.more_than(Cycles::BASE);
    let hooks = hooks(checks);
    let state = is_tracing as usize;

    // After a wake-up for a task, the executor of the thread mode polls once more without one
    checks.log("nap", more.nap);
    let wake_up = more.nap + hooks.empty_poll;
    let expected = ROW.wake_up[state];
    checks.between(
        "wake_up",
        wake_up,
        [expected, expected + INTERRUPTS_WAKE_UP],
    );
    checks.about("task", more.task, ROW.task[state]);
    let deep = more.deep_nap.saturating_sub(more.nap);
    let less = wake_up.saturating_sub(more.turn);
    match SLEEPS {
        true => {
            checks.between("deep", deep, [0, DEEP[state]]);
            checks.between("turn_less", less, [TURN[state], u32::MAX / 200]);
        }
        false => {
            checks.log("deep", deep);
            checks.log("turn_less", less);
        }
    }
    checks.log("turn", more.turn);

    // What the profiler doesn't change is only logged: these numbers differ by a few cycles from the ones of the build
    // without it anyway, since the compiler has other code around them
    let asleep = hooks.interrupt_asleep.saturating_sub(cycles.interrupt);
    match INTERRUPTS && (SLEEPS) {
        true => {
            checks.about("interrupt", more.interrupt, ROW.interrupt[state]);
            checks.between("interrupt_asleep", asleep, [0, INTERRUPT_ASLEEP[state]]);
        }
        false => {
            checks.log("interrupt", more.interrupt);
            checks.log("interrupt_asleep", asleep);
        }
    }
    // What a handler which writes to the trace itself takes more than an empty one and what it does together: its end
    // has its own word then
    let own_end = (cycles.busy_interrupt).saturating_sub(cycles.interrupt + cycles.guard);
    match INTERRUPTS && is_tracing {
        true => checks.between("own_end", own_end, OWN_END),
        false => checks.log("own_end", own_end),
    }
    // The start and the stop
    let blocker = more.guard / 2;
    match (BLOCKER, is_tracing) {
        (Some((expected, _)), false) => checks.about("blocker", blocker, expected),
        (Some((_, range)), true) => checks.between("blocker", blocker, range),
        (None, _) => checks.log("blocker", blocker),
    }
}

#[embedded_test::tests]
mod tests {
    use super::*;
    use efm32_s1_hal::Peripherals;

    #[init]
    fn init() -> Peripherals {
        let p = testsuite::init();
        testsuite::enable_cycle_counter();
        // SAFETY: their handlers are bound, and no test needs a critical section which the interrupts would break
        unsafe { NVIC::unmask(pac::Interrupt::CRYOTIMER) };
        unsafe { NVIC::unmask(pac::Interrupt::PCNT0) };
        p
    }

    /// What the executor and the HAL need by themselves
    #[test]
    #[cfg(not(feature = "_profile"))]
    #[timeout(10)]
    async fn without_profiler(_p: Peripherals) {
        let mut checks = Checks::new("base");
        let (cycles, base) = (Cycles::measure().await, Cycles::BASE);
        checks.about("nap", cycles.nap, base.nap);
        checks.about("deep_nap", cycles.deep_nap, base.deep_nap);
        checks.about("turn", cycles.turn, base.turn);
        checks.about("task", cycles.task, base.task);
        checks.about("interrupt", cycles.interrupt, base.interrupt);
        checks.about("guard", cycles.guard, base.guard);
        checks.finish();
    }

    /// What the profiler adds to that
    #[test]
    #[cfg(feature = "_profile")]
    #[timeout(10)]
    async fn cost(_p: Peripherals) {
        let mut checks = Checks::new("off");
        check(&mut checks, "off", false).await;

        #[cfg(feature = "profile-trace")]
        {
            use efm32_s1_hal::profile;

            static TRACE: profile::TraceBuffer<256> = profile::TraceBuffer::new();
            profile::start_trace(&TRACE);
            check(&mut checks, "trace", true).await;
        }
        checks.finish();
    }

    /// The turns of [`Nap`] are what they stand for: the CPU wakes up for a task, from EM1 or from EM2
    #[test]
    #[cfg(feature = "profile-stats")]
    #[timeout(10)]
    async fn naps(_p: Peripherals) {
        use efm32_s1_hal::profile;

        for is_deep in [false, true] {
            let guard = (!is_deep).then(WakeGuard::new);
            Nap::new(is_deep).await;
            profile::reset();
            for _ in 0..10 {
                Nap::new(is_deep).await;
            }
            let stats = profile::stats();
            drop(guard);
            info!("{}", stats);
            defmt::assert!(stats.wakeups == 10);
            defmt::assert!(stats.deep_sleeps == if is_deep { 10 } else { 0 });
        }
    }

    /// For how long the hooks of a turn keep the interrupts off at once, also in the worst case: the task is the last one
    /// which the profiler knows, and something has started or stopped to keep the chip in EM1
    #[test]
    #[cfg(feature = "_profile")]
    #[timeout(30)]
    async fn interrupts_off(_p: Peripherals) {
        use efm32_s1_hal::{
            interrupt::{typelevel::Interrupt, Priority},
            profile,
        };

        // So that its handler doesn't keep the measuring interrupt from running, only its critical sections do
        interrupt::typelevel::CRYOTIMER::set_priority(Priority::P1);

        // The task of the test has the first place
        let last = executor::TASK + profile::MAX_TASKS as u32 - 2;
        executor::task_end(executor::TASK);
        for task in executor::TASK..last {
            executor::task_start(task);
            executor::task_end(task);
        }
        executor::task_start(last);

        let mut guard = None;
        let mut turns = || {
            for is_on in [true, false] {
                guard = is_on.then(WakeGuard::new);
                executor::task_end(last);
                executor::idle();
                interrupt();
                executor::poll_start();
                executor::task_start(last);
            }
        };
        let mut checks = Checks::new("off");
        let longest = testsuite::race::longest_delay(&mut turns);
        checks.between("interrupts_off", longest, documented::INTERRUPTS_OFF[0]);
        #[cfg(feature = "profile-trace")]
        {
            static TRACE: profile::TraceBuffer<256> = profile::TraceBuffer::new();
            profile::start_trace(&TRACE);
            checks.phase = "trace";
            let longest = testsuite::race::longest_delay(&mut turns);
            checks.between("interrupts_off", longest, documented::INTERRUPTS_OFF[1]);
        }
        checks.finish();
    }
}
