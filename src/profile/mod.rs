//! Profiling: how long the CPU is active and asleep, and how long each Embassy task runs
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
//! This implements the trace hooks of `embassy-executor`, so nothing else in the program can use them. It works with all
//! the executors of the program together, also if one of them interrupts another one.
//!
//! With [`start_trace`], `tools/live/live.py` can also show in real time what the tasks and the interrupts do, and what keeps the
//! chip in EM1, together with its current consumption.
//!
//! [`Task::id`] is the address of the task, which `nm -C` finds in the program. It's also what `SpawnToken::id()` returns.
//!
//! ## Accuracy
//!
//! The active time is measured with the cycle counter of the core (`DWT`), and the time asleep with the embassy time
//! driver, which rounds each sleep to its ticks. The measurement itself takes about 1000 cycles for each poll of a task, which
//! are 25 µs at 40 MHz, and about 350 cycles for each interrupt. With [`start_trace`], it's about 200 and 70 cycles more.
//!
//! - Interrupt handlers count as part of the task which they interrupt, or only as part of [`Stats::active`] if there is none.
//! - Interrupts are only known if their handlers are bound with [`bind_interrupts!`](crate::bind_interrupts). The others count as
//!   sleep if they wake up the CPU. Define an interrupt with `#[interrupt]` of [`pac`](crate::pac) instead if it has to react
//!   faster than the measurement allows, which takes 5 to 10 µs at 40 MHz.
//! - Code which runs outside of the tasks isn't measured, such as an own `main()` before it starts the executor.
//! - Call [`reset`] after changing the frequency of the core clock, since all the cycles are converted with the current one.
//! - A single poll of a task can't be measured if it takes longer than 2³² cycles, which are 107 s at 40 MHz.
//! - While a debugger is connected, the high frequency clocks keep running in EM2 and EM3 (RM 5.3.2). The times are the
//!   same, but the current consumption isn't.

mod trace;

pub(crate) use trace::set_next_alarm;
pub use trace::{TraceBuffer, start_trace};

use crate::{Registers, cmu::Clocks, pac::EMU, peripherals};
use core::{cell::RefCell, time::Duration};
use cortex_m::peripheral::{DCB, DWT};
use critical_section::Mutex;
use embassy_time_driver::{TICK_HZ, now};
use trace::Kind;

// The feature `trace` of the executor calls the hooks at the end of this file
use embassy_executor as _;

/// Number of tasks which [`tasks`] can tell apart
///
/// The time of further tasks is only part of [`Stats::active`].
pub const MAX_TASKS: usize = 16;

/// How the CPU spent its time since [`init`](crate::init), or since the last [`reset`]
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
pub fn stats() -> Stats {
    // Only the numbers are copied with the interrupts off: converting them takes ten times as long
    let (total, active, deep_sleep, wakeups, deep_sleeps) = with(|profiler| {
        profiler.account();
        (
            now().saturating_sub(profiler.start),
            profiler.active,
            profiler.deep_sleep,
            profiler.wakeups,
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
        wakeups,
        deep_sleeps,
    }
}

/// The tasks which ran so far, up to [`MAX_TASKS`]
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
    let core_clock = core_clock();
    with(|profiler| {
        profiler.account();

        profiler.start = now();
        profiler.active = 0;
        profiler.deep_sleep = 0;
        profiler.wakeups = 0;
        profiler.deep_sleeps = 0;
        for task in &mut profiler.tasks {
            *task = Slot {
                id: task.id,
                ..Slot::FREE
            };
        }
        trace::set_core_clock(core_clock);
        // The polls which aren't done yet start again now
        for task in profiler.executors.iter().take(profiler.running).flatten() {
            profiler.tasks[*task].polls = 1;
        }
    });
}

#[cfg(feature = "defmt")]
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

#[cfg(feature = "defmt")]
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
const MAX_EXECUTORS: usize = 9;

static PROFILER: Mutex<RefCell<Profiler>> = Mutex::new(RefCell::new(Profiler {
    start: 0,
    active: 0,
    deep_sleep: 0,
    wakeups: 0,
    deep_sleeps: 0,
    accounted: 0,
    asleep: 0,
    ran: false,
    running: 0,
    executors: [None; MAX_EXECUTORS],
    interrupts: 0,
    tasks: [Slot::FREE; MAX_TASKS],
    trace: &[],
    state: trace::State::NEW,
}));

fn with<R>(f: impl FnOnce(&mut Profiler) -> R) -> R {
    critical_section::with(|cs| f(&mut PROFILER.borrow_ref_mut(cs)))
}

struct Profiler {
    /// Tick of the last [`reset`]
    start: u64,
    /// Cycles in which the CPU was awake
    active: u64,
    /// Ticks in EM2 or EM3
    deep_sleep: u64,
    wakeups: u32,
    deep_sleeps: u32,
    /// Value of the cycle counter at the last [`Self::account`]
    accounted: u32,
    /// Tick at which the CPU fell asleep
    asleep: u64,
    /// Whether a task ran since the CPU woke up
    ran: bool,
    /// Number of executors which are running: more than one if the executor of an interrupt interrupts another one
    running: usize,
    /// The running executors, with the index of the task which they poll. The last one interrupts the others
    executors: [Option<usize>; MAX_EXECUTORS],
    /// Number of interrupt handlers which are running, and interrupt each other
    interrupts: usize,
    tasks: [Slot; MAX_TASKS],
    /// The buffer of [`start_trace`]
    trace: &'static [core::sync::atomic::AtomicU32],
    state: trace::State,
}

struct Slot {
    /// `0` if the slot is free
    id: u32,
    /// Cycles of the polls which are done
    active: u64,
    /// Cycles of the current poll
    poll: u32,
    /// Cycles of the longest poll
    longest_poll: u32,
    polls: u32,
}

impl Slot {
    const FREE: Self = Self {
        id: 0,
        active: 0,
        poll: 0,
        longest_poll: 0,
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
        let cycles = count.wrapping_sub(self.accounted);
        self.accounted = count;

        if is_counting && self.is_awake() {
            self.active = self.active.wrapping_add(cycles as u64);
            if let Some(task) = self.current_task() {
                task.poll = task.poll.wrapping_add(cycles);
            }
        }
    }

    #[inline]
    fn is_awake(&self) -> bool {
        self.running > 0 || self.interrupts > 0
    }

    /// Has to be called before the first executor or interrupt handler runs
    #[inline]
    fn wake_up(&mut self) {
        self.ran = false;
        let now = now();
        // Without the script, it wouldn't have been awake
        let was_deep = trace::has_waited() | EMU.if_().read().em23wakeup();
        if was_deep {
            EMU.ifc().write(|w| w.set_em23wakeup(true));
            self.deep_sleep += now.saturating_sub(self.asleep.max(self.start));
            self.deep_sleeps = self.deep_sleeps.wrapping_add(1);
        }
        let kind = match was_deep {
            true => Kind::WakeUpDeep,
            false => Kind::WakeUp,
        };
        self.record_sleep(kind, now);
    }

    /// Has to be called after the last executor or interrupt handler
    #[inline]
    fn fall_asleep(&mut self) {
        self.asleep = now();
        self.record_sleep(Kind::Sleep, self.asleep);
    }

    /// The executor which interrupts all the others
    #[inline]
    fn current_executor(&mut self) -> Option<&mut Option<usize>> {
        self.executors.get_mut(self.running.wrapping_sub(1))
    }

    #[inline]
    fn current_task(&mut self) -> Option<&mut Slot> {
        let task = (*self.current_executor()?)?;
        self.tasks.get_mut(task)
    }

    /// The index of the task which runs, for the trace: more than any index if it has no slot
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

    #[inline]
    fn interrupt_start(&mut self, number: u16) {
        self.account();

        if !self.is_awake() {
            self.wake_up();
        }
        self.interrupts += 1;
        self.record(Kind::InterruptStart, number as u32);
    }

    #[inline]
    fn interrupt_end(&mut self, number: u16) {
        self.account();

        self.record(Kind::InterruptEnd, number as u32);
        self.interrupts = self.interrupts.saturating_sub(1);
        if !self.is_awake() {
            self.fall_asleep();
        }
    }

    #[inline]
    fn task_start(&mut self, id: u32) {
        self.account();

        if !self.ran {
            self.ran = true;
            self.wakeups = self.wakeups.wrapping_add(1);
        }
        let task = self.tasks.iter().position(|t| t.id == id || t.id == 0);
        if let Some(executor) = self.current_executor() {
            *executor = task;
        }
        if let (Some(index), Some(task)) = (task, self.current_task()) {
            if task.id == 0 {
                task.id = id;
                trace::set_task(index, id);
            }
            task.polls = task.polls.wrapping_add(1);
        }
        let index = self.current_index();
        self.record(Kind::TaskStart, index);
    }

    #[inline]
    fn task_end(&mut self) {
        self.account();
        let index = self.current_index();
        self.record(Kind::TaskEnd, index);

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
    Clocks::from_registers(peripherals::Cmu::REGS).hf_core_clk() as u64
}

/// Convert a number of clock ticks of the given frequency
fn duration(ticks: u64, frequency: u64) -> Duration {
    let nanos = (ticks % frequency) * 1_000_000_000 / frequency;
    Duration::new(ticks / frequency, nanos as u32)
}

/// Something starts or stops to keep the chip in EM1: a bit of a word of the blockers, see [`crate::emu`]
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
pub(crate) fn interrupt_start(number: u16) {
    with(|profiler| profiler.interrupt_start(number));
}

/// An interrupt handler is done
pub(crate) fn interrupt_end(number: u16) {
    with(|profiler| profiler.interrupt_end(number));
}

// Trace hooks of the executor, see the docs of `embassy_executor::raw::trace`

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_poll_start(_executor: u32) {
    trace::executor_start();
    with(|profiler| profiler.executor_start());
}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_executor_idle(_executor: u32) {
    with(|profiler| profiler.executor_idle());
    trace::wait_for_script();
}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_exec_begin(_executor: u32, task: u32) {
    with(|profiler| profiler.task_start(task));
}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_exec_end(_executor: u32, _task: u32) {
    with(|profiler| profiler.task_end());
}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_new(_executor: u32, _task: u32) {}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_end(_executor: u32, _task: u32) {}

#[unsafe(no_mangle)]
extern "Rust" fn _embassy_trace_task_ready_begin(_executor: u32, _task: u32) {
    trace::task_ready();
}
