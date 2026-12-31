//! Checks which need an interrupt at any moment

use crate::pin::PinId;
use core::{
    cell::RefCell,
    future::Future,
    marker::PhantomData,
    mem::transmute,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};
use cortex_m::{
    asm,
    peripheral::{syst::SystClkSource, DWT},
};
use critical_section::Mutex;
use defmt::assert_eq;
use efm32_s1_hal::gpio::Level;

type Handler = &'static mut (dyn FnMut() + Send);

static HANDLER: Mutex<RefCell<Option<Handler>>> = Mutex::new(RefCell::new(None));

#[cortex_m_rt::exception]
fn SysTick() {
    critical_section::with(|cs| {
        if let Some(handler) = HANDLER.borrow_ref_mut(cs).as_mut() {
            handler();
        }
    });
}

/// Run `f`, while an interrupt calls `handler` again and again
fn interrupted(handler: &mut (dyn FnMut() + Send), f: impl FnOnce()) {
    // A prime number of cycles, so that the interrupt comes at all the moments of `f`
    let _stop = Interrupting::start(997, handler);
    f();
}

/// Wait a little longer each time, between two rounds of what's checked. A round and the interrupt both take a fixed number
/// of cycles: without this they can stay in step, and the interrupt then only comes at a few moments of a round
fn shift(step: &mut u32) {
    *step = (*step + 1) % 101;
    asm::delay(*step);
}

/// Wait for `f`, while an interrupt calls `handler` every `cycles` of the core clock, which are up to 2^24
pub async fn interrupted_every(
    cycles: u32,
    handler: &mut (dyn FnMut() + Send),
    f: impl Future<Output = ()>,
) {
    let _stop = Interrupting::start(cycles, handler);
    f.await;
}

/// The SysTick exception calls the handler until this is dropped
struct Interrupting<'a>(PhantomData<&'a mut ()>);

impl<'a> Interrupting<'a> {
    fn start(cycles: u32, handler: &'a mut (dyn FnMut() + Send)) -> Self {
        // SAFETY: the handler is removed when this is dropped, which is before the end of its lifetime
        let handler = unsafe { transmute::<&mut (dyn FnMut() + Send), Handler>(handler) };
        critical_section::with(|cs| HANDLER.replace(cs, Some(handler)));

        // SAFETY: nothing else uses this timer
        let mut syst = unsafe { cortex_m::Peripherals::steal() }.SYST;
        syst.set_clock_source(SystClkSource::Core);
        syst.set_reload(cycles - 1);
        syst.clear_current();
        syst.enable_interrupt();
        syst.enable_counter();
        Self(PhantomData)
    }
}

impl Drop for Interrupting<'_> {
    fn drop(&mut self) {
        // SAFETY: nothing else uses this timer
        let mut syst = unsafe { cortex_m::Peripherals::steal() }.SYST;
        syst.disable_interrupt();
        critical_section::with(|cs| HANDLER.take(cs));
    }
}

/// The longest time for which `f` keeps an interrupt from running, in cycles of the core clock
///
/// The interrupt comes at every moment of `f`, in steps of a few cycles. No other interrupt handler of the test may take
/// longer than `f` is allowed to.
pub fn longest_delay(mut f: impl FnMut()) -> u32 {
    /// Fewer cycles than the shortest critical section which matters
    const STEP: usize = 13;
    /// The interrupt needs a few cycles before the first instruction of `f`, and may come after its last one
    const MARGIN: u32 = 64;

    crate::enable_cycle_counter();
    let entered = AtomicU32::new(0);
    let is_done = AtomicBool::new(false);
    let mut handler = || {
        if !is_done.swap(true, Ordering::Relaxed) {
            entered.store(DWT::cycle_count(), Ordering::Relaxed);
        }
        // Only once
        // SAFETY: nothing else uses this timer
        unsafe { cortex_m::Peripherals::steal() }
            .SYST
            .disable_interrupt();
    };
    // How much later than `after` cycles the handler runs
    let mut delay_at = |after: u32, f: &mut dyn FnMut()| {
        is_done.store(false, Ordering::Relaxed);
        let stop = Interrupting::start(after, &mut handler);
        let start = DWT::cycle_count();
        f();
        while !is_done.load(Ordering::Relaxed) {
            core::hint::spin_loop();
        }
        drop(stop);
        // The first ones come before `f` starts
        let cycles = entered.load(Ordering::Relaxed).wrapping_sub(start) as i32;
        (cycles.max(0) as u32).saturating_sub(after)
    };
    // The lowest of a few tries: another interrupt handler of the test can run at the same moment
    let mut lowest_at = |after: u32, f: &mut dyn FnMut()| {
        let tries = (0..3).map(|_| delay_at(after, f));
        tries.min().unwrap_or(0)
    };

    // What an interrupt takes by itself
    let own = lowest_at(MARGIN, &mut || ());

    let start = DWT::cycle_count();
    f();
    let length = DWT::cycle_count().wrapping_sub(start);
    let moments = (MARGIN / 4..length + MARGIN).step_by(STEP);
    let longest = moments.map(|after| lowest_at(after, &mut f)).max();
    longest.unwrap_or(0).saturating_sub(own)
}

/// Check that the pin is never low while it's an output, no matter how it was used before. `f` creates a driver, and drops it
pub fn check_no_glitches(pin: PinId, mut f: impl FnMut()) {
    const COUNT: u32 = 1_000;

    let count = AtomicU32::new(0);
    let low = AtomicU32::new(0);
    let mut handler = || {
        if pin.is_output() {
            count.fetch_add(1, Ordering::Relaxed);
            // The input is a few cycles late
            asm::delay(4);
            if pin.is_output() && !pin.is_high() {
                low.fetch_add(1, Ordering::Relaxed);
            }
        }
    };
    interrupted(&mut handler, || {
        let mut step = 0;
        while count.load(Ordering::Relaxed) < COUNT {
            pin.pull(Level::Low);
            f();
            shift(&mut step);
        }
    });
    assert_eq!(low.into_inner(), 0, "low, of {}", COUNT);
}

/// Check that `other` never undoes what an interrupt handler does at the same time: it keeps calling `switch` with `true`
/// and `false`, and `is_on` tells the current state
pub fn check_no_lost_change(
    mut switch: impl FnMut(bool) + Send,
    is_on: impl Fn() -> bool + Sync,
    mut other: impl FnMut(),
) {
    const COUNT: u32 = 2_000;

    let count = AtomicU32::new(0);
    let lost = AtomicU32::new(0);
    let mut expected = is_on();
    let mut handler = || {
        if is_on() != expected {
            lost.fetch_add(1, Ordering::Relaxed);
        }
        expected = !expected;
        switch(expected);
        count.fetch_add(1, Ordering::Relaxed);
    };
    interrupted(&mut handler, || {
        let mut step = 0;
        while count.load(Ordering::Relaxed) < COUNT {
            other();
            shift(&mut step);
        }
    });

    assert_eq!(lost.into_inner(), 0, "lost changes, of {}", COUNT);
}
