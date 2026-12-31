//! Profiling: how long the CPU is active and asleep, how long each Embassy task runs, and what happens when
//!
//! ```rust,ignore
//! loop {
//!     Timer::after_secs(10).await;
//!     info!("{}", profile::stats());
//!     for task in profile::tasks() {
//!         info!("{}", task);
//!     }
//!     profile::reset();
//! }
//! ```
//!
//! Each part has its feature, so that a program only pays for the ones which it uses:
//!
//! | Feature              | What it adds                                                                        |
//! |----------------------|-------------------------------------------------------------------------------------|
//! | `profile-stats`      | [`stats`]: how long the CPU is active, asleep and in deep sleep                     |
//! | `profile-tasks`      | [`tasks`]: how long each task runs                                                  |
//! | `profile-trace`      | [`start_trace`]: the events which `tools/live/live.py` shows in real time           |
//! | `profile-interrupts` | Tells the other parts when the interrupt handlers run. By itself, it does nothing   |
//! | `profile`            | All of them                                                                         |
//!
//! Any of them implements the trace hooks of `embassy-executor`, so nothing else in the program can use them. They work with
//! all the executors of the program together, also if one of them interrupts another one.
//!
//! With [`start_trace`], `tools/live/live.py` shows what the tasks and the interrupts do, and what keeps the chip in EM1,
//! together with its current consumption.
//!
//! [`Task::id`] is the address of the task, which `nm -C` finds in the program. It's also what `SpawnToken::id()` returns.
//!
//! ## Cost
//!
//! In cycles of the core clock which the profiler adds to a program without it, measured on an EFM32PG1B at 19 MHz, the
//! clock after a reset, where 1000 cycles are 53 µs. A "turn" is one in which the executor wakes up, polls one task and
//! goes idle. Where there are two numbers, the second one is while a trace runs:
//!
//! | Features                                          | A turn   | Each further task | An interrupt | Flash  | RAM       |
//! |---------------------------------------------------|----------|-------------------|--------------|--------|-----------|
//! | `profile-stats`                                   | 270      | 10                | 170          | 0.8 KB | 60 bytes  |
//! | `profile-tasks`                                   | 410      | 260               | 170          | 1.2 KB | 480 bytes |
//! | `profile-stats`, `profile-tasks`                  | 550      | 290               | 210          | 1.7 KB | 520 bytes |
//! | `profile-trace`                                   | 600, 770 | 220, 280          | 150, 210     | 3.3 KB | 330 bytes |
//! | `profile-stats`, `profile-trace`                  | 680, 850 | 270, 330          | 190, 250     | 4.0 KB | 370 bytes |
//! | `profile-tasks`, `profile-trace`                  | 700, 870 | 300, 370          | 210, 270     | 4.3 KB | 660 bytes |
//! | `profile-stats`, `profile-tasks`, `profile-trace` | 760, 940 | 340, 400          | 230, 290     | 4.7 KB | 690 bytes |
//!
//! - The interrupts only cost something with `profile-interrupts`, and only the ones whose handler is bound with
//!   [`bind_interrupts!`](crate::bind_interrupts). One which wakes up the CPU takes up to 130 cycles more, and up to 250
//!   more while a trace runs. The feature itself adds up to 20 cycles to a turn, 0.5 to 1.4 KB of flash and 12 bytes of
//!   RAM: `profile` has 6.1 KB. Without the other parts, it still costs 130 cycles for a turn and 110 for an interrupt.
//! - The flash and the RAM are what a program with seven tasks got larger by, built for size (`opt-level = "s"`, with
//!   LTO). With `opt-level = 2` it was up to 50 % more flash, and on the EFM32GG11B up to 0.6 KB more for the trace. The
//!   buffer of the trace comes on top of the RAM, with 4 bytes for each word.
//! - A task which logs [`stats`] and [`tasks`] every few seconds, and calls [`reset`], adds 1.4 to 2.4 KB of flash, mostly
//!   for the divisions of 64 bits, and its own RAM.
//! - Whenever something starts or stops to keep the chip in EM1, `profile-trace` takes about 80 cycles, and 130 to 170
//!   while a trace runs.
//! - All of this runs with the interrupts off: for up to 80 cycles at once with `profile-stats` alone, up to 270 with the
//!   other parts, and up to 440 while a trace runs. Without `profile-interrupts`, the handlers themselves aren't delayed.
//! - With a wait state of the flash, the same code takes more cycles, and how many more also depends on where it ends up
//!   in the flash. The EFM32PG1B has one above 25 MHz, and then needs 10 to 25 % more: at 40 MHz, `profile` with a running
//!   trace adds 1160 cycles to a turn, which are 29 µs. The EFM32GG11B needs up to 10 % more than the table at 19 MHz, and
//!   20 to 40 % more at 50 MHz.
//! - A program has more than turns: that one with seven tasks, a display and touch pads wakes up 310 times in a second,
//!   and is active for 13 % of the time. At 40 MHz, `profile` with a running trace took 1.6 % of the time more than
//!   `profile-stats` alone, which are 2000 cycles for each wake-up: for its interrupts, for what starts and stops to keep
//!   the chip in EM1, and for the turns in which the executor finds no task. What `profile-stats` takes itself can't be
//!   measured that way: 0.2 to 0.5 %, by the table.
//! - The test `profile_cost` of the testsuite measures the cycles of the table, with each set of the features.
//!
//! ## Accuracy
//!
//! The active time is measured with the cycle counter of the core (`DWT`), and the time asleep with the embassy time
//! driver, which rounds each sleep to its ticks.
//!
//! - Interrupt handlers count as part of the task which they interrupt, or only as part of [`Stats::active`] if there is none.
//! - Interrupts are only known with the feature `profile-interrupts`, and if their handlers are bound with
//!   [`bind_interrupts!`](crate::bind_interrupts). The others count as sleep if they wake up the CPU, until the executor runs.
//!   Define an interrupt with `#[interrupt]` of [`pac`](crate::pac) instead, or leave the feature out, if it has to react
//!   faster than the measurement allows, which takes 5 to 10 µs at 40 MHz.
//! - Code which runs outside of the tasks isn't measured, such as an own `main()` before it starts the executor.
//! - Call [`reset`] after changing the frequency of the core clock, since all the cycles are converted with the current one.
//! - A single poll of a task can't be measured if it takes longer than 2³² cycles, which are 107 s at 40 MHz.
//! - While a debugger is connected, the high frequency clocks keep running in EM2 and EM3 (RM 5.3.2). The times are the
//!   same, but the current consumption isn't.

// `profile-interrupts` alone builds, and has nothing to tell anybody
#![cfg_attr(
    not(any(
        feature = "profile-stats",
        feature = "profile-tasks",
        feature = "profile-trace"
    )),
    allow(dead_code, unused_imports)
)]

#[cfg(feature = "profile-trace")]
mod trace;

#[cfg(feature = "profile-trace")]
pub(crate) use trace::set_next_alarm;
#[cfg(feature = "profile-trace")]
pub use trace::{TraceBuffer, start_trace};

use core::cell::RefCell;
#[cfg(feature = "profile-stats")]
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
#[cfg(any(feature = "profile-stats", feature = "profile-tasks"))]
use core::time::Duration;
use cortex_m::peripheral::{DCB, DWT};
use critical_section::Mutex;
#[cfg(any(feature = "profile-stats", feature = "profile-trace"))]
use embassy_time_driver::now;
#[cfg(feature = "profile-trace")]
use trace::Kind;

// The feature `trace` of the executor calls the hooks at the end of this file
use embassy_executor as _;

/// Number of tasks which [`tasks`] and the trace can tell apart
///
/// The time of further tasks is only part of [`Stats::active`].
pub const MAX_TASKS: usize = 16;

/// How the CPU spent its time since [`init`](crate::init), or since the last [`reset`]
#[cfg(feature = "profile-stats")]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    /// All of the time
    pub total: Duration,
    /// Time in which the executors and the interrupt handlers were running (EM0)
    pub active: Duration,
    /// Time in which the CPU was asleep, with the high frequency clocks running (EM1)
    pub sleep: Duration,
    /// Time in which the CPU was asleep, without the high frequency clocks (EM2 or EM3)
    pub deep_sleep: Duration,
    /// How often a task ran after a sleep
    pub wakeups: u32,
    /// How often the CPU woke up from [`Stats::deep_sleep`]
    pub deep_sleeps: u32,
}

/// How long a task ran since [`init`](crate::init), or since the last [`reset`]
#[cfg(feature = "profile-tasks")]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Task {
    /// Address of the task
    pub id: u32,
    /// Time in which the task was running
    pub active: Duration,
    /// The longest time in which the task was running until it had to wait again, which delays the other tasks of its
    /// executor
    pub longest_poll: Duration,
    /// How often the task ran
    pub polls: u32,
}

/// How the CPU spent its time so far
#[cfg(feature = "profile-stats")]
pub fn stats() -> Stats {
    use embassy_time_driver::TICK_HZ;

    // Only the numbers are copied with the interrupts off: converting them takes ten times as long
    let (total, active, deep_sleep, deep_sleeps) = with(|profiler| {
        profiler.account();
        (
            now().saturating_sub(profiler.start),
            profiler.active,
            profiler.deep_sleep,
            profiler.deep_sleeps,
        )
    });

    let total = duration(total, TICK_HZ);
    let active = duration(active, core_clock());
    let deep_sleep = duration(deep_sleep, TICK_HZ);
    Stats {
        total,
        active,
        sleep: total.saturating_sub(active).saturating_sub(deep_sleep),
        deep_sleep,
        wakeups: WAKEUPS.load(Relaxed),
        deep_sleeps,
    }
}

/// The tasks which ran so far, up to [`MAX_TASKS`]
#[cfg(feature = "profile-tasks")]
pub fn tasks() -> impl Iterator<Item = Task> {
    let core_clock = core_clock();
    (0..MAX_TASKS).filter_map(move |n| {
        // As in `stats`
        let (id, active, longest_poll, polls) = with(|profiler| {
            profiler.account();

            let task = &profiler.tasks[n];
            let active = task.active + task.poll as u64;
            (
                task.id,
                active,
                task.longest_poll.max(task.poll),
                task.polls,
            )
        });

        (polls > 0).then(|| Task {
            id,
            active: duration(active, core_clock),
            longest_poll: duration(longest_poll as u64, core_clock),
            polls,
        })
    })
}

/// Start again from zero
pub fn reset() {
    // Reading the clocks from their registers takes long, so not with the interrupts off
    #[cfg(feature = "profile-trace")]
    let core_clock = core_clock();
    with(|profiler| {
        profiler.account();

        #[cfg(feature = "profile-stats")]
        {
            profiler.start = now();
            profiler.active = 0;
            profiler.deep_sleep = 0;
            profiler.deep_sleeps = 0;
            WAKEUPS.store(0, Relaxed);
        }
        #[cfg(feature = "profile-tasks")]
        {
            for task in &mut profiler.tasks {
                *task = Slot {
                    id: task.id,
                    ..Slot::FREE
                };
            }
            // The polls which aren't done yet start again now
            for task in profiler.executors.iter().take(profiler.running).flatten() {
                profiler.tasks[*task].polls = 1;
            }
        }
        #[cfg(feature = "profile-trace")]
        trace::set_core_clock(core_clock);
    });
}

#[cfg(all(feature = "defmt", feature = "profile-stats"))]
impl defmt::Format for Stats {
    fn format(&self, f: defmt::Formatter) {
        defmt::write!(
            f,
            "{=u64:us} s: active {=u64:us} s, sleep {=u64:us} s, deep sleep {=u64:us} s, {} wakeups, {} from deep sleep",
            self.total.as_micros() as u64,
            self.active.as_micros() as u64,
            self.sleep.as_micros() as u64,
            self.deep_sleep.as_micros() as u64,
            self.wakeups,
            self.deep_sleeps
        )
    }
}

#[cfg(all(feature = "defmt", feature = "profile-tasks"))]
impl defmt::Format for Task {
    fn format(&self, f: defmt::Formatter) {
        defmt::write!(
            f,
            "task {=u32:#010x}: active {=u64:us} s, longest poll {=u64:us} s, {} polls",
            self.id,
            self.active.as_micros() as u64,
            self.longest_poll.as_micros() as u64,
            self.polls
        )
    }
}

/// Number of executors which can interrupt each other: one for each interrupt priority, and the one of the thread mode
#[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
const MAX_EXECUTORS: usize = 9;

static PROFILER: Mutex<RefCell<Profiler>> = Mutex::new(RefCell::new(Profiler {
    accounted: 0,
    running: 0,
    #[cfg(feature = "profile-interrupts")]
    interrupts: 0,
    #[cfg(feature = "profile-stats")]
    start: 0,
    #[cfg(feature = "profile-stats")]
    active: 0,
    #[cfg(feature = "profile-stats")]
    deep_sleep: 0,
    #[cfg(feature = "profile-stats")]
    deep_sleeps: 0,
    #[cfg(feature = "profile-stats")]
    asleep: 0,
    #[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
    executors: [None; MAX_EXECUTORS],
    #[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
    tasks: [Slot::FREE; MAX_TASKS],
    #[cfg(feature = "profile-trace")]
    trace: &[],
    #[cfg(feature = "profile-trace")]
    state: trace::State::NEW,
}));

/// [`Stats::wakeups`]. The hook which counts them needs nothing else, so it doesn't turn the interrupts off for it
#[cfg(feature = "profile-stats")]
static WAKEUPS: AtomicU32 = AtomicU32::new(0);

/// Whether a task ran since the CPU woke up
#[cfg(feature = "profile-stats")]
static HAS_RUN: AtomicBool = AtomicBool::new(false);

fn with<R>(f: impl FnOnce(&mut Profiler) -> R) -> R {
    critical_section::with(|cs| f(&mut PROFILER.borrow_ref_mut(cs)))
}

struct Profiler {
    /// Value of the cycle counter at the last [`Self::account`]
    accounted: u32,
    /// Number of executors which are running: more than one if the executor of an interrupt interrupts another one
    running: usize,
    /// Number of interrupt handlers which are running, and interrupt each other
    #[cfg(feature = "profile-interrupts")]
    interrupts: usize,
    /// Tick of the last [`reset`]
    #[cfg(feature = "profile-stats")]
    start: u64,
    /// Cycles in which the CPU was awake
    #[cfg(feature = "profile-stats")]
    active: u64,
    /// Ticks in EM2 or EM3
    #[cfg(feature = "profile-stats")]
    deep_sleep: u64,
    #[cfg(feature = "profile-stats")]
    deep_sleeps: u32,
    /// Tick at which the CPU fell asleep
    #[cfg(feature = "profile-stats")]
    asleep: u64,
    /// The running executors, with the index of the task which they poll. The last one interrupts the others
    #[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
    executors: [Option<usize>; MAX_EXECUTORS],
    /// The trace only needs to know which task has which index
    #[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
    tasks: [Slot; MAX_TASKS],
    /// The buffer of [`start_trace`]
    #[cfg(feature = "profile-trace")]
    trace: &'static [core::sync::atomic::AtomicU32],
    #[cfg(feature = "profile-trace")]
    state: trace::State,
}

#[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
struct Slot {
    /// `0` if the slot is free
    id: u32,
    /// Cycles of the polls which are done
    #[cfg(feature = "profile-tasks")]
    active: u64,
    /// Cycles of the current poll
    #[cfg(feature = "profile-tasks")]
    poll: u32,
    /// Cycles of the longest poll
    #[cfg(feature = "profile-tasks")]
    longest_poll: u32,
    #[cfg(feature = "profile-tasks")]
    polls: u32,
}

#[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
impl Slot {
    const FREE: Self = Self {
        id: 0,
        #[cfg(feature = "profile-tasks")]
        active: 0,
        #[cfg(feature = "profile-tasks")]
        poll: 0,
        #[cfg(feature = "profile-tasks")]
        longest_poll: 0,
        #[cfg(feature = "profile-tasks")]
        polls: 0,
    };
}

impl Profiler {
    /// Account for the time since the last call. Has to be called before anything changes
    #[inline]
    fn account(&mut self) {
        // A debug probe switches the cycle counter off when it disconnects. How long ago that was isn't known
        let is_counting = is_cycle_counter_enabled();
        if !is_counting {
            enable_cycle_counter();
        }
        let count = DWT::cycle_count();

        #[cfg(any(feature = "profile-stats", feature = "profile-tasks"))]
        if is_counting && self.is_awake() {
            let cycles = count.wrapping_sub(self.accounted);
            #[cfg(feature = "profile-stats")]
            {
                self.active = self.active.wrapping_add(cycles as u64);
            }
            #[cfg(feature = "profile-tasks")]
            if let Some(task) = self.current_task() {
                task.poll = task.poll.wrapping_add(cycles);
            }
        }
        self.accounted = count;
    }

    #[inline]
    fn is_awake(&self) -> bool {
        #[cfg(feature = "profile-interrupts")]
        let interrupts = self.interrupts;
        #[cfg(not(feature = "profile-interrupts"))]
        let interrupts = 0;
        self.running > 0 || interrupts > 0
    }

    /// Has to be called before the first executor or interrupt handler runs
    #[inline]
    fn wake_up(&mut self) {
        #[cfg(feature = "profile-stats")]
        HAS_RUN.store(false, Relaxed);

        #[cfg(any(feature = "profile-stats", feature = "profile-trace"))]
        {
            use crate::pac::EMU;

            let now = now();
            // Without the script, it wouldn't have been awake
            #[cfg(feature = "profile-trace")]
            let has_waited = trace::has_waited();
            #[cfg(not(feature = "profile-trace"))]
            let has_waited = false;
            let was_deep = has_waited | EMU.if_().read().em23wakeup();
            if was_deep {
                EMU.ifc().write(|w| w.set_em23wakeup(true));
                #[cfg(feature = "profile-stats")]
                {
                    self.deep_sleep += now.saturating_sub(self.asleep.max(self.start));
                    self.deep_sleeps = self.deep_sleeps.wrapping_add(1);
                }
            }
            #[cfg(feature = "profile-trace")]
            {
                let kind = match was_deep {
                    true => Kind::WakeUpDeep,
                    false => Kind::WakeUp,
                };
                self.record_sleep(kind, now);
            }
        }
    }

    /// Has to be called after the last executor or interrupt handler
    #[inline]
    fn fall_asleep(&mut self) {
        #[cfg(any(feature = "profile-stats", feature = "profile-trace"))]
        {
            let now = now();
            #[cfg(feature = "profile-stats")]
            {
                self.asleep = now;
            }
            #[cfg(feature = "profile-trace")]
            self.record_sleep(Kind::Sleep, now);
        }
    }

    /// The executor which interrupts all the others
    #[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
    #[inline]
    fn current_executor(&mut self) -> Option<&mut Option<usize>> {
        self.executors.get_mut(self.running.wrapping_sub(1))
    }

    #[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
    #[inline]
    fn current_task(&mut self) -> Option<&mut Slot> {
        let task = (*self.current_executor()?)?;
        self.tasks.get_mut(task)
    }

    /// The index of the task which runs, for the trace: more than any index if it has no slot
    #[cfg(feature = "profile-trace")]
    #[inline]
    fn current_index(&mut self) -> u32 {
        match self.current_executor() {
            Some(Some(task)) => *task as u32,
            _ => u32::MAX,
        }
    }

    #[inline]
    fn executor_start(&mut self) {
        self.account();

        if !self.is_awake() {
            self.wake_up();
        }
        self.running += 1;
        #[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
        if let Some(executor) = self.current_executor() {
            *executor = None;
        }
    }

    #[inline]
    fn executor_idle(&mut self) {
        self.account();

        self.running = self.running.saturating_sub(1);
        if !self.is_awake() {
            self.fall_asleep();
        }
    }

    #[cfg(feature = "profile-interrupts")]
    #[inline]
    fn interrupt_start(&mut self, _number: u16) {
        self.account();

        if !self.is_awake() {
            self.wake_up();
        }
        self.interrupts += 1;
        #[cfg(feature = "profile-trace")]
        self.record(Kind::InterruptStart, _number as u32);
    }

    #[cfg(feature = "profile-interrupts")]
    #[inline]
    fn interrupt_end(&mut self, _number: u16) {
        self.account();

        #[cfg(feature = "profile-trace")]
        self.record(Kind::InterruptEnd, _number as u32);
        self.interrupts = self.interrupts.saturating_sub(1);
        if !self.is_awake() {
            self.fall_asleep();
        }
    }

    #[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
    #[inline]
    fn task_start(&mut self, id: u32) {
        self.account();

        let task = self.tasks.iter().position(|t| t.id == id || t.id == 0);
        if let Some(executor) = self.current_executor() {
            *executor = task;
        }
        if let (Some(_index), Some(task)) = (task, self.current_task()) {
            if task.id == 0 {
                task.id = id;
                #[cfg(feature = "profile-trace")]
                trace::set_task(_index, id);
            }
            #[cfg(feature = "profile-tasks")]
            {
                task.polls = task.polls.wrapping_add(1);
            }
        }
        #[cfg(feature = "profile-trace")]
        {
            let index = self.current_index();
            self.record(Kind::TaskStart, index);
        }
    }

    #[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
    #[inline]
    fn task_end(&mut self) {
        self.account();
        #[cfg(feature = "profile-trace")]
        {
            let index = self.current_index();
            self.record(Kind::TaskEnd, index);
        }

        #[cfg(feature = "profile-tasks")]
        if let Some(task) = self.current_task() {
            task.active += task.poll as u64;
            task.longest_poll = task.longest_poll.max(task.poll);
            task.poll = 0;
        }
        if let Some(executor) = self.current_executor() {
            *executor = None;
        }
    }
}

const TRCENA: u32 = 1 << 24;
const CYCCNTENA: u32 = 1;

#[inline]
fn is_cycle_counter_enabled() -> bool {
    // SAFETY: reading the registers has no side effects
    unsafe { (*DCB::PTR).demcr.read() & TRCENA != 0 && (*DWT::PTR).ctrl.read() & CYCCNTENA != 0 }
}

/// `cortex_m::Peripherals::steal()` isn't used for this, since the user couldn't take the core peripherals after it
fn enable_cycle_counter() {
    // SAFETY: only called in a critical section, and no other bits are changed
    unsafe {
        (*DCB::PTR).demcr.modify(|w| w | TRCENA);
        (*DWT::PTR).ctrl.modify(|w| w | CYCCNTENA);
    }
}

fn core_clock() -> u64 {
    use crate::{Registers, cmu::Clocks, peripherals};

    Clocks::from_registers(peripherals::Cmu::REGS).hf_core_clk() as u64
}

/// Convert a number of clock ticks of the given frequency
#[cfg(any(feature = "profile-stats", feature = "profile-tasks"))]
fn duration(ticks: u64, frequency: u64) -> Duration {
    let nanos = (ticks % frequency) * 1_000_000_000 / frequency;
    Duration::new(ticks / frequency, nanos as u32)
}

/// Something starts or stops to keep the chip in EM1: a bit of a word of the blockers, see [`crate::emu`]
#[cfg(feature = "profile-trace")]
pub(crate) fn blocker_changed(word: usize, bit: u32, is_on: bool) {
    with(|profiler| {
        if !profiler.trace.is_empty() {
            // The time of the events is the one of the last call
            profiler.account();
            profiler.record_blocker(word, bit, is_on);
        }
    });
}

/// An interrupt handler starts to run, see [`crate::handle_interrupt`]
#[cfg(feature = "profile-interrupts")]
pub(crate) fn interrupt_start(number: u16) {
    with(|profiler| profiler.interrupt_start(number));
}

/// An interrupt handler is done
#[cfg(feature = "profile-interrupts")]
pub(crate) fn interrupt_end(number: u16) {
    with(|profiler| profiler.interrupt_end(number));
}

// Trace hooks of the executor, see the docs of `embassy_executor::raw::trace`

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_poll_start(_executor: u32) {
    #[cfg(feature = "profile-trace")]
    trace::executor_start();
    with(|profiler| profiler.executor_start());
}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_executor_idle(_executor: u32) {
    with(|profiler| profiler.executor_idle());
    #[cfg(feature = "profile-trace")]
    trace::wait_for_script();
}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_exec_begin(_executor: u32, _task: u32) {
    #[cfg(feature = "profile-stats")]
    if !HAS_RUN.swap(true, Relaxed) {
        WAKEUPS.fetch_add(1, Relaxed);
    }
    #[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
    with(|profiler| profiler.task_start(_task));
}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_exec_end(_executor: u32, _task: u32) {
    #[cfg(any(feature = "profile-tasks", feature = "profile-trace"))]
    with(|profiler| profiler.task_end());
}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_new(_executor: u32, _task: u32) {}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_end(_executor: u32, _task: u32) {}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_ready_begin(_executor: u32, _task: u32) {
    #[cfg(feature = "profile-trace")]
    trace::task_ready();
}
