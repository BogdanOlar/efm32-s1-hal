//! Trace of what the CPU does, in a buffer which `tools/live/live.py` reads through the debug probe
//!
//! ## Format
//!
//! The script finds [`HEADER`] by its symbol, `EFM32_S1_HAL_TRACE_V<version>`. Count the version up with every change of the
//! header or of the events, here and in `FORMATS` of the script, which then tells a user that the two don't fit. The test
//! `testsuite/tests/profile.rs` reads the trace too.
//!
//! The buffer holds words of 32 bits, with the [`Kind`] in the upper 4 bits. The probe needs about 60 µs for each word,
//! whatever the speed of the debug port is, so there is one word for each event if possible:
//!
//! | Kind                                         | Bits 20 to 27                                        | Bits 0 to 19              |
//! |----------------------------------------------|------------------------------------------------------|---------------------------|
//! | `WakeUp`, `WakeUpDeep`, `Sleep`, `SleepDeep` | embassy ticks since the last of these, or the `Tick` | time since the last event |
//! | `TaskStart`, `TaskEnd`                       | index of the task in [`Header::tasks`], or `255`     | the same                  |
//! | `InterruptStart`, `InterruptEnd`             | number of the interrupt, or `255`                    | the same                  |
//! | `Task`, `Interrupt`                          | the same as for their start                          | see below                 |
//! | `Blocker`                                    | whether it starts, its word, and its bit there       | the same                  |
//! | `Stamp`, `Tick`, `Blockers`                  | 28 bits: see [`Kind`]                                |                           |
//!
//! The time is the cycle counter of the core, divided by 16. A `Stamp` has all of it, and the events after it the difference to
//! the event before. There is a new `Stamp` if this difference is too large, and when the script asks for one: it does when it
//! starts to read, and after it has missed words. A `Stamp` also starts the other values again which the script has to know from
//! earlier words: the `Blockers` which aren't `0` follow it, and a `Tick` comes before the next event which has one.
//!
//! The trace has to lead to an action when something goes wrong, so it has to point at the cause then. Hence whatever starts
//! has its word from that moment on, and no word tells of a start afterwards: a task or an interrupt handler which never ends
//! would be missing otherwise. Format 4 had one word for an interrupt handler, which its end wrote: a handler which hung
//! looked like the task which it had interrupted.
//!
//! Most handlers and many polls are short, and write nothing else. So their end changes the word of their start, if that's
//! still the newest one, into a `Task` or an `Interrupt`, which stands for both: the time from the event before to the
//! start in the bits 0 to 12, and how long it took in the bits 13 to 19. If one of the two doesn't fit, or if there was
//! another word since, the end has its own word. The script reads a start which is the newest word again the next time.
//!
//! ## The script and the program
//!
//! The script never stops the CPU, and the probe can't read the memory of every chip while it sleeps in EM2 or EM3. So the
//! program waits for the script before such a sleep, if the script has asked for it in [`Header::read_at`]. Before the
//! script has found the header, it asks with [`MAGIC`] in a register of the debug hardware instead, see [`is_called`].
//! Since format 7 the script relies on that.

use super::{MAX_TASKS, Profiler};
use crate::emu;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering::Relaxed};
use cortex_m::peripheral::{DCB, DWT, SCB, scb::VectActive};
use embassy_time_driver::{TICK_HZ, now};

/// Buffer for [`start_trace`], with the last `N` words
///
/// An event takes one word, which are 4 bytes, and some take a second one. A wake-up in which one task runs takes 3 or 4
/// words, and each interrupt one or two more.
/// `N` has to be a power of two. Of any other number, only the largest power of two in it is used. A buffer without a word
/// doesn't build.
pub struct TraceBuffer<const N: usize>([AtomicU32; N]);

impl<const N: usize> TraceBuffer<N> {
    /// Create an empty buffer
    pub const fn new() -> Self {
        // The one of `core`: with the `defmt` feature, `assert!` isn't `const`
        const { core::assert!(N > 0, "a `TraceBuffer` needs room for at least one word") };
        Self([const { AtomicU32::new(0) }; N])
    }
}

impl<const N: usize> Default for TraceBuffer<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> core::fmt::Debug for TraceBuffer<N> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.debug_struct("TraceBuffer").field("words", &N).finish()
    }
}

#[cfg(feature = "defmt")]
impl<const N: usize> defmt::Format for TraceBuffer<N> {
    fn format(&self, f: defmt::Formatter) {
        defmt::write!(f, "TraceBuffer {{ words: {} }}", N)
    }
}

/// Record when the CPU sleeps, and when the tasks and interrupts run, for `tools/live/live.py`
///
/// ```rust,ignore
/// static TRACE: profile::TraceBuffer<1024> = profile::TraceBuffer::new();
///
/// let p = efm32_s1_hal::init(Default::default());
/// profile::start_trace(&TRACE);
/// ```
///
/// The script reads the buffer at least twice per second, if the CPU wakes up that often, and more often if it fills up faster.
/// If the buffer is too small for the events in between, the oldest ones are lost, and the script says so. The debug probe reads
/// up to about 15 000 events per second.
///
/// The debug probe can only read while the CPU is awake or in EM1. So each time that the script wants to read, the executor of
/// the thread mode waits for it before the CPU enters EM2 or EM3: for up to about 50 ms until the script comes, then for as
/// long as it reads, and 2 ms more, until the probe is off. It stops waiting when a task is ready.
/// Without the script, it never waits, except for a few more times after the script was stopped.
pub fn start_trace<const N: usize>(buffer: &'static TraceBuffer<N>) {
    let core_clock = super::core_clock();
    super::with(|profiler| {
        let capacity = profiler.restart_trace(&buffer.0);
        HEADER.events.store(buffer.0.as_ptr().cast_mut(), Relaxed);
        HEADER.capacity.store(capacity as u32, Relaxed);
        HEADER.written.store(0, Relaxed);
        HEADER.tick_hz.store(TICK_HZ as u32, Relaxed);
        set_core_clock(core_clock);
        let (counter, direction) = counter();
        HEADER.counter.store(counter, Relaxed);
        HEADER.direction.store(direction, Relaxed);
        HEADER.read_at.store(0, Relaxed);
        HEADER.is_new.store(1, Relaxed);
        HEADER.sync.store(1, Relaxed);
        HEADER
            .usarts
            .store(crate::chip::USART_COUNT as u32, Relaxed);
        HEADER.magic.store(MAGIC, Relaxed);

        // The trace starts while the CPU is awake
        profiler.record_sleep(DWT::cycle_count(), Kind::WakeUp, now());
    });
}

/// What a word of the buffer is, in its upper 4 bits. `0` isn't used: it's what the EFM32PG1B returns to the debug probe
/// while it sleeps
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// The CPU woke up from EM1
    WakeUp = 1,
    /// The CPU woke up from EM2 or EM3
    WakeUpDeep = 2,
    /// The CPU falls asleep, in EM1
    Sleep = 3,
    TaskStart = 4,
    TaskEnd = 5,
    #[cfg_attr(not(feature = "profile-interrupts"), allow(dead_code))]
    InterruptStart = 6,
    #[cfg_attr(not(feature = "profile-interrupts"), allow(dead_code))]
    InterruptEnd = 7,
    /// The time of the next event: the cycle counter, divided by [`CYCLES`]
    Stamp = 8,
    /// The lowest 28 bits of an embassy tick. The next event which has one counts from it
    Tick = 9,
    /// What keeps the chip in EM1 at the time of the `Stamp` before: the number of a word of [`emu::blockers`] in the upper 2
    /// bits, and its lowest 26 bits. Only the words which aren't `0`
    Blockers = 10,
    /// Something starts or stops to keep the chip in EM1, at this time: whether it starts in bit 27, the number of the word of
    /// [`emu::blockers`] in the bits 25 and 26, and the number of its bit there in the bits 20 to 24. For the number of
    /// guards, that's the bit 0
    Blocker = 11,
    /// The CPU falls asleep, in EM2 or EM3: it waits for the script first, if that wants to read
    SleepDeep = 12,
    /// A whole interrupt handler. It was an `InterruptStart` until the handler ended
    #[cfg_attr(not(feature = "profile-interrupts"), allow(dead_code))]
    Interrupt = 13,
    /// A whole poll of a task. It was a `TaskStart` until the poll ended
    Task = 14,
}

/// What the script needs to find and to understand the events
#[repr(C)]
struct Header {
    /// [`MAGIC`] if the trace was started
    magic: AtomicU32,
    events: AtomicPtr<AtomicU32>,
    /// Number of words which the buffer can hold, a power of two
    capacity: AtomicU32,
    /// Number of words so far. The next one goes to `written % capacity`
    written: AtomicU32,
    tick_hz: AtomicU32,
    core_clock: AtomicU32,
    /// Register whose lowest 16 bits are the ones of the embassy tick, after a multiplication with `direction`
    counter: AtomicPtr<u32>,
    direction: AtomicU32,
    /// Next tick at which the time driver wakes up the CPU
    next_alarm: AtomicU32,
    /// Tick from which on the CPU has to stay awake for the script, which writes this. See [`is_read_due`]
    read_at: AtomicU32,
    /// The script writes something else here, to notice when the program starts again
    is_new: AtomicU32,
    /// The script writes `1` here to get a [`Kind::Stamp`] before the next event
    sync: AtomicU32,
    /// Number of USARTs. The ones after them in [`emu::blockers`] are the UARTs
    usarts: AtomicU32,
    /// The script changes this every few milliseconds while it reads, so that the program goes on waiting for it
    reading: AtomicU32,
    /// Address of each task which ran so far, or `0`
    tasks: [AtomicU32; MAX_TASKS],
}

const MAGIC: u32 = 0x7ACE_0007;

#[unsafe(export_name = "EFM32_S1_HAL_TRACE_V7")]
static HEADER: Header = Header {
    magic: AtomicU32::new(0),
    events: AtomicPtr::new(core::ptr::null_mut()),
    capacity: AtomicU32::new(0),
    written: AtomicU32::new(0),
    tick_hz: AtomicU32::new(0),
    core_clock: AtomicU32::new(0),
    counter: AtomicPtr::new(core::ptr::null_mut()),
    direction: AtomicU32::new(0),
    next_alarm: AtomicU32::new(u32::MAX),
    read_at: AtomicU32::new(0),
    is_new: AtomicU32::new(1),
    sync: AtomicU32::new(0),
    usarts: AtomicU32::new(0),
    reading: AtomicU32::new(0),
    tasks: [const { AtomicU32::new(0) }; MAX_TASKS],
};

/// Whether the CPU waited for the script instead of entering EM2 or EM3
static HAS_WAITED: AtomicBool = AtomicBool::new(false);

/// The register of the time driver, see [`Header::counter`]
fn counter() -> (*mut u32, u32) {
    use crate::{Registers, peripherals};

    #[cfg(feature = "_timdrv-letim0")]
    return (peripherals::LeTimer0::REGS.cnt().as_ptr().cast(), u32::MAX);
    #[cfg(feature = "_timdrv-rtcc")]
    return (peripherals::Rtcc::REGS.cnt().as_ptr().cast(), 1);
}

/// The time driver has a new alarm
pub(crate) fn set_next_alarm(tick: u64) {
    HEADER.next_alarm.store(tick as u32, Relaxed);
}

/// The frequency of the core clock, with which the script converts the cycles
pub(super) fn set_core_clock(frequency: u64) {
    HEADER.core_clock.store(frequency as u32, Relaxed);
}

/// A task has the index of its time in the profiler from now on
pub(super) fn set_task(index: usize, id: u32) {
    if let Some(task) = HEADER.tasks.get(index) {
        task.store(id, Relaxed);
    }
}

/// Whether [`start_trace`] was called
#[inline]
pub(super) fn is_started() -> bool {
    HEADER.magic.load(Relaxed) != 0
}

/// Whether a task is ready, which ends a wait for the script
#[inline]
fn is_task_ready() -> bool {
    super::READY.load(Relaxed) > 0
}

/// Stay awake for the script if it wants to read the trace, since the probe can't do that in EM2 and EM3
///
/// Not in a critical section: the interrupts have to run meanwhile. The executors of the interrupts don't wait, since the one
/// of the thread mode always runs after them.
#[inline]
pub(super) fn wait_for_script() {
    // Most programs run without the script, and then this is all
    if HEADER.read_at.load(Relaxed) != 0 || WAITING_SINCE.load(Relaxed) != 0 {
        wait();
    } else if is_called() {
        answer();
    }
}

/// Whether the script looks for the program
///
/// The memory of an EFM32PG1B can't be reached while it sleeps in EM2 or EM3, and the script doesn't stop the CPU. So it
/// leaves [`MAGIC`] in a register of the debug hardware which it can write at any time, and which the program can read:
/// the Debug Core Register Data Register (`DCRDR`). A debugger only uses it otherwise while it has stopped the CPU.
#[inline]
fn is_called() -> bool {
    // SAFETY: reading this register changes nothing
    unsafe { (*DCB::PTR).dcrdr.read() == MAGIC }
}

/// Wait for the script as if it had asked for a read in [`Header::read_at`], which it does as soon as it has found the
/// header. If it doesn't, the program stops to wait as for every other read
#[cold]
fn answer() {
    if is_started() {
        // SAFETY: nothing else uses this register while the CPU runs. Cleared, so that the call is only answered once
        unsafe { (*DCB::PTR).dcrdr.write(0) };
        HEADER.read_at.store(1, Relaxed);
        wait();
    }
}

/// Tick at which the program started to wait for the script, or at which the script was last seen, or `0`. Tasks can run
/// meanwhile, and would keep the CPU awake forever otherwise
static WAITING_SINCE: AtomicU32 = AtomicU32::new(0);

fn wait() {
    /// 50 ms without a sign of the script
    const TIMEOUT: i32 = (TICK_HZ / 20) as i32;
    /// 2 ms, in which the script turns the debug probe off after a read
    const PROBE_OFF: u32 = (TICK_HZ / 500) as u32;
    /// The script was stopped if it misses this many reads
    const MAX_MISSED: u32 = 5;
    static MISSED: AtomicU32 = AtomicU32::new(0);
    /// The last value of [`Header::reading`]
    static READING: AtomicU32 = AtomicU32::new(0);

    if !is_thread_mode() || !super::is_deep_sleep_next() {
        return;
    }
    if !is_read_due() {
        WAITING_SINCE.store(0, Relaxed);
        return;
    }
    HAS_WAITED.store(true, Relaxed);
    if WAITING_SINCE.load(Relaxed) == 0 {
        WAITING_SINCE.store(now() as u32 | 1, Relaxed);
    }
    let mut since = WAITING_SINCE.load(Relaxed);
    while is_read_due() {
        if is_task_ready() {
            return;
        }
        let reading = HEADER.reading.load(Relaxed);
        if reading != READING.load(Relaxed) {
            // A long read, or one in which tasks run again and again, takes more time than the timeout
            READING.store(reading, Relaxed);
            since = now() as u32 | 1;
            WAITING_SINCE.store(since, Relaxed);
        }
        if (now() as u32).wrapping_sub(since) as i32 > TIMEOUT {
            WAITING_SINCE.store(0, Relaxed);
            let missed = MISSED.load(Relaxed) + 1;
            MISSED.store(missed, Relaxed);
            // Try it again after 1 s. `2`, since `0` and `1` mean something else
            let retry_at = since.wrapping_add(TICK_HZ as u32) | 2;
            HEADER
                .read_at
                .store(if missed < MAX_MISSED { retry_at } else { 0 }, Relaxed);
            return;
        }
    }
    WAITING_SINCE.store(0, Relaxed);
    MISSED.store(0, Relaxed);

    // The script turns the debug probe off now. If it's still on when the CPU falls asleep, a chip with a crystal keeps that
    // running for the whole sleep: 2.6 instead of 0.02 mA on the EFM32PG1B
    let done = now() as u32;
    while (now() as u32).wrapping_sub(done) < PROBE_OFF {
        if is_task_ready() {
            return;
        }
    }
}

/// Whether the CPU waited for the script instead of entering EM2 or EM3, since the last [`end_wait`]
#[inline]
pub(super) fn has_waited() -> bool {
    HAS_WAITED.load(Relaxed)
}

/// The profiler has counted the wait as a sleep
pub(super) fn end_wait() {
    HAS_WAITED.store(false, Relaxed);
}

/// `0`: never, `1`: as soon as possible, otherwise from this tick on
fn is_read_due() -> bool {
    match HEADER.read_at.load(Relaxed) {
        0 => false,
        1 => true,
        tick => (now() as u32).wrapping_sub(tick) as i32 >= 0,
    }
}

fn is_thread_mode() -> bool {
    SCB::vect_active() == VectActive::ThreadMode
}

/// The time of the events counts this many cycles of the core clock at once
const CYCLES: u32 = 16;
/// Bits of a word without its [`Kind`]
const VALUE: u32 = u32::MAX >> 4;
/// Bits of the time of an event, and position of what comes above them
const TIME: u32 = (1 << TIME_BITS) - 1;
const TIME_BITS: u32 = 20;
/// Largest number of ticks, and of a task or an interrupt, which fits next to the time
const MAX_ID: u32 = VALUE >> TIME_BITS;
/// Bits of a word of the blockers, and position of its number
const BLOCKER_BITS: u32 = 26;
/// Bits of the time of a start in a word which also has how long it took, above them
const START: u32 = (1 << START_BITS) - 1;
const START_BITS: u32 = 13;
/// Longest time which fits there, and its bits
const MAX_TOOK: u32 = TIME >> START_BITS;
const TOOK: u32 = MAX_TOOK << START_BITS;

/// What the trace needs to know from its earlier words
pub(super) struct State {
    /// Time of the last event
    stamp: u32,
    /// Tick of the last event which has one, if there was one since the last [`Kind::Stamp`]
    tick: u32,
    has_tick: bool,
}

impl State {
    pub(super) const NEW: Self = Self {
        stamp: 0,
        tick: 0,
        has_tick: false,
    };
}

impl Profiler {
    /// Whether [`start_trace`] was called
    #[inline]
    pub(super) fn is_tracing(&self) -> bool {
        !self.trace.is_empty()
    }

    /// Add an event to the trace, at this value of the cycle counter. The `id` is a task, or what the [`Kind`] says
    #[inline]
    pub(super) fn record(&mut self, count: u32, kind: Kind, id: u32) {
        if !self.is_tracing() {
            return;
        }
        let stamp = count / CYCLES;
        let time = stamp.wrapping_sub(self.state.stamp) & VALUE;
        if time > TIME || HEADER.sync.load(Relaxed) != 0 {
            // Not `Self::time`: as the last call of a function, this one costs the usual path nothing
            return self.record_with_stamp(stamp, kind, id);
        }
        self.state.stamp = stamp;
        self.push(kind, id.min(MAX_ID) << TIME_BITS | time);
    }

    /// An event which needs a [`Kind::Stamp`] before it
    #[cold]
    #[inline(never)]
    fn record_with_stamp(&mut self, stamp: u32, kind: Kind, id: u32) {
        self.state.stamp = stamp;
        self.push_stamp(stamp);
        self.push(kind, id.min(MAX_ID) << TIME_BITS);
    }

    /// Add the end of a poll or of an interrupt handler to the trace, at this value of the cycle counter: [`Kind::TaskEnd`]
    /// or [`Kind::InterruptEnd`]
    ///
    /// If the word of its start is still the newest one, that becomes the word for the whole of it instead: the probe reads
    /// one word less. Only the end does that, so whatever never ends still has its start in the trace.
    #[inline]
    pub(super) fn record_end(&mut self, count: u32, kind: Kind, id: u32) {
        if !self.is_tracing() {
            return;
        }
        let (start, whole) = match kind {
            Kind::TaskEnd => (Kind::TaskStart, Kind::Task),
            _ => (Kind::InterruptStart, Kind::Interrupt),
        };
        let stamp = count / CYCLES;
        // Since the start, if that's the newest word
        let took = stamp.wrapping_sub(self.state.stamp) & VALUE;
        // The length is a power of two
        let newest = HEADER.written.load(Relaxed).wrapping_sub(1) as usize;
        if let Some(word) = self.trace.get(newest & self.trace.len().wrapping_sub(1)) {
            let value = word.load(Relaxed);
            let open = (start as u32) << 28 | id.min(MAX_ID) << TIME_BITS;
            // Its kind, what it's about, and a time which leaves room: all at once
            if value & !START == open && took <= MAX_TOOK {
                let whole = (whole as u32) << 28 | value & (VALUE & !TOOK) | took << START_BITS;
                // The probe reads either the start or this
                word.store(whole, Relaxed);
                self.state.stamp = stamp;
                return;
            }
        }
        self.record_own_end(count, kind, id)
    }

    /// The end of what wrote something else since its start, or took long. Not a part of each hook, which has enough
    /// to keep in its registers
    #[inline(never)]
    fn record_own_end(&mut self, count: u32, kind: Kind, id: u32) {
        self.record(count, kind, id)
    }

    /// Add [`Kind::WakeUp`], [`Kind::WakeUpDeep`], [`Kind::Sleep`] or [`Kind::SleepDeep`] to the trace, with the tick. Has
    /// to be called while [`Self::is_tracing`]
    #[inline]
    pub(super) fn record_sleep(&mut self, count: u32, kind: Kind, tick: u64) {
        let time = self.time(count);
        let tick = tick as u32 & VALUE;
        let mut since = tick.wrapping_sub(self.state.tick) & VALUE;
        if since > MAX_ID || !self.state.has_tick {
            self.push_tick(tick);
            since = 0;
        }
        self.state.tick = tick;
        self.push(kind, since << TIME_BITS | time);
    }

    /// Add a [`Kind::Blocker`] to the trace for each bit of a word of [`emu::blockers`] which has `changed`, at this value
    /// of the cycle counter. `after` is the word as it is now
    #[inline]
    pub(super) fn record_blockers(&mut self, count: u32, word: usize, changed: u32, after: u32) {
        let id = |bit: u32| (after.wrapping_shr(bit) & 1) << 7 | (word as u32 & 3) << 5 | bit & 31;
        if changed & changed.wrapping_sub(1) != 0 {
            return self.record_many_blockers(count, word, changed, after);
        }
        // Nearly always: one thing starts or stops
        self.record(count, Kind::Blocker, id(changed.trailing_zeros()));
    }

    #[cold]
    #[inline(never)]
    fn record_many_blockers(&mut self, count: u32, word: usize, mut changed: u32, after: u32) {
        while changed != 0 {
            let bit = changed & changed.wrapping_neg();
            changed ^= bit;
            self.record_blockers(count, word, bit, after);
        }
    }

    /// The time since the last event for the next one, after a [`Kind::Stamp`] if it's needed
    #[inline]
    fn time(&mut self, count: u32) -> u32 {
        let stamp = count / CYCLES;
        let time = stamp.wrapping_sub(self.state.stamp) & VALUE;
        self.state.stamp = stamp;
        if time > TIME || HEADER.sync.load(Relaxed) != 0 {
            self.push_stamp(stamp);
            return 0;
        }
        time
    }

    /// The script knows nothing from the words before this one
    #[cold]
    fn push_stamp(&mut self, stamp: u32) {
        HEADER.sync.store(0, Relaxed);
        self.push(Kind::Stamp, stamp);
        self.state.has_tick = false;
        // What keeps the chip in EM1 at the moment. From here on, the script follows it with each `Kind::Blocker`
        for (number, word) in emu::blockers().words().into_iter().enumerate() {
            // The number of guards could be higher
            let word = word.min((1 << BLOCKER_BITS) - 1);
            if word != 0 {
                self.push(Kind::Blockers, (number as u32) << BLOCKER_BITS | word);
            }
        }
    }

    /// The next event which has a tick counts its ticks from this one
    #[cold]
    fn push_tick(&mut self, tick: u32) {
        self.push(Kind::Tick, tick);
        self.state.has_tick = true;
    }

    #[inline]
    fn push(&mut self, kind: Kind, value: u32) {
        let written = HEADER.written.load(Relaxed);
        // The length is a power of two
        let index = written as usize & self.trace.len().wrapping_sub(1);
        if let Some(word) = self.trace.get(index) {
            word.store((kind as u32) << 28 | value & VALUE, Relaxed);
        }
        // The probe can read this at any time, so it comes last
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::Release);
        HEADER.written.store(written.wrapping_add(1), Relaxed);
    }

    /// Start with an empty buffer. Returns how many of its words are used: the largest power of two
    fn restart_trace(&mut self, buffer: &'static [AtomicU32]) -> usize {
        let length = match buffer.len() {
            0 => 0,
            length => 1 << length.ilog2(),
        };
        self.trace = buffer.get(..length).unwrap_or(&[]);
        self.state = State::NEW;
        length
    }
}
