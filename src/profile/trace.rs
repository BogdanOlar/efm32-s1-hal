//! Trace of what the CPU does, in a buffer which `tools/live/live.py` reads through the debug probe

use super::Profiler;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering::Relaxed};
use cortex_m::peripheral::{SCB, scb::VectActive};
use embassy_time_driver::{TICK_HZ, now};

/// Buffer for [`start_trace`], with the last `N` events
///
/// An event takes 8 bytes. A wake-up in which one task runs takes up to 8 events.
pub struct TraceBuffer<const N: usize>([Event; N]);

impl<const N: usize> TraceBuffer<N> {
    /// Create an empty buffer
    pub const fn new() -> Self {
        Self([const { Event([const { AtomicU32::new(0) }; 2]) }; N])
    }
}

impl<const N: usize> Default for TraceBuffer<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> core::fmt::Debug for TraceBuffer<N> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.debug_struct("TraceBuffer").field("events", &N).finish()
    }
}

#[cfg(feature = "defmt")]
impl<const N: usize> defmt::Format for TraceBuffer<N> {
    fn format(&self, f: defmt::Formatter) {
        defmt::write!(f, "TraceBuffer {{ events: {} }}", N)
    }
}

/// Record when the CPU sleeps, and when the tasks and interrupts run, for `tools/live/live.py`
///
/// ```rust,ignore
/// static TRACE: profile::TraceBuffer<512> = profile::TraceBuffer::new();
///
/// let p = efm32_s1_hal::init(Default::default());
/// profile::start_trace(&TRACE);
/// ```
///
/// The script reads the buffer at least twice per second, if the CPU wakes up that often. If the buffer is too small for the
/// events in between, the oldest ones are lost, and the script says so.
///
/// The debug probe can only read while the CPU is awake or in EM1. So each time that the script wants to read, the executor of
/// the thread mode waits for it before the CPU enters EM2 or EM3, for up to about 60 ms. It stops waiting when a task is ready.
/// Without the script, it never waits, except for a few more times after the script was stopped.
pub fn start_trace<const N: usize>(buffer: &'static TraceBuffer<N>) {
    super::with(|profiler| {
        profiler.trace = &buffer.0;
        HEADER.events.store(buffer.0.as_ptr().cast_mut(), Relaxed);
        HEADER.capacity.store(N as u32, Relaxed);
        HEADER.written.store(0, Relaxed);
        HEADER.tick_hz.store(TICK_HZ as u32, Relaxed);
        HEADER.core_clock.store(super::core_clock() as u32, Relaxed);
        let (counter, direction) = counter();
        HEADER.counter.store(counter, Relaxed);
        HEADER.direction.store(direction, Relaxed);
        HEADER.read_at.store(0, Relaxed);
        HEADER.is_new.store(1, Relaxed);
        HEADER.magic.store(MAGIC, Relaxed);

        // The trace starts while the CPU is awake
        profiler.record(Kind::WakeUp, now() as u32);
    });
}

/// `time, value | (kind << 29)`
///
/// - The cycle counter
/// - The [`Kind`] in the upper 3 bits, and its value in the others
#[repr(C)]
pub(super) struct Event([AtomicU32; 2]);

/// What happened, and what its value is. `0` isn't used: it's what the EFM32PG1B returns to the debug probe while it sleeps
#[derive(Clone, Copy)]
pub(super) enum Kind {
    /// The CPU woke up from EM1. Embassy tick
    WakeUp = 1,
    /// The CPU woke up from EM2 or EM3. Embassy tick
    WakeUpDeep = 2,
    /// The CPU falls asleep. Embassy tick
    Sleep = 3,
    /// Address of the task, without the upper 3 bits
    TaskStart = 4,
    /// Address of the task, without the upper 3 bits
    TaskEnd = 5,
    /// Number of the interrupt
    InterruptStart = 6,
    /// Number of the interrupt
    InterruptEnd = 7,
}

/// What the script needs to find and to understand the events. It finds this by its name
#[repr(C)]
struct Header {
    /// [`MAGIC`] if the trace was started
    magic: AtomicU32,
    events: AtomicPtr<Event>,
    /// Number of events which the buffer can hold
    capacity: AtomicU32,
    /// Number of events so far. The next one goes to `written % capacity`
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
}

const MAGIC: u32 = 0x7ACE_0001;

#[unsafe(export_name = "EFM32_S1_HAL_TRACE")]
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
};

/// Whether a task became ready since the executor of the thread mode started to poll
static IS_TASK_READY: AtomicBool = AtomicBool::new(false);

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

pub(super) fn task_ready() {
    IS_TASK_READY.store(true, Relaxed);
}

/// An executor starts to poll
pub(super) fn executor_start() {
    if is_thread_mode() {
        IS_TASK_READY.store(false, Relaxed);
    }
}

/// Stay awake for the script if it wants to read the trace, since the probe can't do that in EM2 and EM3
///
/// Not in a critical section: the interrupts have to run meanwhile. The executors of the interrupts don't wait, since the one
/// of the thread mode always runs after them.
pub(super) fn wait_for_script() {
    /// 50 ms
    const TIMEOUT: i32 = (TICK_HZ / 20) as i32;
    /// The script was stopped if it misses this many reads
    const MAX_MISSED: u32 = 5;
    static MISSED: AtomicU32 = AtomicU32::new(0);
    /// Tick at which it started to wait, or `0`. Tasks can run meanwhile, and would keep the CPU awake forever otherwise
    static SINCE: AtomicU32 = AtomicU32::new(0);

    // SAFETY: reading the register has no side effects
    let is_deep_sleep = || unsafe { (*SCB::PTR).scr.read() } & (1 << 2) != 0;
    if !is_thread_mode() || !is_deep_sleep() {
        return;
    }
    if !is_read_due() {
        SINCE.store(0, Relaxed);
        return;
    }
    HAS_WAITED.store(true, Relaxed);
    if SINCE.load(Relaxed) == 0 {
        SINCE.store(now() as u32 | 1, Relaxed);
    }
    let since = SINCE.load(Relaxed);
    while is_read_due() {
        if IS_TASK_READY.load(Relaxed) {
            return;
        }
        if (now() as u32).wrapping_sub(since) as i32 > TIMEOUT {
            SINCE.store(0, Relaxed);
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
    SINCE.store(0, Relaxed);
    MISSED.store(0, Relaxed);
}

/// Whether the CPU waited for the script since the last call
pub(super) fn has_waited() -> bool {
    // This is only called in a critical section, and the Cortex-M3 and M4 have an atomic `swap` anyway
    HAS_WAITED.swap(false, Relaxed)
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

impl Profiler {
    /// Add an event to the trace, at the time of the last [`Self::account`]
    #[inline]
    pub(super) fn record(&mut self, kind: Kind, value: u32) {
        let written = HEADER.written.load(Relaxed);
        let Some(index) = written.checked_rem(self.trace.len() as u32) else {
            return;
        };
        if let Some(Event([time, what])) = self.trace.get(index as usize) {
            time.store(self.accounted, Relaxed);
            what.store((kind as u32) << 29 | value & (u32::MAX >> 3), Relaxed);
        }
        // The probe can read this at any time, so it comes last
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::Release);
        HEADER.written.store(written.wrapping_add(1), Relaxed);
    }

    /// After a change of the frequency
    pub(super) fn update_trace_clock(&self) {
        HEADER.core_clock.store(super::core_clock() as u32, Relaxed);
    }
}
