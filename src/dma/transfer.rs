//! DMA Channel transfer
//!

use crate::dma::{Channel, ChannelId, Error, Word, irq};

/// DMA channel transfer
///
/// Borrows the channel and the buffers while the transfer is active. Dropping it stops the DMA, so don't pass it to
/// [`core::mem::forget`] unless the buffers are `'static`: the DMA would go on using them.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Transfer<'tl, P: Params<'tl>> {
    /// DMA channel
    pub(crate) ch: Channel<'tl>,
    /// DMA Channel transfer parameters.
    _params: P,
}

impl<'tl, P: Params<'tl>> Transfer<'tl, P> {
    pub(crate) fn new(ch: Channel<'tl>, _params: P) -> Self {
        Self { ch, _params }
    }

    /// Get the DMA Channel ID
    pub fn id(&self) -> ChannelId {
        self.ch.id()
    }

    /// Try to complete the transfer.
    ///
    /// If the transfer has completed then the transfer is disabled and the transfer result is returned.
    /// Will only return `Some` **ONCE**, when the transfer is complete.
    ///
    /// It doesn't depend on the interrupt of the LDMA, so it also works inside a critical section and in an interrupt handler.
    pub fn try_resolve(&mut self) -> Option<Result<(), Error>> {
        if let Some(transfer_result) = critical_section::with(|cs| {
            irq::poll(cs, self.ch.id());
            irq::irq_ch_take(cs, self.ch.id())
        }) {
            self.ch.stop();

            // Stop reporting this channel's results
            irq::disarm(self.ch.id());

            Some(transfer_result)
        } else {
            None
        }
    }

    /// Cancel the memory transfer
    pub fn cancel(&mut self) {
        self.ch.cancel();
    }
}

/// What a [`Transfer`] holds until it ends, such as its buffers. Only the HAL implements it
#[allow(private_bounds)]
pub trait Params<'tl>: SealedParams + Unpin {}

/// Keeps other crates from implementing [`Params`]
pub(crate) trait SealedParams {}

impl<'tl, P: Params<'tl>> Drop for Transfer<'tl, P> {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Parameters used to create a DMA Transfer (both sync and async)
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct MemoryParams<'a, W: Word> {
    /// Source buffer
    pub src: &'a [W],
    /// Destination buffer
    pub dst: &'a mut [W],
}

impl<W: Word> SealedParams for MemoryParams<'_, W> {}
impl<'a, W: Word> Params<'a> for MemoryParams<'a, W> {}

/// DMA channel transfer with no transfer params
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct NoParams {}
impl SealedParams for NoParams {}
impl<'tl> Params<'tl> for NoParams {}
