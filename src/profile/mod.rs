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
//! together with its current consumption, and at which `.await` each task waits. `tools/live/waits.py` tells that too, for
//! any program, and for one which sleeps in EM2 or EM3 most of the time if it has a trace. Neither of them ever stops the CPU.
//!
//! [`Task::id`] is the address of the task, which `nm -C` finds in the program. It's also what `SpawnToken::id()` returns.
//!
//! ## Cost
//!
//! In cycles of the core clock which the profiler adds to a program without it, measured on an EFM32PG1B at 19 MHz, the
//! clock after a reset, where 1000 cycles are 53 µs. A "wake-up" is everything around one sleep in EM1: the CPU wakes up,
//! the executor polls one task, finds no other one, and the CPU sleeps again. Where there are two numbers, the second
//! one is while a trace runs:
//!
//! | Features                                          | A wake-up | Each further task | An interrupt | Flash  | RAM       |
//! |---------------------------------------------------|-----------|-------------------|--------------|--------|-----------|
//! | `profile-stats`                                   | 290       | 70                | 125          | 0.9 KB | 70 bytes  |
//! | `profile-tasks`                                   | 280       | 165               | 0            | 1.0 KB | 420 bytes |
//! | `profile-stats`, `profile-tasks`                  | 430       | 200               | 125          | 1.9 KB | 460 bytes |
//! | `profile-trace`                                   | 470, 660  | 165, 220          | 115, 175     | 2.2 KB | 250 bytes |
//! | `profile-stats`, `profile-trace`                  | 510, 705  | 170, 230          | 145, 205     | 2.6 KB | 300 bytes |
//! | `profile-tasks`, `profile-trace`                  | 515, 710  | 205, 260          | 115, 175     | 2.8 KB | 580 bytes |
//! | `profile-stats`, `profile-tasks`, `profile-trace` | 560, 760  | 220, 275          | 140, 200     | 3.2 KB | 620 bytes |
//!
//! - The interrupts only cost something with `profile-interrupts`, and only the ones whose handler is bound with
//!   [`bind_interrupts!`](crate::bind_interrupts). One which wakes up the CPU takes up to 160 cycles more, and up to 275
//!   more while a trace runs. The feature itself adds up to 60 cycles to a wake-up, 0.5 to 0.8 KB of flash and 8 bytes of
//!   RAM: `profile` has 4.1 KB. Without `profile-stats` and `profile-trace` it adds nothing, since only these two want to
//!   know when a handler runs.
//! - A wake-up from EM2 or EM3 takes up to 135 cycles more with `profile-stats`, which then reads the time driver.
//! - A task which another task has woken up, as after `yield_now`, is polled without a sleep before it, which costs less
//!   than a wake-up: 20 cycles less with `profile-tasks` alone, 70 less with `profile-stats`, and with `profile-trace`
//!   100 less, or 250 less while a trace runs.
//! - The flash and the RAM are what a program with seven tasks got larger by, built for size (`opt-level = "s"`, with
//!   LTO). With `opt-level = 2` it was up to twice as much flash, and on the EFM32GG11B up to 0.9 KB more for the
//!   trace. The buffer of the trace comes on top of the RAM, with 4 bytes for each word.
//! - A task which logs [`stats`] and [`tasks`] every few seconds, and calls [`reset`], adds 1.7 to 2.3 KB of flash, mostly
//!   for the divisions of 64 bits, and its own RAM.
//! - Whenever something starts or stops to keep the chip in EM1, `profile-trace` takes about 20 cycles, and about 90
//!   while a trace runs.
//! - While a trace runs, the numbers of a task and of an interrupt are for a poll or a handler which is over within
//!   2000 cycles and during which nothing else was written to the trace: these take one word of it. The other ones
//!   take two, and 40 to 65 cycles more.
//! - All of this runs with the interrupts off: for up to 80 cycles at once with `profile-stats` alone, up to 315 with the
//!   other parts, and up to 415 while a trace runs. Without `profile-interrupts`, the handlers themselves aren't delayed.
//! - With a wait state of the flash, the same code takes more cycles, and how many more also depends on where it ends up
//!   in the flash. The EFM32PG1B has one above 25 MHz, and then needs 15 to 30 % more: at 40 MHz, `profile` with a running
//!   trace adds 1010 cycles to a wake-up, which are 25 µs. The EFM32GG11B needs up to 12 % more than the table at 19 MHz,
//!   and 35 to 45 % more at 50 MHz.
//! - A program has more than wake-ups: that one with seven tasks, a display and touch pads wakes up for a task 150 times
//!   in a second, and has more than twice as many interrupts, and four times as many starts and stops of what keeps the
//!   chip in EM1. At 40 MHz, `profile` with a running trace took 1.1 to 1.2 % of the time more than `profile-stats` alone,
//!   most of it for these two. What `profile-stats` takes itself can't be measured that way: 0.1 to 0.2 %, by the table.
//! - The test `profile_cost` of the testsuite measures the cycles of the table, with each set of the features.
//!
//! ## Accuracy
//!
//! The active time is measured with the cycle counter of the core (`DWT`), and the time asleep with the embassy time
//! driver, which rounds each sleep to its ticks.
//!
//! - Interrupt handlers count as part of the task which they interrupt, or only as part of [`Stats::active`] if there is none.
//! - Interrupts are only known with the feature `profile-interrupts`, and if their handlers are bound with
//!   [`bind_interrupts!`](crate::bind_interrupts). The others count as sleep if they wake up the CPU, until the executor
//!   polls a task. Define an interrupt with `#[interrupt]` of [`pac`](crate::pac) instead, or leave the feature out, if
//!   it has to react faster than the measurement allows, which takes 3 to 6 µs at 40 MHz.
//! - The CPU counts as awake from the first thing which runs after a sleep until nothing runs any more and no task is
//!   ready. So the time between two tasks, or between an interrupt handler and the task which it has woken up, is active
//!   time, and no sleep. A task which `embassy_executor::raw::wake_task_no_pend` has woken up is the exception: nothing
//!   tells the profiler that it's ready.
//! - A poll in which an executor finds no task isn't counted: its time is part of the sleep around it. The executor of
//!   the thread mode makes one after most of its wake-ups, and after an interrupt which has woken up no task.
//! - Code which runs outside of the tasks isn't measured, such as an own `main()` before it starts the executor.
//! - Call [`reset`] after changing the frequency of the core clock, since all the cycles are converted with the current one.
//! - A single poll of a task can't be measured if it takes longer than 2³² cycles, which are 107 s at 40 MHz.
//! - While a debugger is connected, the high frequency clocks keep running in EM2 and EM3 (RM 5.3.2). The times are the
//!   same, but the current consumption isn't.

// `profile-interrupts` alone builds, and has nothing to tell anybody
#![cfg_attr(
    not(any(feature = "_profile-cpu", feature = "_profile-executors")),
    allow(dead_code, unused_imports)
)]

#[cfg(feature = "profile-trace")]
mod trace;

#[cfg(feature = "profile-trace")]
pub(crate) use trace::set_next_alarm;
#[cfg(feature = "profile-trace")]
pub use trace::{TraceBuffer, start_trace};

use core::cell::UnsafeCell;
#[cfg(feature = "_profile-cpu")]
use core::sync::atomic::AtomicBool;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
#[cfg(any(feature = "profile-stats", feature = "profile-tasks"))]
use core::time::Duration;
use cortex_m::peripheral::{DCB, DWT};
use critical_section::CriticalSection;
#[cfg(feature = "_profile-cpu")]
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
    /// How often the CPU woke up for a task. Not counted: the tasks which ran before the CPU slept again, and the
    /// wake-ups for an interrupt handler which woke up no task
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
    let (total, active, deep_sleep, deep_sleeps, wakeups) = with(|profiler| {
        let count = profiler.count();
        profiler.account(count);
        (
            now().saturating_sub(profiler.start),
            profiler.active,
            profiler.deep_sleep,
            profiler.deep_sleeps,
            profiler.wakeups,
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
        wakeups,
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
            let count = profiler.count();
            let since = profiler.poll_since;
            let is_running = profiler.current_executor().map(|task| *task as usize) == Some(n);

            let task = &profiler.tasks[n];
            let poll = match is_running {
                true => task.poll.wrapping_add(count.wrapping_sub(since)),
                false => task.poll,
            };
            (
                task.id,
                task.active.wrapping_add(poll as u64),
                task.longest_poll.max(poll),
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
    #[cfg(any(feature = "_profile-cpu", feature = "_profile-executors"))]
    with(|profiler| {
        let _count = profiler.count();

        #[cfg(feature = "profile-stats")]
        {
            profiler.accounted = _count;
            profiler.start = now();
            profiler.active = 0;
            profiler.deep_sleep = 0;
            profiler.deep_sleeps = 0;
            profiler.wakeups = 0;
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
            profiler.poll_since = _count;
            for task in profiler.executors.iter().take(profiler.running) {
                if let Some(task) = profiler.tasks.get_mut(*task as usize) {
                    task.polls = 1;
                }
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
#[cfg(feature = "_profile-executors")]
const MAX_EXECUTORS: usize = 9;

/// In [`Profiler::executors`]: no task, or one for which there is no slot
#[cfg(feature = "_profile-executors")]
const NO_TASK: u8 = u8::MAX;

static PROFILER: Shared = Shared(UnsafeCell::new(Profiler {
    running: 0,
    #[cfg(all(feature = "_profile-cpu", feature = "profile-interrupts"))]
    interrupts: 0,
    #[cfg(feature = "_profile-cpu")]
    is_poll_next: false,
    #[cfg(feature = "profile-stats")]
    accounted: 0,
    #[cfg(feature = "profile-stats")]
    start: 0,
    #[cfg(feature = "profile-stats")]
    active: 0,
    #[cfg(feature = "profile-stats")]
    deep_sleep: 0,
    #[cfg(feature = "profile-stats")]
    deep_sleeps: 0,
    #[cfg(feature = "profile-stats")]
    wakeups: 0,
    #[cfg(feature = "profile-stats")]
    has_run: false,
    #[cfg(feature = "profile-stats")]
    asleep: 0,
    #[cfg(feature = "_profile-executors")]
    executors: [NO_TASK; MAX_EXECUTORS],
    #[cfg(feature = "_profile-executors")]
    tasks: [Slot::FREE; MAX_TASKS],
    #[cfg(feature = "profile-tasks")]
    poll_since: 0,
    #[cfg(feature = "profile-trace")]
    trace: &[],
    #[cfg(feature = "profile-trace")]
    state: trace::State::NEW,
}));

/// The state of the profiler, which only [`with`] hands out
struct Shared(UnsafeCell<Profiler>);

// SAFETY: `with` is the only access, with the interrupts off
unsafe impl Sync for Shared {}

/// Not a `RefCell`: its check costs each hook about 15 cycles
#[inline]
fn with<R>(f: impl FnOnce(&mut Profiler) -> R) -> R {
    critical_section::with(|cs| with_cs(cs, f))
}

/// For a caller which is in a critical section already
#[inline]
fn with_cs<R>(_cs: CriticalSection, f: impl FnOnce(&mut Profiler) -> R) -> R {
    // SAFETY: nothing else runs during the critical section, and no `f` calls this again: only this module and `trace`
    // can, and what they call there (the time driver, and the functions of `emu` which only read) doesn't call back
    f(unsafe { &mut *PROFILER.0.get() })
}

/// A bit for each poll which hasn't ended, the lowest one for the newest: whether it has polled a task. The others are
/// of the executors which that one has interrupted
///
/// A poll only counts from its first task on. Without one, nothing has happened for the profiler: the executor of the
/// thread mode polls once more without a task after most of its wake-ups, and after every interrupt which wakes up no
/// task. Only changed like a stack, so an interrupt leaves it as it was, and the hooks need no critical section for it.
static POLLS: AtomicU32 = AtomicU32::new(0);

/// Number of tasks which are ready, and which their executor hasn't started to poll yet
///
/// As long as there is one, the CPU doesn't sleep: the executor of the thread mode comes back from its `wfe` at once, and
/// the one of an interrupt has that interrupt pending. `embassy_executor::raw::wake_task_no_pend` isn't counted, which
/// only means that the profiler can take the time until the next poll for a sleep.
#[cfg(feature = "_profile-cpu")]
static READY: AtomicU32 = AtomicU32::new(0);

/// Whether EM2 or EM3 was next when the CPU fell asleep the last time
#[cfg(feature = "_profile-cpu")]
static WAS_DEEP_NEXT: AtomicBool = AtomicBool::new(false);

struct Profiler {
    /// Number of executors which are running: more than one if the executor of an interrupt interrupts another one
    running: usize,
    /// Number of interrupt handlers which are running, and interrupt each other
    #[cfg(all(feature = "_profile-cpu", feature = "profile-interrupts"))]
    interrupts: usize,
    /// Nothing runs, but a task is [`READY`]: the CPU stays awake until its executor polls it
    #[cfg(feature = "_profile-cpu")]
    is_poll_next: bool,
    /// Value of the cycle counter up to which [`Self::active`] has the time
    #[cfg(feature = "profile-stats")]
    accounted: u32,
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
    #[cfg(feature = "profile-stats")]
    wakeups: u32,
    /// Whether a task ran since the CPU woke up
    #[cfg(feature = "profile-stats")]
    has_run: bool,
    /// Tick at which the CPU fell asleep, if [`WAS_DEEP_NEXT`]: the time in EM1 is the rest
    #[cfg(feature = "profile-stats")]
    asleep: u64,
    /// The index of the task which each of the running executors polls, or [`NO_TASK`]. The last one interrupts the others
    #[cfg(feature = "_profile-executors")]
    executors: [u8; MAX_EXECUTORS],
    /// The trace only needs to know which task has which index
    #[cfg(feature = "_profile-executors")]
    tasks: [Slot; MAX_TASKS],
    /// Value of the cycle counter from which on the time of the task which runs isn't part of its [`Slot::poll`] yet
    #[cfg(feature = "profile-tasks")]
    poll_since: u32,
    /// The buffer of [`start_trace`]
    #[cfg(feature = "profile-trace")]
    trace: &'static [core::sync::atomic::AtomicU32],
    #[cfg(feature = "profile-trace")]
    state: trace::State,
}

#[cfg(feature = "_profile-executors")]
struct Slot {
    /// `0` if the slot is free
    id: u32,
    /// Cycles of the polls which are done
    #[cfg(feature = "profile-tasks")]
    active: u64,
    /// Cycles of the current poll, up to [`Profiler::poll_since`] while the task runs
    #[cfg(feature = "profile-tasks")]
    poll: u32,
    /// Cycles of the longest poll
    #[cfg(feature = "profile-tasks")]
    longest_poll: u32,
    #[cfg(feature = "profile-tasks")]
    polls: u32,
}

#[cfg(feature = "_profile-executors")]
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
    /// The cycle counter, for the hooks with which something starts to run. A debug probe switches it off when it
    /// disconnects. It keeps its value then, so the hooks after these read it without this check, and only count less
    /// time for it
    #[inline]
    fn count(&mut self) -> u32 {
        if !is_cycle_counter_enabled() {
            enable_cycle_counter();
        }
        DWT::cycle_count()
    }

    /// Count the time since the last call as active, if the CPU was awake. Has to be called before that changes
    #[cfg(feature = "_profile-cpu")]
    #[inline]
    fn account(&mut self, _count: u32) {
        #[cfg(feature = "profile-stats")]
        {
            if self.is_awake() {
                let cycles = _count.wrapping_sub(self.accounted);
                self.active = self.active.wrapping_add(cycles as u64);
            }
            self.accounted = _count;
        }
    }

    #[cfg(feature = "_profile-cpu")]
    #[inline]
    fn is_awake(&self) -> bool {
        #[cfg(feature = "profile-interrupts")]
        let interrupts = self.interrupts;
        #[cfg(not(feature = "profile-interrupts"))]
        let interrupts = 0;
        self.running > 0 || interrupts > 0 || self.is_poll_next
    }

    /// Has to be called before the first executor or interrupt handler runs
    #[cfg(feature = "_profile-cpu")]
    #[inline]
    fn wake_up(&mut self, count: u32) {
        #[cfg(feature = "profile-stats")]
        {
            self.has_run = false;
        }
        let was_deep = was_deep_sleep();
        if was_deep {
            self.end_deep_sleep();
        }
        #[cfg(feature = "profile-trace")]
        if self.is_tracing() {
            let kind = match was_deep {
                true => Kind::WakeUpDeep,
                false => Kind::WakeUp,
            };
            self.record_sleep(count, kind, now());
        }
        #[cfg(not(feature = "profile-trace"))]
        let _ = count;
    }

    /// The CPU woke up from EM2 or EM3, or would have slept there without the script of the trace
    #[cfg(feature = "_profile-cpu")]
    #[cold]
    fn end_deep_sleep(&mut self) {
        use crate::pac::EMU;

        EMU.ifc().write(|w| w.set_em23wakeup(true));
        #[cfg(feature = "profile-trace")]
        trace::end_wait();
        #[cfg(feature = "profile-stats")]
        {
            // If nobody saw it fall asleep, it's as if it had done so now
            let now = now();
            let asleep = match WAS_DEEP_NEXT.load(Relaxed) {
                true => self.asleep.max(self.start),
                false => now,
            };
            self.deep_sleep = self.deep_sleep.wrapping_add(now.saturating_sub(asleep));
            self.deep_sleeps = self.deep_sleeps.wrapping_add(1);
        }
    }

    /// Nothing runs any more. Returns whether the CPU sleeps now: it doesn't if a task is [`READY`]
    #[cfg(feature = "_profile-cpu")]
    #[inline]
    fn rest(&mut self, count: u32) -> bool {
        if READY.load(Relaxed) > 0 {
            self.is_poll_next = true;
            return false;
        }
        self.fall_asleep(count);
        true
    }

    #[cfg(feature = "_profile-cpu")]
    #[inline]
    fn fall_asleep(&mut self, _count: u32) {
        let is_deep = is_deep_sleep_next();
        WAS_DEEP_NEXT.store(is_deep, Relaxed);

        // The tick takes longer to read than the rest, and the time in EM1 needs none
        #[cfg(feature = "profile-trace")]
        let is_traced = self.is_tracing();
        #[cfg(not(feature = "profile-trace"))]
        let is_traced = false;
        if is_traced || (cfg!(feature = "profile-stats") && is_deep) {
            let _now = now();
            #[cfg(feature = "profile-stats")]
            {
                self.asleep = _now;
            }
            #[cfg(feature = "profile-trace")]
            if is_traced {
                let kind = match is_deep {
                    true => Kind::SleepDeep,
                    false => Kind::Sleep,
                };
                self.record_sleep(_count, kind, _now);
            }
        }
    }

    /// The executor which interrupts all the others
    #[cfg(feature = "_profile-executors")]
    #[inline]
    fn current_executor(&mut self) -> Option<&mut u8> {
        self.executors.get_mut(self.running.wrapping_sub(1))
    }

    /// The task which runs
    #[cfg(feature = "profile-tasks")]
    #[inline]
    fn current_task(&mut self) -> Option<&mut Slot> {
        let task = *self.current_executor()?;
        self.tasks.get_mut(task as usize)
    }

    /// The index of the task which runs, for the trace: more than any index if it has no slot
    #[cfg(feature = "profile-trace")]
    #[inline]
    fn current_index(&mut self) -> u32 {
        self.current_executor().map_or(NO_TASK, |task| *task) as u32
    }

    /// An executor polls its first task, which is what counts as the start of its poll
    #[inline]
    fn executor_start(&mut self) {
        let _count = self.count();

        // It interrupts the task which runs, if there is one
        #[cfg(feature = "profile-tasks")]
        {
            let since = self.poll_since;
            if let Some(task) = self.current_task() {
                task.poll = task.poll.wrapping_add(_count.wrapping_sub(since));
            }
        }
        #[cfg(feature = "_profile-cpu")]
        {
            self.account(_count);
            if !self.is_awake() {
                self.wake_up(_count);
            }
            self.is_poll_next = false;
        }
        self.running = self.running.wrapping_add(1);
        #[cfg(feature = "_profile-executors")]
        if let Some(executor) = self.current_executor() {
            *executor = NO_TASK;
        }
    }

    /// Returns whether the CPU sleeps now
    #[inline]
    fn executor_idle(&mut self) -> bool {
        #[cfg(any(feature = "_profile-cpu", feature = "profile-tasks"))]
        let count = DWT::cycle_count();

        #[cfg(feature = "_profile-cpu")]
        self.account(count);
        self.running = self.running.saturating_sub(1);
        // The task which it has interrupted goes on
        #[cfg(feature = "profile-tasks")]
        {
            self.poll_since = count;
        }
        #[cfg(feature = "_profile-cpu")]
        if !self.is_awake() {
            return self.rest(count);
        }
        false
    }

    #[cfg(all(feature = "_profile-cpu", feature = "profile-interrupts"))]
    #[inline]
    fn interrupt_start(&mut self, _number: u16) {
        // Whatever runs has already looked whether the cycle counter is on
        let count = match self.is_awake() {
            true => DWT::cycle_count(),
            false => self.count(),
        };
        self.account(count);

        if !self.is_awake() {
            self.wake_up(count);
        }
        self.interrupts = self.interrupts.wrapping_add(1);
        // Now, and not as a part of the word of its end: a handler which never ends would be missing in the trace
        #[cfg(feature = "profile-trace")]
        self.record(count, Kind::InterruptStart, _number as u32);
    }

    #[cfg(all(feature = "_profile-cpu", feature = "profile-interrupts"))]
    #[inline]
    fn interrupt_end(&mut self, _number: u16) {
        let count = DWT::cycle_count();
        self.account(count);

        #[cfg(feature = "profile-trace")]
        self.record_end(count, Kind::InterruptEnd, _number as u32);
        self.interrupts = self.interrupts.saturating_sub(1);
        if !self.is_awake() {
            self.rest(count);
        }
    }

    #[inline]
    fn task_start(&mut self, _id: u32) {
        let polls = POLLS.load(Relaxed);
        if polls & 1 == 0 {
            POLLS.store(polls | 1, Relaxed);
            self.executor_start();
        }

        #[cfg(feature = "_profile-cpu")]
        READY.store(READY.load(Relaxed).saturating_sub(1), Relaxed);
        #[cfg(feature = "profile-stats")]
        if !self.has_run {
            self.has_run = true;
            self.wakeups = self.wakeups.wrapping_add(1);
        }

        #[cfg(feature = "_profile-executors")]
        {
            let count = DWT::cycle_count();
            let slot = (self.tasks.iter_mut().enumerate())
                .find(|(_, task)| task.id == _id || task.id == 0);
            let index = match slot {
                Some((index, task)) => {
                    if task.id == 0 {
                        task.id = _id;
                        #[cfg(feature = "profile-trace")]
                        trace::set_task(index, _id);
                    }
                    #[cfg(feature = "profile-tasks")]
                    {
                        task.polls = task.polls.wrapping_add(1);
                    }
                    index as u8
                }
                None => NO_TASK,
            };
            if let Some(executor) = self.current_executor() {
                *executor = index;
            }
            #[cfg(feature = "profile-tasks")]
            {
                self.poll_since = count;
            }
            #[cfg(feature = "profile-trace")]
            self.record(count, Kind::TaskStart, index as u32);
        }
    }

    #[cfg(feature = "_profile-executors")]
    #[inline]
    fn task_end(&mut self) {
        let count = DWT::cycle_count();
        #[cfg(feature = "profile-trace")]
        {
            let index = self.current_index();
            self.record_end(count, Kind::TaskEnd, index);
        }

        #[cfg(feature = "profile-tasks")]
        {
            let since = self.poll_since;
            if let Some(task) = self.current_task() {
                let poll = task.poll.wrapping_add(count.wrapping_sub(since));
                task.active = task.active.wrapping_add(poll as u64);
                task.longest_poll = task.longest_poll.max(poll);
                task.poll = 0;
            }
        }
        if let Some(executor) = self.current_executor() {
            *executor = NO_TASK;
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
#[cold]
fn enable_cycle_counter() {
    // SAFETY: only called in a critical section, and no other bits are changed
    unsafe {
        (*DCB::PTR).demcr.modify(|w| w | TRCENA);
        (*DWT::PTR).ctrl.modify(|w| w | CYCCNTENA);
    }
}

/// Whether the CPU would enter EM2 or EM3 with its next sleep, and not EM1
#[cfg(feature = "_profile-cpu")]
#[inline]
fn is_deep_sleep_next() -> bool {
    use cortex_m::peripheral::SCB;

    const SLEEPDEEP: u32 = 1 << 2;
    // SAFETY: reading the register has no side effects
    unsafe { (*SCB::PTR).scr.read() & SLEEPDEEP != 0 }
}

/// Whether the CPU was in EM2 or EM3 since [`Profiler::end_deep_sleep`], or would have been there without the script of
/// the trace
#[cfg(feature = "_profile-cpu")]
#[inline]
fn was_deep_sleep() -> bool {
    #[cfg(feature = "profile-trace")]
    let has_waited = trace::has_waited();
    #[cfg(not(feature = "profile-trace"))]
    let has_waited = false;
    has_waited || crate::pac::EMU.if_().read().em23wakeup()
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

/// Whether a trace runs, which is all that wants to know what keeps the chip in EM1
#[cfg(feature = "profile-trace")]
#[inline]
pub(crate) fn is_tracing() -> bool {
    trace::is_started()
}

/// Something starts or stops to keep the chip in EM1: the bits of a word of the blockers which have `changed`, and the
/// word as it is now, see [`crate::emu`]. Only while [`is_tracing`]
#[cfg(feature = "profile-trace")]
pub(crate) fn blockers_changed(cs: CriticalSection, word: usize, changed: u32, after: u32) {
    with_cs(cs, |profiler| {
        profiler.record_blockers(DWT::cycle_count(), word, changed, after)
    });
}

/// An interrupt handler starts to run, see [`crate::handle_interrupt`]
#[cfg(all(feature = "_profile-cpu", feature = "profile-interrupts"))]
pub(crate) fn interrupt_start(number: u16) {
    with(|profiler| profiler.interrupt_start(number));
}

/// An interrupt handler is done
#[cfg(all(feature = "_profile-cpu", feature = "profile-interrupts"))]
pub(crate) fn interrupt_end(number: u16) {
    with(|profiler| profiler.interrupt_end(number));
}

// Trace hooks of the executor, see the docs of `embassy_executor::raw::trace`

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_poll_start(_executor: u32) {
    #[cfg(any(feature = "_profile-cpu", feature = "_profile-executors"))]
    POLLS.store(POLLS.load(Relaxed) << 1, Relaxed);
}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_executor_idle(_executor: u32) {
    #[cfg(any(feature = "_profile-cpu", feature = "_profile-executors"))]
    {
        let polls = POLLS.load(Relaxed);
        POLLS.store(polls >> 1, Relaxed);
        if polls & 1 == 0 {
            // A poll without a task
            // It still ends a sleep in EM2 or EM3, and may come before another kind of sleep than the last one: an
            // interrupt handler which the profiler doesn't know may have changed that
            #[cfg(feature = "_profile-cpu")]
            if was_deep_sleep() || is_deep_sleep_next() != WAS_DEEP_NEXT.load(Relaxed) {
                with(|profiler| profiler.executor_start());
            } else {
                // The CPU has only been awake for an interrupt handler, after which the script has its turn too
                #[cfg(all(feature = "profile-trace", feature = "profile-interrupts"))]
                trace::wait_for_script();
                return;
            }
            #[cfg(not(feature = "_profile-cpu"))]
            return;
        }
        // Not a function of its own, which costs a wake-up more than a poll without a task gets cheaper by it
        let _is_asleep = with(|profiler| profiler.executor_idle());
        #[cfg(feature = "profile-trace")]
        if _is_asleep {
            trace::wait_for_script();
        }
    }
}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_exec_begin(_executor: u32, _task: u32) {
    #[cfg(any(feature = "_profile-cpu", feature = "_profile-executors"))]
    with(|profiler| profiler.task_start(_task));
}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_exec_end(_executor: u32, _task: u32) {
    #[cfg(feature = "_profile-executors")]
    with(|profiler| profiler.task_end());
}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_new(_executor: u32, _task: u32) {}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_end(_executor: u32, _task: u32) {}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_ready_begin(_executor: u32, _task: u32) {
    #[cfg(feature = "_profile-cpu")]
    READY.fetch_add(1, Relaxed);
}
