//! Check for registers which several drivers share

use core::{
    cell::RefCell,
    mem::transmute,
    sync::atomic::{AtomicU32, Ordering},
};
use cortex_m::peripheral::syst::SystClkSource;
use critical_section::Mutex;
use defmt::assert_eq;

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
    let handler: &mut (dyn FnMut() + Send) = &mut handler;
    // SAFETY: the handler is removed before the end of this function
    let handler = unsafe { transmute::<&mut (dyn FnMut() + Send), Handler>(handler) };
    critical_section::with(|cs| HANDLER.replace(cs, Some(handler)));

    // SAFETY: nothing else uses this timer
    let mut syst = unsafe { cortex_m::Peripherals::steal() }.SYST;
    syst.set_clock_source(SystClkSource::Core);
    // A prime number of cycles, so that the interrupt comes at all the moments of `other`
    syst.set_reload(997 - 1);
    syst.clear_current();
    syst.enable_interrupt();
    syst.enable_counter();
    while count.load(Ordering::Relaxed) < COUNT {
        other();
    }
    syst.disable_interrupt();
    critical_section::with(|cs| HANDLER.take(cs));

    assert_eq!(lost.into_inner(), 0, "lost changes, of {}", COUNT);
}
