//! Async parts of the analog comparator

use crate::{
    acmp::{Instance, Interrupts},
    chip::ACMP_COUNT,
};
use core::{marker::PhantomData, sync::atomic::AtomicU32};

static ACMP_WAKERS: [embassy_sync::waitqueue::AtomicWaker; ACMP_COUNT] =
    [const { embassy_sync::waitqueue::AtomicWaker::new() }; _];
static ACMP_RAW_FLAGS: [AtomicU32; ACMP_COUNT] = [const { AtomicU32::new(0) }; _];

/// Called by the Acmp interrupt handler with the (cleared) flags of the enabled interrupts
pub(super) fn on_interrupt(index: usize, flags: Interrupts) {
    // Accumulate flags until the future consumes them, so none are lost if several IRQs fire before it is polled
    ACMP_RAW_FLAGS[index].fetch_or(flags.into(), core::sync::atomic::Ordering::SeqCst);

    ACMP_WAKERS[index].wake();
}

/// Forget the given flags, which the interrupt handler has stored for the future: the driver has cleared them
pub(super) fn clear(index: usize, flags: Interrupts) {
    ACMP_RAW_FLAGS[index].fetch_and(!u32::from(flags), core::sync::atomic::Ordering::SeqCst);
}

/// Resolves to the flags of the interrupts which were raised since the last time. The driver of `T` must be borrowed.
pub(super) struct InterruptsFuture<T: Instance> {
    _phantom: PhantomData<T>,
}

impl<T: Instance> InterruptsFuture<T> {
    pub(super) fn new() -> Self {
        Self {
            _phantom: PhantomData,
        }
    }
}

impl<T: Instance> core::future::Future for InterruptsFuture<T> {
    type Output = Interrupts;

    fn poll(
        self: core::pin::Pin<&mut Self>,
        cx: &mut core::task::Context<'_>,
    ) -> core::task::Poll<Self::Output> {
        ACMP_WAKERS[T::INDEX].register(cx.waker());

        let raw_flags = ACMP_RAW_FLAGS[T::INDEX].swap(0, core::sync::atomic::Ordering::SeqCst);

        if raw_flags != 0 {
            core::task::Poll::Ready(Interrupts::new_unchecked(raw_flags))
        } else {
            core::task::Poll::Pending
        }
    }
}
