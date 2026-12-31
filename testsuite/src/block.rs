//! Runs the blocking checks on an async driver

use core::{
    future::Future,
    pin::pin,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
};
use cortex_m::peripheral::DWT;
use defmt::unwrap;
use embedded_hal::i2c::{ErrorType, Operation, SevenBitAddress};

static WOKEN: AtomicBool = AtomicBool::new(false);
static POLLS: AtomicU32 = AtomicU32::new(0);

/// Number of times when a future was polled, since the last call
pub fn polls() -> u32 {
    let polls = POLLS.load(Ordering::Relaxed);
    POLLS.store(0, Ordering::Relaxed);
    polls
}

/// Wake the task of the future which is running, as something else than its driver can at any time: it's polled once more
pub fn wake() {
    WOKEN.store(true, Ordering::Release);
}

/// Run a future, which is only polled again after its task was woken: it hangs if the driver forgets to
///
/// Only one at a time.
pub fn block_on<F: Future>(future: F) -> F::Output {
    unwrap!(run_while(future, || true))
}

/// Same as [`block_on`], but drop the future after some core clock cycles, unless it's done before
pub fn block_on_for<F: Future>(future: F, cycles: u32) -> Option<F::Output> {
    let start = DWT::cycle_count();
    run_while(future, || DWT::cycle_count().wrapping_sub(start) < cycles)
}

/// Same as [`block_on`], and call `idle` again and again while the future waits, for something which has to happen at a
/// chosen moment of a transfer
pub fn block_on_with<F: Future>(future: F, mut idle: impl FnMut()) -> F::Output {
    unwrap!(run_while(future, || {
        idle();
        true
    }))
}

fn run_while<F: Future>(future: F, mut condition: impl FnMut() -> bool) -> Option<F::Output> {
    const VTABLE: RawWakerVTable = RawWakerVTable::new(|_| RAW, wake, wake, |_| {});
    const RAW: RawWaker = RawWaker::new(core::ptr::null(), &VTABLE);
    fn wake(_: *const ()) {
        WOKEN.store(true, Ordering::Release);
    }

    // SAFETY: the functions only use a static variable
    let waker = unsafe { Waker::from_raw(RAW) };
    let mut future = pin!(future);
    loop {
        WOKEN.store(false, Ordering::Release);
        POLLS.fetch_add(1, Ordering::Relaxed);
        if let Poll::Ready(output) = future.as_mut().poll(&mut Context::from_waker(&waker)) {
            return Some(output);
        }
        loop {
            if !condition() {
                return None;
            }
            if WOKEN.load(Ordering::Acquire) {
                break;
            }
        }
    }
}

/// Blocking interface of an async driver, which uses its async functions
pub struct BlockOn<D>(pub D);

impl<D: embedded_hal_async::i2c::I2c> ErrorType for BlockOn<D> {
    type Error = D::Error;
}

impl<D: embedded_hal_async::i2c::I2c> embedded_hal::i2c::I2c for BlockOn<D> {
    fn transaction(
        &mut self,
        address: SevenBitAddress,
        operations: &mut [Operation<'_>],
    ) -> Result<(), Self::Error> {
        block_on(self.0.transaction(address, operations))
    }
}
