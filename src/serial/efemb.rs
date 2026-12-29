//! What the async drivers and their interrupt handlers do

use super::{
    Error, Next, Port, PortRegisters, Reception,
    dma::{RxDma, TxTransfer},
    send,
};
use crate::dma::Channel;
use core::{cell::UnsafeCell, future::poll_fn, ptr::NonNull, task::Poll};
use critical_section::Mutex;
use embassy_hal_internal::Peri;
use embassy_sync::waitqueue::AtomicWaker;

/// What a driver shares with the interrupt handlers
pub(crate) struct State {
    pub(super) tx_waker: AtomicWaker,
    rx_waker: AtomicWaker,
    received: Mutex<UnsafeCell<Received>>,
}

impl State {
    pub(crate) const fn new() -> Self {
        Self {
            tx_waker: AtomicWaker::new(),
            rx_waker: AtomicWaker::new(),
            received: Mutex::new(UnsafeCell::new(Received::new(&mut []))),
        }
    }

    /// Access to what was received. `f` must not call this function again
    #[inline]
    fn with_received<R>(&self, f: impl FnOnce(&mut Received) -> R) -> R {
        // SAFETY: nothing else has a reference during the critical section
        critical_section::with(|cs| f(unsafe { &mut *self.received.borrow(cs).get() }))
    }
}

/// The bytes and the error which the interrupt handler or the DMA has taken from the receiver, and which the program hasn't read yet
///
/// `embassy_hal_internal::atomic_ring_buffer` isn't used, since it logs several messages for each byte.
struct Received {
    /// The buffer of the driver
    buffer: NonNull<u8>,
    size: usize,
    /// Index of the first byte
    start: usize,
    /// Number of bytes. The ones which don't fit at the end of the buffer are at its start
    count: usize,
    /// The error, and the number of bytes which came before it
    error: Option<(Error, usize)>,
    reception: Reception,
    dma: Option<RxDma>,
}

// SAFETY: the buffer belongs to the driver, which can be used from any context
unsafe impl Send for Received {}

impl Received {
    const fn new(buffer: &mut [u8]) -> Self {
        Self {
            size: buffer.len(),
            buffer: NonNull::from_mut(buffer).cast(),
            start: 0,
            count: 0,
            error: None,
            reception: Reception::new(),
            dma: None,
        }
    }

    fn is_full(&self) -> bool {
        self.count == self.size
    }

    /// Where the next byte goes to
    fn end(&self) -> usize {
        match self.start + self.count {
            end if end < self.size => end,
            end => end - self.size,
        }
    }

    /// Add a byte. The buffer must not be full
    fn push(&mut self, byte: u8) {
        // SAFETY: the index is less than the size, and the driver doesn't use this byte before it's counted
        unsafe { self.buffer.add(self.end()).write(byte) };
        self.count += 1;
    }

    /// There is only space for one error, and for others which follow it directly
    fn can_take_error(&self) -> bool {
        match self.error {
            Some((_, position)) => position == self.count,
            None => true,
        }
    }

    /// Add an error, see [`Received::can_take_error`]
    fn push_error(&mut self, error: Error) {
        self.error.get_or_insert((error, self.count));
    }

    /// The bytes before the error, or only a part of them if they aren't contiguous, or the error if there are none
    fn first_bytes(&self) -> Option<Result<NonNull<[u8]>, Error>> {
        let mut count = self.count.min(self.size - self.start);
        if let Some((error, position)) = self.error {
            if position == 0 {
                return Some(Err(error));
            }
            count = count.min(position);
        }
        // SAFETY: `start` is less than the size, or both are 0
        let first = unsafe { self.buffer.add(self.start) };
        (count > 0).then(|| Ok(NonNull::slice_from_raw_parts(first, count)))
    }

    /// Remove some bytes, but none after the error
    fn remove(&mut self, count: usize) {
        let mut count = count.min(self.count);
        if let Some((_, position)) = &mut self.error {
            count = count.min(*position);
            *position -= count;
        }
        self.count -= count;
        self.start += count;
        if self.start >= self.size {
            self.start -= self.size;
        }
    }

    /// Whether the DMA receives the next bytes, instead of the interrupt handler
    fn is_dma_running(&self) -> bool {
        self.dma.as_ref().is_some_and(RxDma::is_running)
    }

    /// Count the bytes which the DMA has received
    fn count_dma(&mut self) {
        let end = self.end();
        if let Some(dma) = &mut self.dma
            && dma.is_running()
        {
            self.count += dma.received(end);
        }
    }

    /// Prepare the DMA for the next bytes, if there is enough space
    fn prepare_dma(&mut self) -> bool {
        let Some(dma) = &mut self.dma else {
            return false;
        };
        // The DMA can't use all of a large buffer
        if self.size > dma.size() {
            if self.count > 0 {
                return false;
            }
            self.start = 0;
            self.size = dma.size();
        }
        let (end, free) = (self.end(), self.size - self.count);
        // The DMA would soon stop again, and starting it takes longer than receiving a few bytes without it
        if free < self.size / 2 {
            return false;
        }
        self.dma.as_mut().is_some_and(|dma| dma.prepare(end, free))
    }

    /// Have the DMA receive the next bytes, instead of the interrupt handler, if that's possible now. Before that,
    /// [`Received::prepare_dma`] has to be successful.
    ///
    /// Bytes keep on arriving meanwhile. At high rates, there is only time for a few instructions until the next one gets lost.
    fn start_dma<R: PortRegisters>(&mut self, regs: R) -> bool {
        if self.reception != Reception::new() {
            // The interrupt handler still has to find the place of a lost byte. If another one gets lost before that, it would never
            // catch up at this rate, but the DMA can. So the bytes in between are lost too.
            if regs.flags() & R::RX_OVERRUN == 0 || !self.can_take_error() {
                return false;
            }
            regs.clear_rx();
            regs.clear_flags(R::RX_OVERRUN);
            self.reception = Reception::new();
            self.push_error(Error::Overrun);
        }

        // The DMA must not take a byte which has an error. While one of these flags is set, it doesn't take any. So the flags have to
        // be cleared before the look at the byte which is already there.
        regs.clear_flags(R::RX_ERRORS | R::RX_FULL);
        let has_error = regs.has_error();
        if regs.flags() & R::RX_OVERRUN != 0 {
            return false;
        }
        let Some(dma) = &mut self.dma else {
            return false;
        };
        // If there is space for one more byte by now, the next one which could get lost takes at least one more byte to arrive
        if regs.is_rx_full() || (has_error && regs.is_rx_ready()) {
            return false;
        }
        dma.start();
        true
    }

    /// Let the DMA continue in the space which is free, and return whether that was in time
    fn extend_dma(&mut self) -> bool {
        let (end, free) = (self.end(), self.size - self.count);
        self.dma.as_mut().is_some_and(|dma| {
            dma.extend(end, free);
            !dma.has_stopped()
        })
    }

    /// Have the interrupt handler receive the next bytes, instead of the DMA
    fn stop_dma(&mut self) {
        let end = self.end();
        if let Some(dma) = &mut self.dma
            && dma.is_running()
        {
            dma.stop();
            self.count += dma.received(end);
        }
    }
}

/// Interrupt handler of a transmitter
#[inline]
pub(crate) fn on_tx_interrupt<T: Port>() {
    let regs = T::REGS;
    let is_done = critical_section::with(|_| {
        let enabled = regs.enabled();
        let mut done = 0;
        if enabled & T::Block::TX_READY != 0 && regs.is_tx_ready() && T::finish_tx_dma() {
            done |= T::Block::TX_READY;
        }
        if enabled & T::Block::TX_COMPLETE != 0 {
            // The task may have written more bytes since the flag was set
            regs.clear_flags(T::Block::TX_COMPLETE);
            if regs.is_tx_complete() {
                done |= T::Block::TX_COMPLETE;
                T::stop_sending();
            }
        }
        regs.disable(done);
        done != 0
    });
    if is_done {
        T::state().tx_waker.wake();
    }
}

/// Interrupt handler of a receiver
#[inline]
pub(crate) fn on_rx_interrupt<T: Port>() {
    let state = T::state();
    let mut has_news = false;
    loop {
        // Other interrupts can run between two bytes
        match state.with_received(receive::<T>) {
            Step::Received => has_news = true,
            Step::Dma => {
                has_news = true;
                break;
            }
            Step::Nothing => break,
        }
    }
    if has_news {
        state.rx_waker.wake();
    }
}

/// What [`receive`] has done
enum Step {
    /// It has received something, and there can be more
    Received,
    /// The DMA receives, and may already have received something
    Dma,
    Nothing,
}

/// Do the next thing which the receiver needs. Has to be called in a critical section
#[inline]
fn receive<T: Port>(received: &mut Received) -> Step {
    let regs = T::REGS;
    if received.dma.is_some()
        && let Some(step) = receive_with_dma(received, regs)
    {
        return step;
    }
    // The driver enables the interrupt after it has set up the buffer
    if regs.enabled() & T::Block::RX_READY == 0 {
        return Step::Nothing;
    }

    let can_take_error = received.can_take_error();
    let next = match received.is_full() {
        true => Next::Blocked,
        false => received.reception.next(regs, can_take_error),
    };
    match next {
        Next::Byte(byte) => received.push(byte),
        Next::Error(error) => received.push_error(error),
        Next::Nothing => return Step::Nothing,
        // The receiver keeps the rest until the driver has made space for it
        Next::Blocked => {
            regs.disable(T::Block::RX_READY);
            return Step::Nothing;
        }
    }
    Step::Received
}

/// Same as [`receive`], for a driver with a DMA channel. `None` if the next byte or error has to be received without it
#[inline(never)]
fn receive_with_dma<R: PortRegisters>(received: &mut Received, regs: R) -> Option<Step> {
    let is_enabled = regs.enabled() & R::RX_READY != 0;
    if received.is_dma_running() {
        let flags = regs.flags();
        // Before the look at the channel, which could stop in between
        regs.clear_flags(R::RX_FULL);
        let has_stopped = received.dma.as_ref().is_some_and(RxDma::has_stopped);
        if flags & (R::RX_ERRORS | R::RX_OVERRUN) == 0 && !has_stopped {
            // Once a byte has arrived, this isn't needed any more until the program waits for the next one
            regs.disable(R::RX_READY);
            return Some(if is_enabled { Step::Dma } else { Step::Nothing });
        }

        received.stop_dma();
        regs.disable(dma_events::<R>());
        regs.enable(R::RX_READY);
        if flags & R::RX_OVERRUN != 0 && !regs.is_rx_ready() {
            // The DMA was too late, but has already taken the bytes from before the lost one
            regs.clear_flags(R::RX_OVERRUN);
            received.reception.overrun = true;
        }
        return Some(Step::Received);
    }

    if is_enabled && received.prepare_dma() && received.start_dma(regs) {
        regs.disable(R::RX_READY);
        regs.enable(dma_events::<R>());
        return Some(Step::Dma);
    }
    None
}

/// Interrupts of the receiver when the DMA may need help, see [`RxDma`]
const fn dma_events<R: PortRegisters>() -> u32 {
    // The DMA hasn't taken the bytes from a full buffer, so it has probably stopped
    R::RX_ERRORS | R::RX_OVERRUN | R::RX_FULL
}

/// What an async transmitter does after its setup
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub(crate) struct Tx<'d, T: Port> {
    peri: Peri<'d, T>,
    dma: Option<Channel<'d>>,
}

impl<'d, T: Port> Tx<'d, T> {
    /// The interrupt must be bound to a handler which calls [`on_tx_interrupt`]
    pub(crate) fn new(peri: Peri<'d, T>) -> Self {
        Self { peri, dma: None }
    }

    pub(crate) fn set_dma(&mut self, mut channel: Channel<'d>) {
        channel.reset();
        channel.set_peripheral_req(T::TX_REQUEST);
        self.dma = Some(channel);
    }

    pub(crate) async fn write(&mut self, bytes: &[u8]) -> usize {
        if bytes.is_empty() {
            return 0;
        }
        let count = self.send_with_dma(bytes).await;
        if count > 0 {
            return count;
        }
        poll_fn(|cx| {
            T::state().tx_waker.register(cx.waker());
            if self.is_ready() {
                Poll::Ready(())
            } else {
                self.peri.regs().enable(T::Block::TX_READY);
                Poll::Pending
            }
        })
        .await;
        self.send(bytes)
    }

    pub(crate) async fn flush(&mut self) {
        loop {
            poll_fn(|cx| {
                T::state().tx_waker.register(cx.waker());
                match self.is_sending() {
                    true => Poll::Pending,
                    false => Poll::Ready(()),
                }
            })
            .await;
            let regs = self.peri.regs();
            if regs.is_tx_idle() {
                return;
            }
            // That was the end of the byte before the last one
            regs.enable(T::Block::TX_COMPLETE);
        }
    }

    pub(crate) fn write_blocking(&mut self, bytes: &[u8]) -> usize {
        if bytes.is_empty() {
            return 0;
        }
        while !self.is_ready() {}
        self.send(bytes)
    }

    pub(crate) fn flush_blocking(&mut self) {
        // The status is enough, in case the interrupt handler can't run
        let regs = self.peri.regs();
        while self.is_sending() && !regs.is_tx_complete() {}
        while !regs.is_tx_idle() {}
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.peri.regs().is_tx_ready()
    }

    /// Send the first bytes, at least one, and return how many. The TX buffer must be empty.
    fn send(&mut self, bytes: &[u8]) -> usize {
        critical_section::with(|_| {
            let regs = self.peri.regs();
            // Before the bytes, which could already be sent when the flag is cleared
            regs.clear_flags(T::Block::TX_COMPLETE);
            let count = send(&self.peri, bytes);
            regs.enable(T::Block::TX_COMPLETE);
            count
        })
    }

    /// Send the first bytes over the DMA, and return how many. It can be none
    async fn send_with_dma(&mut self, bytes: &[u8]) -> usize {
        let Some(mut transfer) = self
            .dma
            .as_mut()
            .and_then(|channel| TxTransfer::<T>::start(channel.reborrow(), bytes))
        else {
            return 0;
        };
        poll_fn(|cx| transfer.poll(cx)).await;
        // Less than all of them after a DMA error, which only happens if the DMA can't access the memory
        transfer.stop()
    }

    /// Whether the interrupt handler still has to find out that everything is sent
    fn is_sending(&self) -> bool {
        self.peri.regs().enabled() & T::Block::TX_COMPLETE != 0
    }
}

impl<T: Port> Drop for Tx<'_, T> {
    fn drop(&mut self) {
        self.peri
            .regs()
            .disable(T::Block::TX_READY | T::Block::TX_COMPLETE);
    }
}

/// What an async receiver does after its setup
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub(crate) struct Rx<'d, T: Port> {
    peri: Peri<'d, T>,
}

impl<'d, T: Port> Rx<'d, T> {
    /// The interrupt must be bound to a handler which calls [`on_rx_interrupt`]. That one uses the buffer until this is dropped
    pub(crate) fn new(peri: Peri<'d, T>, buffer: &'d mut [u8]) -> Self {
        T::state().with_received(|received| *received = Received::new(buffer));
        peri.regs().enable(T::Block::RX_READY);
        Self { peri }
    }

    pub(crate) fn set_dma(&mut self, channel: Channel<'d>) {
        let regs = self.peri.regs();
        // SAFETY: `drop` removes the channel from the state, and with it everything else which this driver has borrowed
        let channel = unsafe { channel.extend_lifetime() };
        T::state().with_received(|received| {
            // In case it already had another channel
            received.stop_dma();
            received.dma = RxDma::new::<T>(channel, received.buffer, received.size);
            regs.disable(dma_events::<T::Block>());
            regs.enable(T::Block::RX_READY);
        });
        // The interrupt handler starts it
        T::pend_rx_interrupt();
    }

    pub(crate) async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            self.wait().await;
            if let Some(result) = self.take(buf) {
                return result;
            }
        }
    }

    pub(crate) fn read_blocking(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            self.poll_receiver();
            if let Some(result) = self.take(buf) {
                return result;
            }
        }
    }

    pub(crate) async fn fill_buf(&mut self) -> Result<&[u8], Error> {
        self.wait().await;
        self.received().unwrap_or(Ok(&[]))
    }

    pub(crate) fn fill_buf_blocking(&mut self) -> Result<&[u8], Error> {
        while !self.has_received() {
            self.poll_receiver();
        }
        self.received().unwrap_or(Ok(&[]))
    }

    /// Remove bytes which [`Rx::received`] has returned
    pub(crate) fn consume(&mut self, count: usize) {
        self.update(|received| received.remove(count));
    }

    /// Whether [`Rx::received`] would return something
    pub(crate) fn has_received(&self) -> bool {
        T::state().with_received(|received| {
            received.count_dma();
            received.first_bytes().is_some()
        })
    }

    /// The bytes before the next error, or that error. `None` if nothing has arrived
    fn received(&mut self) -> Option<Result<&[u8], Error>> {
        let bytes = T::state().with_received(|received| {
            received.count_dma();
            received.first_bytes()
        });
        match bytes {
            // SAFETY: the interrupt handler or the DMA has written these bytes, and doesn't change them before they are removed,
            // which needs the `&mut self`
            Some(Ok(bytes)) => Some(Ok(unsafe { bytes.as_ref() })),
            Some(Err(error)) => {
                self.update(|received| received.error = None);
                Some(Err(error))
            }
            None => None,
        }
    }

    /// Copy what [`Rx::received`] returns
    fn take(&mut self, buf: &mut [u8]) -> Option<Result<usize, Error>> {
        let count = match self.received()? {
            Ok(bytes) => {
                let count = bytes.len().min(buf.len());
                buf[..count].copy_from_slice(&bytes[..count]);
                count
            }
            Err(error) => return Some(Err(error)),
        };
        self.consume(count);
        Some(Ok(count))
    }

    /// Make space for another byte or error, for which the interrupt handler or the DMA may be waiting
    fn update(&mut self, change: impl FnOnce(&mut Received)) {
        T::state().with_received(|received| {
            received.count_dma();
            change(received);
            let is_waiting = match received.is_dma_running() {
                true => !received.extend_dma(),
                false => {
                    // This causes an interrupt right away if the receiver still has a byte
                    self.peri.regs().enable(T::Block::RX_READY);
                    received.dma.is_some()
                }
            };
            if is_waiting {
                // The interrupt handler starts the DMA again, before the next byte arrives
                T::pend_rx_interrupt();
            }
        });
    }

    /// Do the work of the interrupt handler, in case it can't run
    fn poll_receiver(&mut self) {
        T::state().with_received(receive::<T>);
    }

    /// Wait until [`Rx::received`] returns something
    async fn wait(&mut self) {
        poll_fn(|cx| {
            T::state().rx_waker.register(cx.waker());
            if self.has_received() {
                return Poll::Ready(());
            }
            // The DMA takes the next byte without an interrupt if this one isn't enabled
            self.peri.regs().enable(T::Block::RX_READY);
            match self.has_received() {
                true => Poll::Ready(()),
                false => Poll::Pending,
            }
        })
        .await
    }
}

impl<T: Port> Drop for Rx<'_, T> {
    fn drop(&mut self) {
        // The interrupt handler and the DMA don't use the buffer any more after that
        T::state().with_received(|received| {
            self.peri
                .regs()
                .disable(T::Block::RX_READY | dma_events::<T::Block>());
            received.stop_dma();
            // Nothing points to the buffer of the driver any more. Without one, the interrupt handler takes no bytes
            *received = Received::new(&mut []);
        });
    }
}

/// Implement the traits of `embedded-io` and `embedded-io-async` for the async drivers: a transmitter with the field `io: Tx`, a
/// receiver with the field `io: Rx`, and the driver which has both of them, as `tx` and `rx`
macro_rules! impl_async {
    ($instance:ident: $uart:ident, $tx:ident, $rx:ident) => {
        $crate::serial::impl_both_halves!($instance: $uart);

        impl<T: $instance> embedded_io_async::Write for $uart<'_, T> {
            async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
                embedded_io_async::Write::write(&mut self.tx, buf).await
            }

            async fn flush(&mut self) -> Result<(), Self::Error> {
                embedded_io_async::Write::flush(&mut self.tx).await
            }
        }

        impl<T: $instance> embedded_io_async::Read for $uart<'_, T> {
            async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
                embedded_io_async::Read::read(&mut self.rx, buf).await
            }
        }

        impl<T: $instance> embedded_io_async::BufRead for $uart<'_, T> {
            async fn fill_buf(&mut self) -> Result<&[u8], Self::Error> {
                embedded_io_async::BufRead::fill_buf(&mut self.rx).await
            }

            fn consume(&mut self, amt: usize) {
                embedded_io_async::BufRead::consume(&mut self.rx, amt);
            }
        }

        impl<T: $instance> embedded_io::BufRead for $uart<'_, T> {
            fn fill_buf(&mut self) -> Result<&[u8], Self::Error> {
                embedded_io::BufRead::fill_buf(&mut self.rx)
            }

            fn consume(&mut self, amt: usize) {
                embedded_io::BufRead::consume(&mut self.rx, amt);
            }
        }

        impl<T: $instance> embedded_io::ErrorType for $tx<'_, T> {
            type Error = Error;
        }

        impl<T: $instance> embedded_io_async::Write for $tx<'_, T> {
            async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
                Ok(self.io.write(buf).await)
            }

            async fn flush(&mut self) -> Result<(), Self::Error> {
                self.io.flush().await;
                Ok(())
            }
        }

        impl<T: $instance> embedded_io::Write for $tx<'_, T> {
            fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
                Ok(self.io.write_blocking(buf))
            }

            fn flush(&mut self) -> Result<(), Self::Error> {
                self.io.flush_blocking();
                Ok(())
            }
        }

        impl<T: $instance> embedded_io::WriteReady for $tx<'_, T> {
            fn write_ready(&mut self) -> Result<bool, Self::Error> {
                Ok(self.io.is_ready())
            }
        }

        impl<T: $instance> embedded_io::ErrorType for $rx<'_, T> {
            type Error = Error;
        }

        impl<T: $instance> embedded_io_async::Read for $rx<'_, T> {
            async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
                self.io.read(buf).await
            }
        }

        impl<T: $instance> embedded_io::Read for $rx<'_, T> {
            fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
                self.io.read_blocking(buf)
            }
        }

        impl<T: $instance> embedded_io_async::BufRead for $rx<'_, T> {
            async fn fill_buf(&mut self) -> Result<&[u8], Self::Error> {
                self.io.fill_buf().await
            }

            fn consume(&mut self, amt: usize) {
                self.io.consume(amt);
            }
        }

        impl<T: $instance> embedded_io::BufRead for $rx<'_, T> {
            fn fill_buf(&mut self) -> Result<&[u8], Self::Error> {
                self.io.fill_buf_blocking()
            }

            fn consume(&mut self, amt: usize) {
                self.io.consume(amt);
            }
        }

        impl<T: $instance> embedded_io::ReadReady for $rx<'_, T> {
            fn read_ready(&mut self) -> Result<bool, Self::Error> {
                Ok(self.io.has_received())
            }
        }
    };
}
pub(crate) use impl_async;

#[cfg(test)]
mod tests {
    use super::*;

    /// What a driver would read next
    fn first_bytes(received: &Received) -> Option<Result<Vec<u8>, Error>> {
        received.first_bytes().map(|bytes| {
            // SAFETY: the buffer still exists, and nothing writes to it meanwhile
            bytes.map(|bytes| unsafe { bytes.as_ref() }.to_vec())
        })
    }

    #[test]
    fn bytes_wrap_around() {
        let mut buffer = [0; 4];
        let mut received = Received::new(&mut buffer);
        assert_eq!(first_bytes(&received), None);

        (1..=3).for_each(|byte| received.push(byte));
        assert_eq!(first_bytes(&received), Some(Ok(vec![1, 2, 3])));
        received.remove(2);
        assert_eq!(first_bytes(&received), Some(Ok(vec![3])));

        (4..=6).for_each(|byte| received.push(byte));
        assert!(received.is_full());
        // Only the ones up to the end of the buffer are contiguous
        assert_eq!(first_bytes(&received), Some(Ok(vec![3, 4])));
        received.remove(2);
        assert!(!received.is_full());
        assert_eq!(first_bytes(&received), Some(Ok(vec![5, 6])));

        // More than there is
        received.remove(10);
        assert_eq!(first_bytes(&received), None);
        received.push(7);
        assert_eq!(first_bytes(&received), Some(Ok(vec![7])));
    }

    #[test]
    fn error_keeps_its_place() {
        let mut buffer = [0; 4];
        let mut received = Received::new(&mut buffer);

        (1..=2).for_each(|byte| received.push(byte));
        assert!(received.can_take_error());
        received.push_error(Error::Parity);
        // One error stands for the ones which follow it directly
        assert!(received.can_take_error());
        received.push_error(Error::Framing);
        received.push(3);
        assert!(!received.can_take_error());

        // Only the bytes before the error can be read and removed
        assert_eq!(first_bytes(&received), Some(Ok(vec![1, 2])));
        received.remove(1);
        assert_eq!(first_bytes(&received), Some(Ok(vec![2])));
        received.remove(10);
        assert_eq!(first_bytes(&received), Some(Err(Error::Parity)));
        received.remove(10);
        assert_eq!(first_bytes(&received), Some(Err(Error::Parity)));

        // As `Rx::received` takes it
        received.error = None;
        assert!(received.can_take_error());
        assert_eq!(first_bytes(&received), Some(Ok(vec![3])));
    }

    /// A driver without a buffer never has anything
    #[test]
    fn no_buffer() {
        let received = Received::new(&mut []);
        assert!(received.is_full());
        assert_eq!(first_bytes(&received), None);
    }
}
