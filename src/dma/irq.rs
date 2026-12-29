//! DMA interrupt handling

use crate::{
    Registers,
    dma::{CHANNEL_COUNT, ChannelId, Error},
    interrupt, peripherals,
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
    ARMED.fetch_or(id.mask(), Ordering::AcqRel);
}

/// Stop reporting the results of the given channel's transfer
pub(crate) fn disarm(id: ChannelId) {
    ARMED.fetch_and(!id.mask(), Ordering::AcqRel);
}

/// Report the result of a channel's transfer, if it's armed
fn complete(id: ChannelId, result: TransferResult) {
    if ARMED.load(Ordering::Acquire) & id.mask() == 0 {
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

/// Report the transfers of `channels` (one bit each) which are done or have failed, and clear their interrupt flags
fn service(channels: u32) {
    let p = peripherals::Ldma::REGS;

    // process any channel error
    if p.if_().read().error() {
        let id = ChannelId::from_u8_unchecked(p.status().read().cherror());
        if channels & id.mask() != 0 {
            p.ifc().write(|w| {
                w.0 = id.mask();
                w.set_error(true)
            });
            complete(id, Err(Error::Transfer));
        }
    }

    // process channel done flags
    let flags = p.if_().read().0 & channels;
    for id in (0..CHANNEL_COUNT as u8).map(ChannelId::from_u8_unchecked) {
        if flags & id.mask() != 0 {
            p.ifc().write(|w| w.0 = id.mask());
            complete(id, Ok(()));
        }
    }
}

/// Do the work of the interrupt handler for one channel, for a program which can't wait for the interrupt: inside a critical
/// section, or in another interrupt handler
pub(crate) fn poll(_cs: CriticalSection, id: ChannelId) {
    service(id.mask());
}

/// LDMA interrupt handler, to be bound to the `LDMA` interrupt with [`crate::bind_interrupts!`]
///
/// It clears the interrupt flags of the channels whose interrupt is enabled, and resolves their transfers. The flags of the
/// other channels are left untouched, so that they can be polled.
pub struct InterruptHandler {
    _private: (),
}

impl interrupt::typelevel::Handler<interrupt::typelevel::LDMA> for InterruptHandler {
    unsafe fn on_interrupt() {
        let p = peripherals::Ldma::REGS;
        let all = (1 << CHANNEL_COUNT) - 1;
        // An error is always reported, since its interrupt can't be turned off for one channel
        let failed = match p.if_().read().error() {
            true => ChannelId::from_u8_unchecked(p.status().read().cherror()).mask(),
            false => 0,
        };
        service((p.ien().read().0 & all) | failed);
    }
}
