//! What the profiler costs, in cycles of the core clock
//!
//! Without the profiler, this checks what the executor and the HAL need by themselves (`testsuite::chip`). With it, what
//! comes on top has to be what the documentation of `efm32_s1_hal::profile` says, for each set of its features: change both
//! together. All the numbers are logged with `COST` in front, to compare one version of the profiler with another one.
//!
//! The numbers are the ones of the EFM32PG1B with its internal oscillator, at 19 MHz. They are the same in every build
//! there, since the flash has no wait state. With one, the same code takes 10 to 40 % more cycles, and some more or less
//! with where it ends up in the flash: the other chips and clocks only have to be near.

#![no_std]
#![no_main]

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use cortex_m::peripheral::{DWT, NVIC};
use defmt::{assert, error, info, unwrap};
use efm32_s1_hal::{bind_interrupts, emu::WakeGuard, interrupt, pac};
use embassy_executor::Spawner;
use embassy_futures::yield_now;
use testsuite::chip;

static INTERRUPTS: AtomicU32 = AtomicU32::new(0);

/// Counts its calls, and wakes up nothing
struct CountHandler;

impl interrupt::typelevel::Handler<interrupt::typelevel::CRYOTIMER> for CountHandler {
    unsafe fn on_interrupt() {
        INTERRUPTS.fetch_add(1, Relaxed);
    }
}

bind_interrupts!(struct Irqs {
    CRYOTIMER => CountHandler;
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

/// A turn of the executor, in which it wakes up, polls all the tasks of the test and goes idle
async fn turn() -> u32 {
    const TURNS: u32 = 64;

    let mut fewest = u32::MAX;
    for _ in 0..8 {
        let start = DWT::cycle_count();
        for _ in 0..TURNS {
            yield_now().await;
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

/// What a program does all the time, in cycles
#[derive(Clone, Copy)]
struct Cycles {
    /// A turn of the executor with one task
    turn: u32,
    /// Each further task of a turn
    task: u32,
    /// An interrupt during a task
    interrupt: u32,
    /// Something starts to keep the chip in EM1, and stops
    guard: u32,
}

impl Cycles {
    /// Without the profiler
    const BASE: Self = Self {
        turn: chip::TURN_CYCLES,
        task: chip::TASK_CYCLES,
        interrupt: chip::INTERRUPT_CYCLES,
        guard: chip::GUARD_CYCLES,
    };

    async fn measure() -> Self {
        let one = turn().await;

        // SAFETY: the test only spawns tasks on the executor which it runs on
        let spawner = unsafe { Spawner::for_current_executor().await };
        IS_YIELDING.store(true, Relaxed);
        spawner.spawn(unwrap!(yielder().ok()));
        yield_now().await;
        let both = turn().await;
        // Until the task is over, for the next call
        IS_YIELDING.store(false, Relaxed);
        for _ in 0..2 {
            yield_now().await;
        }

        Self {
            turn: one,
            task: both.saturating_sub(one),
            interrupt: fewest(interrupt),
            guard: fewest(|| drop(WakeGuard::new())),
        }
    }

    /// What `self` takes more than `base`
    #[cfg(feature = "_profile")]
    fn more_than(self, base: Self) -> Self {
        Self {
            turn: self.turn.saturating_sub(base.turn),
            task: self.task.saturating_sub(base.task),
            interrupt: self.interrupt.saturating_sub(base.interrupt),
            guard: self.guard.saturating_sub(base.guard),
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
        /// To a turn of the executor with one task
        pub turn: [u32; 2],
        /// For each further task of a turn
        pub task: [u32; 2],
        /// To an interrupt whose handler is bound, with `profile-interrupts`
        pub interrupt: [u32; 2],
    }

    #[rustfmt::skip]
    pub const ROW: Row = match (STATS, TASKS, TRACE) {
        // `profile-interrupts` alone
        (false, false, false) => Row { turn: [130, 130], task: [0, 0], interrupt: [110, 110] },
        (true, false, false) => Row { turn: [270, 270], task: [10, 10], interrupt: [170, 170] },
        (false, true, false) => Row { turn: [410, 410], task: [260, 260], interrupt: [170, 170] },
        (true, true, false) => Row { turn: [550, 550], task: [290, 290], interrupt: [210, 210] },
        (false, false, true) => Row { turn: [600, 770], task: [220, 280], interrupt: [150, 210] },
        (true, false, true) => Row { turn: [680, 850], task: [270, 330], interrupt: [190, 250] },
        (false, true, true) => Row { turn: [700, 870], task: [300, 370], interrupt: [210, 270] },
        (true, true, true) => Row { turn: [760, 940], task: [340, 400], interrupt: [230, 290] },
    };

    /// An interrupt which wakes up the CPU takes up to this much more than one during a task. Only with `profile-stats`
    /// or `profile-trace`, which have something to do at a wake-up
    pub const WAKE_UP: Option<[u32; 2]> = if STATS || TRACE {
        Some([130, 250])
    } else {
        None
    };
    /// Something starts or stops to keep the chip in EM1, which only `profile-trace` wants to know: without a trace, and
    /// the range while one runs
    pub const BLOCKER: Option<(u32, [u32; 2])> = if TRACE { Some((80, [130, 170])) } else { None };
    /// The range of the longest time with the interrupts off
    pub const INTERRUPTS_OFF: [[u32; 2]; 2] = if TASKS || TRACE {
        [[230, 270], [400, 440]]
    } else {
        [[70, 80]; 2]
    };
}

/// The hooks of the executor, which the profiler implements. The test calls them as an executor does, to be at a known
/// place of a turn. The profiler then takes the rest of the test for a poll of [`TASK`]
#[cfg(feature = "_profile")]
mod executor {
    unsafe extern "Rust" {
        fn _embassy_trace_poll_start(executor: u32);
        fn _embassy_trace_executor_idle(executor: u32);
        fn _embassy_trace_task_exec_begin(executor: u32, task: u32);
        fn _embassy_trace_task_exec_end(executor: u32, task: u32);
    }

    /// The profiler doesn't tell the executors apart
    const EXECUTOR: u32 = 0;
    /// A task which doesn't exist, as the tasks from this one on
    pub const TASK: u32 = 0x1000_0000;

    pub fn poll_start() {
        // SAFETY: the profiler of the HAL defines the hooks, which can be called anywhere
        unsafe { _embassy_trace_poll_start(EXECUTOR) }
    }

    pub fn idle() {
        // SAFETY: as above
        unsafe { _embassy_trace_executor_idle(EXECUTOR) }
    }

    pub fn task_start(task: u32) {
        // SAFETY: as above
        unsafe { _embassy_trace_task_exec_begin(EXECUTOR, task) }
    }

    pub fn task_end(task: u32) {
        // SAFETY: as above
        unsafe { _embassy_trace_task_exec_end(EXECUTOR, task) }
    }
}

/// Each hook of a turn by itself, with an interrupt which wakes up the CPU. Returns the cycles of that one
#[cfg(feature = "_profile")]
fn hooks(checks: &Checks) -> u32 {
    const NAMES: [&str; 5] = [
        "hook_task_end",
        "hook_idle",
        "interrupt_asleep",
        "hook_poll_start",
        "hook_task_start",
    ];

    let mut fewest = [u32::MAX; 5];
    for _ in 0..64 {
        let turn = [
            cycles(|| executor::task_end(executor::TASK)),
            cycles(executor::idle),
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
    fewest[2]
}

#[cfg(feature = "_profile")]
async fn check(phase: &'static str, is_tracing: bool) {
    use documented::*;

    let mut checks = Checks::new(phase);
    let cycles = Cycles::measure().await;
    let more = cycles.more_than(Cycles::BASE);
    let state = is_tracing as usize;

    checks.about("turn", more.turn, ROW.turn[state]);
    checks.about("task", more.task, ROW.task[state]);
    // What the profiler doesn't change is only logged: these numbers differ by a few cycles from the ones of the build
    // without it anyway, since the compiler has other code around them
    match INTERRUPTS {
        true => checks.about("interrupt", more.interrupt, ROW.interrupt[state]),
        false => checks.log("interrupt", more.interrupt),
    }
    // The start and the stop
    let blocker = more.guard / 2;
    match (BLOCKER, is_tracing) {
        (Some((expected, _)), false) => checks.about("blocker", blocker, expected),
        (Some((_, range)), true) => checks.between("blocker", blocker, range),
        (None, _) => checks.log("blocker", blocker),
    }

    let wake_up = hooks(&checks).saturating_sub(cycles.interrupt);
    match (WAKE_UP, INTERRUPTS) {
        (Some(most), true) => checks.between("interrupt_wake_up", wake_up, [0, most[state]]),
        _ => checks.log("interrupt_wake_up", wake_up),
    }
    checks.finish();
}

#[embedded_test::tests]
mod tests {
    use super::*;
    use efm32_s1_hal::Peripherals;

    #[init]
    fn init() -> Peripherals {
        let p = testsuite::init();
        testsuite::enable_cycle_counter();
        // SAFETY: its handler is bound, and no test needs a critical section which the interrupt would break
        unsafe { NVIC::unmask(pac::Interrupt::CRYOTIMER) };
        p
    }

    /// What the executor and the HAL need by themselves
    #[test]
    #[cfg(not(feature = "_profile"))]
    #[timeout(10)]
    async fn without_profiler(_p: Peripherals) {
        let mut checks = Checks::new("base");
        let (cycles, base) = (Cycles::measure().await, Cycles::BASE);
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
        check("off", false).await;

        #[cfg(feature = "profile-trace")]
        {
            use efm32_s1_hal::profile;

            static TRACE: profile::TraceBuffer<256> = profile::TraceBuffer::new();
            profile::start_trace(&TRACE);
            check("trace", true).await;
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
