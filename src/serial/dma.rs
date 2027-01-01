//! What the DMA does for the async drivers

use super::{Port, PortRegisters};
use crate::dma::{
    Channel,
    descriptor::{Addr, AddrInc, Descriptor, ImmediateDescriptor, TransferDescriptor, UnitSize},
};
use core::{
    cell::UnsafeCell,
    marker::PhantomData,
    ptr::{self, NonNull},
    sync::atomic::{Ordering, compiler_fence},
    task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
};

/// Smallest number of bytes to send for which the DMA is worth it. The CPU is busy for about as long as it needs for 7 bytes
const TX_MIN: usize = 7;

/// The DMA is sending bytes, until this is dropped
pub(super) struct TxTransfer<'t, T: Port> {
    channel: Channel<'t>,
    bytes: &'t [u8],
    /// Some bytes of an earlier `write` weren't sent yet
    was_sending: bool,
    is_active: bool,
    _phantom: PhantomData<T>,
}

impl<'t, T: Port> TxTransfer<'t, T> {
    /// Send the first bytes, or `None` if there are too few for the DMA
    pub(super) fn start(mut channel: Channel<'t>, bytes: &'t [u8]) -> Option<Self> {
        let count = bytes.len().min(Descriptor::MAX_TRANSFER_UNITS);
        if count < TX_MIN {
            return None;
        }
        let descriptor = TransferDescriptor::new(
            Addr::Absolute(bytes.as_ptr().addr()),
            Addr::Absolute(T::REGS.tx_address()),
            count.try_into().ok()?,
            UnitSize::Byte,
        )
        .with_src_inc(AddrInc::One)
        .with_dst_inc(AddrInc::None);

        // The transmitter can run out of bytes in the middle, if the DMA is busy with something else. That's not the end
        let was_sending = critical_section::with(|_| {
            let was_sending = T::REGS.enabled() & T::Block::TX_COMPLETE != 0;
            T::REGS.disable(T::Block::TX_COMPLETE | T::Block::TX_READY);
            T::start_sending();
            was_sending
        });
        T::start_tx_dma();
        channel.register_waker(&waker::<TxDone<T>>());
        compiler_fence(Ordering::Release);
        // SAFETY: this borrows the bytes until it's dropped, which stops the channel
        unsafe { channel.raw_transfer(&descriptor, false) };
        // The channel keeps the chip in EM1 until it's stopped, next to the port itself (`Port::start_sending`)
        if !T::needs_em1() {
            channel.allow_deep_sleep();
        }
        Some(Self {
            channel,
            bytes,
            was_sending,
            is_active: true,
            _phantom: PhantomData,
        })
    }

    /// Wait until the hardware has taken all the bytes
    pub(super) fn poll(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        T::state().tx_waker.register(cx.waker());
        match self.channel.take_result() {
            Some(_) => Poll::Ready(()),
            None => Poll::Pending,
        }
    }

    /// Stop the channel, and return how many bytes the hardware has taken
    pub(super) fn stop(&mut self) -> usize {
        self.channel.cancel();
        let next = self.channel.regs().src().read() as usize;
        let count = next.wrapping_sub(self.bytes.as_ptr().addr());
        if core::mem::take(&mut self.is_active) {
            critical_section::with(|_| {
                T::stop_tx_dma();
                if count > 0 || self.was_sending {
                    // The interrupt handler finds out when everything is sent. That may already be the case
                    T::REGS.enable(T::Block::TX_COMPLETE);
                    T::pend_tx_interrupt();
                } else {
                    T::stop_sending();
                }
            });
        }
        count
    }
}

impl<T: Port> Drop for TxTransfer<'_, T> {
    fn drop(&mut self) {
        if self.is_active {
            self.stop();
        }
    }
}

/// Number of parts of the RX buffer
const PARTS: usize = 4;
/// The DMA can't use more of the RX buffer
const SIZE_MAX: usize = PARTS * Descriptor::MAX_TRANSFER_UNITS;

/// The descriptors of a receiver, two for each part of its buffer
///
/// They aren't in the driver, since that one can move while the DMA uses them. A program without [`RxDma`] doesn't have them.
pub(crate) struct Descriptors(UnsafeCell<[Descriptor; 2 * PARTS]>);

impl Descriptors {
    pub(crate) const fn new() -> Self {
        Self(UnsafeCell::new(
            [const { Descriptor::const_default() }; 2 * PARTS],
        ))
    }
}

// SAFETY: only the `RxDma` of a UART uses its descriptors, and there is only one at a time
unsafe impl Sync for Descriptors {}

/// Has the interrupt handler of the DMA call a function of the driver, instead of waking up a task
fn waker<F: OnDone>() -> Waker {
    const fn raw<F: OnDone>() -> RawWaker {
        RawWaker::new(
            ptr::null(),
            &RawWakerVTable::new(|_| raw::<F>(), |_| F::on_done(), |_| F::on_done(), |_| {}),
        )
    }
    // SAFETY: the functions don't use the pointer
    unsafe { Waker::from_raw(raw::<F>()) }
}

/// What to do when the channel has stopped by itself. See [`waker`]
trait OnDone {
    fn on_done();
}

/// The transmitter has taken its last byte
struct TxDone<T>(PhantomData<T>);

impl<T: Port> OnDone for TxDone<T> {
    fn on_done() {
        // The task could be too late for that
        T::stop_tx_dma();
        T::state().tx_waker.wake();
    }
}

/// The buffer of the receiver is full
struct RxDone<T>(PhantomData<T>);

impl<T: Port> OnDone for RxDone<T> {
    fn on_done() {
        T::pend_rx_interrupt();
    }
}

/// The DMA channel which fills the buffer of a receiver, round and round
///
/// It never overwrites bytes which the program hasn't read yet. For that, the buffer has several parts. The first descriptor of a
/// part receives its bytes, and the second one removes the link from itself to the next part. The channel has already loaded
/// that link by then, so each link works only once. It's only set while the next part is free. Without it, the channel stops at the
/// end of the part, no matter how late the program notices.
pub(super) struct RxDma {
    channel: Channel<'static>,
    descriptors: NonNull<Descriptor>,
    buffer: NonNull<u8>,
    /// Size of the buffer, without what the DMA can't use
    size: usize,
    /// How many bytes the DMA can still write before it stops, counted from the last known position
    room: usize,
    is_running: bool,
    /// Whether the channel keeps the chip in EM1 while it runs, see [`Port::needs_em1`]
    needs_em1: bool,
    /// Address of the register with the received bytes
    source: usize,
    /// Told when the channel stops by itself. `None` if the receiver has an interrupt for that, which is faster
    waker: Option<Waker>,
}

// SAFETY: the buffer belongs to the driver, which can be used from any context, and the descriptors to this instance
unsafe impl Send for RxDma {}

impl RxDma {
    /// `None` if the buffer is too small. It must be valid until [`RxDma::stop`], and the channel until this is dropped
    pub(super) fn new<T: Port>(
        mut channel: Channel<'static>,
        buffer: NonNull<u8>,
        size: usize,
    ) -> Option<Self> {
        if size < PARTS {
            return None;
        }
        channel.reset();
        channel.set_peripheral_req(T::RX_REQUEST);

        let dma = Self {
            channel,
            descriptors: NonNull::new(T::descriptors().0.get())?.cast(),
            buffer,
            size: size.min(SIZE_MAX),
            room: 0,
            is_running: false,
            needs_em1: T::needs_em1(),
            source: T::REGS.rx_address(),
            waker: (T::Block::RX_FULL == 0).then(waker::<RxDone<T>>),
        };
        for part in 0..PARTS {
            let receive = dma.receive(part, dma.start_of(part))?;
            let unlink = ImmediateDescriptor::new(0, dma.link(part).addr().get());
            // SAFETY: the pointers are valid, and the DMA doesn't use these descriptors before it's started
            unsafe {
                dma.receive_descriptor(part).write_volatile(receive.into());
                dma.unlink_descriptor(part).write_volatile(unlink.into());
            }
        }
        Some(dma)
    }

    /// Size of the buffer which the DMA can use
    pub(super) fn size(&self) -> usize {
        self.size
    }

    /// Whether it was started, and not stopped. The channel may have stopped by itself since then
    pub(super) fn is_running(&self) -> bool {
        self.is_running
    }

    /// Whether the channel has stopped by itself, since it has reached a part which wasn't free
    pub(super) fn has_stopped(&self) -> bool {
        !self.channel.enabled()
    }

    /// Prepare to receive at the index `position` of the buffer, if there is space until the end of its part. The next `free` bytes
    /// are free. The channel must not be running.
    pub(super) fn prepare(&mut self, position: usize, free: usize) -> bool {
        let part = self.part_with(position);
        let room = self.start_of(part + 1) - position;
        if room > free {
            return false;
        }
        let Some(descriptor) = self.receive(part, position) else {
            return false;
        };
        for part in 0..PARTS {
            // SAFETY: the pointer is valid
            unsafe { self.link(part).write_volatile(0) };
        }
        self.room = room;
        self.extend(position, free);
        // SAFETY: the buffer and the descriptors are valid until `stop`
        unsafe { self.channel.set_descriptor(descriptor) };
        if let Some(waker) = &self.waker {
            self.channel.notify(waker);
        }
        true
    }

    /// Start what [`RxDma::prepare`] has prepared
    #[inline]
    pub(super) fn start(&mut self) {
        self.channel.start_now(self.needs_em1);
        self.is_running = true;
    }

    /// Let the DMA continue in the parts which are free, see [`RxDma::prepare`]
    pub(super) fn extend(&mut self, position: usize, free: usize) {
        // The program has read these bytes before the DMA overwrites them
        compiler_fence(Ordering::Release);
        loop {
            let end = position + self.room;
            let next = self.part_with(if end < self.size {
                end
            } else {
                end - self.size
            });
            let room = self.room + self.start_of(next + 1) - self.start_of(next);
            // `received` couldn't distinguish a whole round from nothing
            if room > free || room == self.size {
                return;
            }
            let link = ImmediateDescriptor::default().with_link(
                Addr::Absolute(self.receive_descriptor(next).addr().get()),
                true,
            );
            // SAFETY: the pointer is valid
            unsafe {
                self.link((next + PARTS - 1) % PARTS)
                    .write_volatile(link.into_inner().raw[Descriptor::INDEX_LINK]);
            }
            self.room = room;
        }
    }

    /// Number of bytes which have arrived from the index `position` of the buffer on
    pub(super) fn received(&mut self, position: usize) -> usize {
        let address = self.channel.regs().dst().read() as usize;
        let mut end = address.wrapping_sub(self.buffer.addr().get());
        if end > self.size {
            // The second descriptor of a part also has an address, which is in the descriptors: the part is full
            let offset = address.wrapping_sub(self.descriptors.addr().get());
            let part = offset / (2 * size_of::<Descriptor>());
            end = self.start_of(part.min(PARTS - 1) + 1);
        }
        // The end of the buffer is also its start
        let count = match end.checked_sub(position) {
            Some(count) => count % self.size,
            None => end + self.size - position,
        };
        self.room = self.room.saturating_sub(count);
        // The bytes are in the RAM before the address changes
        compiler_fence(Ordering::Acquire);
        count
    }

    /// Stop the channel. Call [`RxDma::received`] once more afterwards
    pub(super) fn stop(&mut self) {
        self.channel.stop();
        self.is_running = false;
    }

    /// Index of the first byte of a part, or the size of the buffer for the part after the last one
    fn start_of(&self, part: usize) -> usize {
        self.size * part / PARTS
    }

    /// The part which has the index `position`
    fn part_with(&self, position: usize) -> usize {
        let is_later = |&part: &usize| position < self.start_of(part + 1);
        (0..PARTS).find(is_later).unwrap_or(PARTS - 1)
    }

    /// Descriptor which receives the bytes from the index `position` to the end of its part
    fn receive(&self, part: usize, position: usize) -> Option<TransferDescriptor> {
        let descriptor = TransferDescriptor::new(
            Addr::Absolute(self.source),
            Addr::Absolute(self.buffer.addr().get() + position),
            (self.start_of(part + 1) - position).try_into().ok()?,
            UnitSize::Byte,
        )
        .with_src_inc(AddrInc::None)
        .with_dst_inc(AddrInc::One)
        .with_link(
            Addr::Absolute(self.unlink_descriptor(part).addr().get()),
            true,
        );
        Some(descriptor)
    }

    /// Where the first descriptor of a part is
    fn receive_descriptor(&self, part: usize) -> NonNull<Descriptor> {
        // SAFETY: there are two descriptors for each part
        unsafe { self.descriptors.add(2 * part) }
    }

    /// Where the second descriptor of a part is
    fn unlink_descriptor(&self, part: usize) -> NonNull<Descriptor> {
        // SAFETY: there are two descriptors for each part
        unsafe { self.descriptors.add(2 * part + 1) }
    }

    /// Where the link from a part to the next one is
    fn link(&self, part: usize) -> NonNull<u32> {
        // SAFETY: the index is less than the number of words of a descriptor
        unsafe {
            self.unlink_descriptor(part)
                .cast::<u32>()
                .add(Descriptor::INDEX_LINK)
        }
    }
}
