//! Embassy support dor DMA
//!

use crate::dma::{
    CHANNEL_COUNT, Channel, Error, Word,
    descriptor::TransferDescriptor,
    irq,
    transfer::{ChannelTransfer, MemoryTransferParams, TransferParams},
};
use embassy_sync::waitqueue::AtomicWaker;

/// Embassy task wakers for each DMA channel
pub(super) static DMA_WAKERS: [AtomicWaker; CHANNEL_COUNT] = [const { AtomicWaker::new() }; _];

impl Channel<'_> {
    /// Async memory-to-memory DMA transfer.
    ///
    /// Async version of [`Channel::memory_transfer()`]: the task is woken up by the DMA interrupt when the transfer
    /// is done. If a linked descriptor list is needed, then the `dst` is used as storage. This allows transfers of any
    /// length.
    ///
    /// The DMA transfer only starts when the returned future is first polled. If the future is dropped before
    /// completing, then the transfer is canceled leaving the contents of `dst` in an undefined state (it may contain
    /// parts of the linked descriptor list).
    ///
    /// # Errors
    ///
    /// Returns [`Error::BufferSizeMismatch`] if `src` and `dst` have
    /// different lengths, OR the error of the transfer itself.
    ///
    /// # Examples
    ///
    /// ```rust,ignore
    ///     ch.memory_transfer_async(src, dst).await?;
    ///     // `ch`, `src` and `dst` can now be used again
    /// ```
    pub async fn memory_transfer_async<'tl, W: Word>(
        &'tl mut self,
        src: &'tl [W],
        dst: &'tl mut [W],
    ) -> Result<(), Error> {
        self.cancel();

        match Self::m2m_descriptors(src, dst)? {
            Some(first_descriptor) => {
                self.transfer_async(&first_descriptor, true, MemoryTransferParams { src, dst })
                    .await
            }
            // 0 sized transfer: nothing to do
            None => Ok(()),
        }
    }

    /// Wake a task when a transfer is done, or has failed. To be called before [`Channel::take_result`], by each poll of the
    /// task.
    pub(crate) fn register_waker(&self, waker: &core::task::Waker) {
        DMA_WAKERS[self.id() as usize].register(waker);
    }

    /// Wake up `waker` when the next transfer of [`Channel::start_now`] is done, or has failed. [`Channel::stop`] turns it off
    pub(crate) fn notify(&self, waker: &core::task::Waker) {
        self.register_waker(waker);
        irq::arm(self.id());
        self.clear_interrupt_flags();
        self.set_ien(true);
    }

    /// Perform an async DMA transfer with the given Descriptor.
    ///
    /// If `with_sw_trigger` is set then the DMA transfer will immediatelly be software-triggered.
    pub(crate) async fn transfer_async<'tl, P: TransferParams<'tl>>(
        &'tl mut self,
        desc: &TransferDescriptor,
        with_sw_trigger: bool,
        params: P,
    ) -> Result<(), Error> {
        self.cancel();

        // Have the interrupt handler report this transfer's result (and wake this task)
        irq::arm(self.id());

        unsafe { self.start(desc, with_sw_trigger) };

        TransferFuture::new(ChannelTransfer::new(self.reborrow(), params)).await
    }
}

impl<'tl, P: TransferParams<'tl>> ChannelTransfer<'tl, P> {
    /// Wake a task when the transfer is done. To be called before [`ChannelTransfer::try_resolve`], by each poll of the task.
    pub(crate) fn register_waker(&self, waker: &core::task::Waker) {
        self.ch.register_waker(waker);
    }
}

struct TransferFuture<'tl, P: TransferParams<'tl>> {
    ch_transfer: ChannelTransfer<'tl, P>,
}

impl<'tl, P: TransferParams<'tl>> TransferFuture<'tl, P> {
    fn new(ch_transfer: ChannelTransfer<'tl, P>) -> Self {
        Self { ch_transfer }
    }
}

impl<'tl, P: TransferParams<'tl>> core::future::Future for TransferFuture<'tl, P> {
    type Output = Result<(), Error>;

    fn poll(
        mut self: core::pin::Pin<&mut Self>,
        cx: &mut core::task::Context<'_>,
    ) -> core::task::Poll<Self::Output> {
        self.ch_transfer.register_waker(cx.waker());

        match self.ch_transfer.try_resolve() {
            Some(transfer_result) => core::task::Poll::Ready(transfer_result),
            None => core::task::Poll::Pending,
        }
    }
}
