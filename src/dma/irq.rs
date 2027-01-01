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

/// Channels which the driver has enabled, and not disabled since, one bit each. The hardware also disables a channel by
/// itself: at the end of its transfer, and when it fails
static ENABLED: AtomicU32 = AtomicU32::new(0);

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

/// The driver enables the channel. To be called in the critical section which does that, so that the interrupt handler
/// never takes a channel which isn't enabled yet for one which has failed
pub(crate) fn enabled(_cs: CriticalSection, id: ChannelId) {
    ENABLED.fetch_or(id.mask(), Ordering::AcqRel);
}

/// The driver disables the channel. To be called before that, for the same reason
pub(crate) fn disabled(id: ChannelId) {
    ENABLED.fetch_and(!id.mask(), Ordering::AcqRel);
}

/// Report the result of a channel's transfer, if it's armed. With `wake`, also to the task which waits for it
fn complete(id: ChannelId, result: TransferResult, _wake: bool) {
    if ARMED.load(Ordering::Acquire) & id.mask() == 0 {
        return;
    }

    #[cfg(feature = "debug-spi-dma-info")]
    info!("IRQ {:?}: {:?}", id, result);

    // signal to the main thread that transfer is resolved
    critical_section::with(|cs| irq_ch_set(cs, id, Some(result)));

    // Wake the task awaiting this transfer, if any
    #[cfg(feature = "_efemb")]
    if _wake {
        super::efemb::DMA_WAKERS[id as usize].wake();
    }
}

/// Report the transfers of `channels` (one bit each) which are done, and the ones of `errors` which have failed, and clear
/// their interrupt flags. With `wake`, their tasks are woken up
fn service(channels: u32, errors: u32, wake: bool) {
    let p = peripherals::Ldma::REGS;
    let ids = || (0..CHANNEL_COUNT as u8).filter_map(ChannelId::from_u8);

    if p.if_().read().error() {
        // The flag first: a channel which fails from here on sets it again
        p.ifc().write(|w| w.set_error(true));
        // `STATUS.CHERROR` only names the channel which has failed last, and several can fail before this runs. So the
        // channels tell: the hardware has disabled the one of a failed transfer (`CHEN`), without the mark of one which
        // is done (`CHDONE`). Measured, the manual doesn't tell (RM 7.3.5).
        let enabled = ENABLED.load(Ordering::Acquire);
        let failed = enabled & !p.chen().read().0 & !p.chdone().read().0;
        for id in ids().filter(|id| failed & errors & id.mask() != 0) {
            // Only once
            disabled(id);
            complete(id, Err(Error::Transfer), wake);
        }
        // The other ones are for whoever looks at them
        if failed & !errors != 0 {
            p.ifs().write(|w| w.set_error(true));
        }
    }

    // process channel done flags
    let flags = p.if_().read().0 & channels;
    for id in ids().filter(|id| flags & id.mask() != 0) {
        p.ifc().write(|w| w.0 = id.mask());
        complete(id, Ok(()), wake);
    }
}

/// Do the work of the interrupt handler for one channel, for a program which can't wait for the interrupt: inside a critical
/// section, or in another interrupt handler
///
/// It wakes up no task: the caller takes the result itself, and is often that task, which would be polled once more for
/// nothing.
pub(crate) fn poll(_cs: CriticalSection, id: ChannelId) {
    service(id.mask(), id.mask(), false);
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
        service(p.ien().read().0 & all, all, true);
    }
}
