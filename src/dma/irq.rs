//! DMA interrupt handling

use crate::{
    dma::{CHANNEL_COUNT, ChannelId, Error, mmio},
    interrupt,
};
use core::{
    cell::RefCell,
    sync::atomic::{AtomicU32, Ordering},
};
use critical_section::{CriticalSection, Mutex};

type TransferResult = Result<(), Error>;

/// Communication channels between DMA IRQ and the main thread. One for each `Channel`
static IRQ_CHANNELS: Mutex<RefCell<[Option<TransferResult>; CHANNEL_COUNT]>> =
    Mutex::new(RefCell::new([None; _]));

/// Channels with an ongoing transfer, one bit each. The interrupt handler only reports the results of these channels
static ARMED: AtomicU32 = AtomicU32::new(0);

pub(crate) fn irq_ch_take(cs: CriticalSection, id: ChannelId) -> Option<TransferResult> {
    IRQ_CHANNELS.borrow(cs).borrow_mut()[id as usize].take()
}

pub(crate) fn irq_ch_set(cs: CriticalSection, id: ChannelId, new: Option<TransferResult>) {
    IRQ_CHANNELS.borrow(cs).borrow_mut()[id as usize] = new;
}

/// Report the results of the given channel's transfer (from the interrupt handler)
pub(crate) fn arm(id: ChannelId) {
    ARMED.fetch_or(1 << id as u8, Ordering::AcqRel);
}

/// Stop reporting the results of the given channel's transfer
pub(crate) fn disarm(id: ChannelId) {
    ARMED.fetch_and(!(1 << id as u8), Ordering::AcqRel);
}

/// Report the result of a channel's transfer, if it's armed
fn complete(id: ChannelId, result: TransferResult) {
    if ARMED.load(Ordering::Acquire) & (1 << id as u8) == 0 {
        return;
    }

    #[cfg(feature = "debug-spi-dma-info")]
    info!("IRQ {:?}: {:?}", id, result);

    // signal to the main thread that transfer is resolved
    critical_section::with(|cs| irq_ch_set(cs, id, Some(result)));

    // Wake the task awaiting this transfer, if any
    #[cfg(feature = "_efemb")]
    super::efemb::DMA_WAKERS[id as usize].wake();
}

/// LDMA interrupt handler, to be bound to the `LDMA` interrupt with [`crate::bind_interrupts!`]
///
/// It clears the interrupt flags of all the channels, and resolves their transfers.
pub struct InterruptHandler {
    _private: (),
}

impl interrupt::typelevel::Handler<interrupt::typelevel::LDMA> for InterruptHandler {
    unsafe fn on_interrupt() {
        // process any channel error
        if let Some(id) = mmio::ch_error() {
            mmio::if_error_clear();
            mmio::ifc_set(id);
            complete(id, Err(Error::Transfer));
        }

        // process channel done flags
        for id in mmio::if_raised() {
            mmio::ifc_set(id);
            complete(id, Ok(()));
        }
    }
}
