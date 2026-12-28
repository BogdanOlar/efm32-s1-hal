//! Async UART driver

use super::{
    Baud, Config, CtsPin, Error, Instance, Next, Receiver, Reception, RtsPin, RxPin, Transmitter,
    TxPin,
    dma::{RxDma, TxTransfer},
    enable, impl_both_halves, set_baud, set_config,
};
use crate::{
    SingleCycleRMW,
    chip::USART_COUNT,
    dma::Channel,
    emu::HfUser,
    interrupt,
    pac::usart::{
        Usart,
        regs::{Ctrl, Ien},
    },
};
use core::{cell::UnsafeCell, future::poll_fn, marker::PhantomData, ptr::NonNull, task::Poll};
use critical_section::Mutex;
use embassy_hal_internal::Peri;
use embassy_sync::waitqueue::AtomicWaker;
use interrupt::typelevel::Interrupt as _;

/// What the drivers share with the interrupt handlers
struct State {
    tx_waker: AtomicWaker,
    rx_waker: AtomicWaker,
    received: Mutex<UnsafeCell<Received>>,
}

static STATES: [State; USART_COUNT] = [const {
    State {
        tx_waker: AtomicWaker::new(),
        rx_waker: AtomicWaker::new(),
        received: Mutex::new(UnsafeCell::new(Received::new(&mut []))),
    }
}; _];

impl State {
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
    fn start_dma(&mut self, regs: Usart) -> bool {
        if self.reception != Reception::new() {
            // The interrupt handler still has to find the place of a lost byte. If another one gets lost before that, it would never
            // catch up at this rate, but the DMA can. So the bytes in between are lost too.
            if !regs.if_().read().rxof() || !self.can_take_error() {
                return false;
            }
            regs.cmd().write(|w| w.set_clearrx(true));
            regs.ifc().write(|w| w.set_rxof(true));
            self.reception = Reception::new();
            self.push_error(Error::Overrun);
        }

        // The DMA must not take a byte which has an error. While one of the first two flags is set, it doesn't take any. So the
        // flags have to be cleared before the look at the byte which is already there.
        regs.ifc().write(|w| {
            w.set_perr(true);
            w.set_ferr(true);
            w.set_rxfull(true);
        });
        let next = regs.rxdataxp().read();
        let has_error = next.perrp() || next.ferrp();
        if regs.if_().read().rxof() {
            return false;
        }
        let Some(dma) = &mut self.dma else {
            return false;
        };
        // If there is at most one byte by now, the next one which could get lost takes at least one more byte to arrive
        let status = regs.status().read();
        if status.rxfull() || (status.rxdatav() && has_error) {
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

/// `USARTn_IEN` bit: there is space for more bytes to send
const TX_READY: u32 = {
    let mut ien = Ien(0);
    ien.set_txbl(true);
    ien.0
};
/// `USARTn_IEN` bit: everything was sent
pub(super) const TX_COMPLETE: u32 = {
    let mut ien = Ien(0);
    ien.set_txc(true);
    ien.0
};
/// `USARTn_IEN` bit: a byte has arrived
const RX_READY: u32 = {
    let mut ien = Ien(0);
    ien.set_rxdatav(true);
    ien.0
};

/// `USARTn_IEN` bits: the DMA may need help, see [`RxDma`]
const RX_DMA_EVENTS: u32 = {
    let mut ien = Ien(0);
    ien.set_perr(true);
    ien.set_ferr(true);
    ien.set_rxof(true);
    // The DMA hasn't taken the last two bytes, so it has probably stopped
    ien.set_rxfull(true);
    ien.0
};
/// `USARTn_CTRL` bit: no DMA requests after an error. This doesn't affect the ones of the transmitter
const RX_DMA_STOPS_ON_ERROR: u32 = {
    let mut ctrl = Ctrl(0);
    ctrl.set_errsdma(true);
    ctrl.0
};

/// Interrupt handler of the transmitter, to be bound to the TX interrupt of the UART with [`crate::bind_interrupts!`]
///
/// ```rust,ignore
/// bind_interrupts!(struct Irqs {
///     USART0_TX => uart::TxInterruptHandler<peripherals::Usart0>;
/// });
/// ```
pub struct TxInterruptHandler<T: Instance> {
    _phantom: PhantomData<T>,
}

impl<T: Instance> interrupt::typelevel::Handler<T::TxInterrupt> for TxInterruptHandler<T> {
    unsafe fn on_interrupt() {
        let regs = T::REGS;
        let is_done = critical_section::with(|_| {
            let enabled = regs.ien().read();
            let mut done = 0;
            if enabled.txbl() && regs.status().read().txbl() {
                done |= TX_READY;
            }
            if enabled.txc() {
                // The task may have written more bytes since the flag was set
                regs.ifc().write(|w| w.set_txc(true));
                if regs.status().read().txc() {
                    done |= TX_COMPLETE;
                    HfUser::Usart(T::INDEX).stop();
                }
            }
            regs.ien().sc_clear(done);
            done != 0
        });
        if is_done {
            STATES[T::INDEX].tx_waker.wake();
        }
    }
}

/// Interrupt handler of the receiver, to be bound to the RX interrupt of the UART with [`crate::bind_interrupts!`]
///
/// ```rust,ignore
/// bind_interrupts!(struct Irqs {
///     USART0_RX => uart::RxInterruptHandler<peripherals::Usart0>;
/// });
/// ```
///
/// It moves the received bytes to the buffer of the driver, and has to run before two more bytes have arrived. At 115200 baud, that's
/// 170 µs. It takes about 350 cycles for a byte. With [`UartRx::with_dma`], it only runs when the program waits for a byte, after an
/// error, and when the buffer is almost full.
pub struct RxInterruptHandler<T: Instance> {
    _phantom: PhantomData<T>,
}

impl<T: Instance> interrupt::typelevel::Handler<T::RxInterrupt> for RxInterruptHandler<T> {
    unsafe fn on_interrupt() {
        let state = &STATES[T::INDEX];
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
fn receive<T: Instance>(received: &mut Received) -> Step {
    let regs = T::REGS;
    if received.dma.is_some()
        && let Some(step) = receive_with_dma(received, regs)
    {
        return step;
    }
    // The driver enables the interrupt after it has set up the buffer
    if !regs.ien().read().rxdatav() {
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
            regs.ien().sc_clear(RX_READY);
            return Step::Nothing;
        }
    }
    Step::Received
}

/// Same as [`receive`], for a driver with a DMA channel. `None` if the next byte or error has to be received without it
#[inline(never)]
fn receive_with_dma(received: &mut Received, regs: Usart) -> Option<Step> {
    let is_enabled = regs.ien().read().rxdatav();
    if received.is_dma_running() {
        let flags = regs.if_().read();
        // Before the look at the channel, which could stop in between
        regs.ifc().write(|w| w.set_rxfull(true));
        let has_stopped = received.dma.as_ref().is_some_and(RxDma::has_stopped);
        if !(flags.perr() || flags.ferr() || flags.rxof() || has_stopped) {
            // Once a byte has arrived, this isn't needed any more until the program waits for the next one
            regs.ien().sc_clear(RX_READY);
            return Some(if is_enabled { Step::Dma } else { Step::Nothing });
        }

        received.stop_dma();
        regs.ien().sc_clear(RX_DMA_EVENTS);
        regs.ien().sc_set(RX_READY);
        if flags.rxof() && !regs.status().read().rxdatav() {
            // The DMA was too late, but has already taken the bytes from before the lost one
            regs.ifc().write(|w| w.set_rxof(true));
            received.reception.overrun = true;
        }
        return Some(Step::Received);
    }

    if is_enabled && received.prepare_dma() && received.start_dma(regs) {
        regs.ien().sc_clear(RX_READY);
        regs.ien().sc_set(RX_DMA_EVENTS);
        return Some(Step::Dma);
    }
    None
}

/// Async UART
///
/// Use it with the traits of `embedded-io-async`, [`embedded_io_async::Read`] and [`embedded_io_async::Write`], or with the
/// blocking ones of [`embedded_io`], see the [module documentation](super).
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Uart<'d, T: Instance> {
    tx: UartTx<'d, T>,
    rx: UartRx<'d, T>,
}

impl<'d, T: Instance> Uart<'d, T> {
    /// New async UART
    ///
    /// Both interrupts of the UART must be bound with [`crate::bind_interrupts!`], to [`TxInterruptHandler`] and
    /// [`RxInterruptHandler`]. They are enabled in the NVIC.
    ///
    /// `rx_buffer` has to be large enough for everything which arrives until the program reads it, and at least one byte. The
    /// driver uses it until it is dropped, so don't pass the driver to [`core::mem::forget`] unless the buffer is `'static`.
    ///
    /// The UART is clocked by the `HFPERCLK`, whose frequency must not change afterwards. Dropping the driver disconnects the
    /// pins, without waiting for the bytes which are still being sent.
    pub fn new(
        peri: Peri<'d, T>,
        irqs: impl interrupt::typelevel::Binding<T::TxInterrupt, TxInterruptHandler<T>>
        + interrupt::typelevel::Binding<T::RxInterrupt, RxInterruptHandler<T>>
        + 'd,
        tx: Peri<'d, impl TxPin<T>>,
        rx: Peri<'d, impl RxPin<T>>,
        rx_buffer: &'d mut [u8],
        baud: Baud,
        config: &Config,
    ) -> Self {
        enable(&peri, baud, config);
        // SAFETY: each half only changes its own bits
        let tx_peri = unsafe { peri.clone_unchecked() };
        Self {
            tx: UartTx::new_enabled(tx_peri, irqs, tx),
            rx: UartRx::new_enabled(peri, irqs, rx, rx_buffer, config),
        }
    }

    /// Use the RTS and CTS signals
    #[must_use]
    pub fn with_flow_control(
        self,
        rts: Peri<'d, impl RtsPin<T>>,
        cts: Peri<'d, impl CtsPin<T>>,
    ) -> Self {
        Self {
            tx: self.tx.with_cts(cts),
            rx: self.rx.with_rts(rts),
        }
    }

    /// Have the DMA move the bytes, instead of the CPU
    ///
    /// See [`UartTx::with_dma`] and [`UartRx::with_dma`]. The channels can have any numbers, but the lower one has the higher
    /// priority, so it's best for the receiver.
    ///
    /// ```rust,ignore
    /// let dma = Dma::init(p.Ldma, Irqs);
    /// let uart = Uart::new(p.Usart0, Irqs, p.PA0, p.PA1, &mut rx_buffer, baud, &Config::default())
    ///     .with_dma(dma.ch1, dma.ch0);
    /// ```
    #[must_use]
    pub fn with_dma(self, tx: Channel, rx: Channel) -> Self {
        Self {
            tx: self.tx.with_dma(tx),
            rx: self.rx.with_dma(rx),
        }
    }

    /// Change the baud rate. Flush the transmitter first
    pub fn set_baud(&mut self, baud: Baud) {
        self.rx.set_baud(baud);
    }

    /// Change the configuration. Flush the transmitter first
    pub fn set_config(&mut self, config: &Config) {
        self.rx.set_config(config);
    }

    /// Split the driver into its transmitter and its receiver
    pub fn split(self) -> (UartTx<'d, T>, UartRx<'d, T>) {
        (self.tx, self.rx)
    }

    /// Borrow the transmitter and the receiver
    pub fn split_ref(&mut self) -> (&mut UartTx<'d, T>, &mut UartRx<'d, T>) {
        (&mut self.tx, &mut self.rx)
    }
}

/// Transmitter of an async UART
///
/// Use it with the trait [`embedded_io_async::Write`], or with [`embedded_io::Write`], see the [module documentation](super).
///
/// `write` returns as soon as the hardware has taken the first bytes, at most two. If it's cancelled, it hasn't sent anything. After
/// a cancelled `write_all`, it isn't known how much was sent. The task wakes up for every two bytes.
///
/// With [`UartTx::with_dma`], `write` returns when the hardware has taken all the bytes, or the first 2048 ones, and the task only
/// wakes up once. If it's cancelled, it has already sent some of them.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct UartTx<'d, T: Instance> {
    transmitter: Transmitter<'d, T>,
    dma: Option<Channel>,
}

impl<'d, T: Instance> UartTx<'d, T> {
    /// New async UART which only sends, and only needs the TX interrupt. See [`Uart::new`]
    pub fn new(
        peri: Peri<'d, T>,
        irq: impl interrupt::typelevel::Binding<T::TxInterrupt, TxInterruptHandler<T>> + 'd,
        tx: Peri<'d, impl TxPin<T>>,
        baud: Baud,
        config: &Config,
    ) -> Self {
        enable(&peri, baud, config);
        Self::new_enabled(peri, irq, tx)
    }

    fn new_enabled(
        peri: Peri<'d, T>,
        _irq: impl interrupt::typelevel::Binding<T::TxInterrupt, TxInterruptHandler<T>> + 'd,
        tx: Peri<'d, impl TxPin<T>>,
    ) -> Self {
        let transmitter = Transmitter::new(peri, tx);
        T::TxInterrupt::unpend();
        // SAFETY: the interrupt is bound to `TxInterruptHandler` (checked by the `Binding`)
        unsafe { T::TxInterrupt::enable() };
        Self {
            transmitter,
            dma: None,
        }
    }

    /// Have the DMA send the bytes, so that the task wakes up less often
    ///
    /// The functions of [`embedded_io::Write`] and a `write` of less than 7 bytes don't use the DMA, since it would take longer to
    /// set it up.
    #[must_use]
    pub fn with_dma(mut self, mut channel: Channel) -> Self {
        channel.reset();
        channel.set_peripheral_req(T::TX_REQUEST);
        self.dma = Some(channel);
        self
    }

    /// Only send while the other device keeps CTS low
    #[must_use]
    pub fn with_cts(mut self, cts: Peri<'d, impl CtsPin<T>>) -> Self {
        self.transmitter.set_cts(cts);
        self
    }

    /// Change the baud rate, also the one of the receiver if there is one. Flush the transmitter first
    pub fn set_baud(&mut self, baud: Baud) {
        set_baud(&self.transmitter.peri, baud);
    }

    /// Change the configuration, also the one of the receiver if there is one. Flush the transmitter first
    ///
    /// Only the receiver can change [`Config::with_pull_up`].
    pub fn set_config(&mut self, config: &Config) {
        set_config(&self.transmitter.peri, config);
    }

    /// Send the first bytes, at least one, and return how many. The TX buffer must be empty.
    fn send(&mut self, bytes: &[u8]) -> usize {
        critical_section::with(|_| {
            let regs = self.transmitter.peri.regs();
            // Before the bytes, which could already be sent when the flag is cleared
            regs.ifc().write(|w| w.set_txc(true));
            let count = self.transmitter.send(bytes);
            regs.ien().sc_set(TX_COMPLETE);
            count
        })
    }

    /// Send the first bytes over the DMA, and return how many. It can be none
    async fn send_with_dma(&mut self, bytes: &[u8]) -> usize {
        let Some(mut transfer) = self
            .dma
            .as_mut()
            .and_then(|channel| TxTransfer::<T>::start(channel, bytes))
        else {
            return 0;
        };
        poll_fn(|cx| transfer.poll(cx)).await;
        // Less than all of them after a DMA error, which only happens if the DMA can't access the memory
        transfer.stop()
    }

    /// Whether the interrupt handler still has to find out that everything is sent
    fn is_sending(&self) -> bool {
        self.transmitter.peri.regs().ien().read().txc()
    }
}

impl<T: Instance> Drop for UartTx<'_, T> {
    fn drop(&mut self) {
        self.transmitter
            .peri
            .regs()
            .ien()
            .sc_clear(TX_READY | TX_COMPLETE);
    }
}

impl<T: Instance> embedded_io::ErrorType for UartTx<'_, T> {
    type Error = Error;
}

impl<T: Instance> embedded_io_async::Write for UartTx<'_, T> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        let count = self.send_with_dma(buf).await;
        if count > 0 {
            return Ok(count);
        }
        poll_fn(|cx| {
            STATES[T::INDEX].tx_waker.register(cx.waker());
            if self.transmitter.is_ready() {
                Poll::Ready(())
            } else {
                self.transmitter.peri.regs().ien().sc_set(TX_READY);
                Poll::Pending
            }
        })
        .await;
        Ok(self.send(buf))
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        poll_fn(|cx| {
            STATES[T::INDEX].tx_waker.register(cx.waker());
            match self.is_sending() {
                true => Poll::Pending,
                false => Poll::Ready(Ok(())),
            }
        })
        .await
    }
}

impl<T: Instance> embedded_io::Write for UartTx<'_, T> {
    fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        while !self.transmitter.is_ready() {}
        Ok(self.send(buf))
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        // The status is enough, in case the interrupt handler can't run
        while self.is_sending() && !self.transmitter.peri.regs().status().read().txc() {}
        Ok(())
    }
}

impl<T: Instance> embedded_io::WriteReady for UartTx<'_, T> {
    fn write_ready(&mut self) -> Result<bool, Self::Error> {
        Ok(self.transmitter.is_ready())
    }
}

/// Receiver of an async UART
///
/// Use it with the traits [`embedded_io_async::Read`] and [`embedded_io_async::BufRead`], or with the ones of [`embedded_io`], see
/// the [module documentation](super).
///
/// A cancelled `read` loses nothing: the bytes stay in the buffer. Reception stops when the buffer is full. With
/// [`UartRx::with_rts`], the other device then waits. Otherwise, an [`Error::Overrun`] follows the bytes of the buffer. The same
/// happens after a second error, until the program has read the first one. Several errors without a byte in between only count as
/// the first one.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct UartRx<'d, T: Instance> {
    receiver: Receiver<'d, T>,
}

impl<'d, T: Instance> UartRx<'d, T> {
    /// New async UART which only receives, and only needs the RX interrupt. See [`Uart::new`]
    pub fn new(
        peri: Peri<'d, T>,
        irq: impl interrupt::typelevel::Binding<T::RxInterrupt, RxInterruptHandler<T>> + 'd,
        rx: Peri<'d, impl RxPin<T>>,
        rx_buffer: &'d mut [u8],
        baud: Baud,
        config: &Config,
    ) -> Self {
        enable(&peri, baud, config);
        Self::new_enabled(peri, irq, rx, rx_buffer, config)
    }

    fn new_enabled(
        peri: Peri<'d, T>,
        _irq: impl interrupt::typelevel::Binding<T::RxInterrupt, RxInterruptHandler<T>> + 'd,
        rx: Peri<'d, impl RxPin<T>>,
        rx_buffer: &'d mut [u8],
        config: &Config,
    ) -> Self {
        // The interrupt handler uses the buffer until the driver is dropped
        STATES[T::INDEX].with_received(|received| *received = Received::new(rx_buffer));

        let receiver = Receiver::new(peri, rx, config);
        receiver.peri.regs().ien().sc_set(RX_READY);
        T::RxInterrupt::unpend();
        // SAFETY: the interrupt is bound to `RxInterruptHandler` (checked by the `Binding`)
        unsafe { T::RxInterrupt::enable() };
        Self { receiver }
    }

    /// Have the DMA receive the bytes, so that they also arrive at high rates, and while the interrupts are late
    ///
    /// The DMA fills at least 3/4 of the empty buffer without any help, and then the interrupt handler the rest, until the program
    /// has read half of it. The handler has to run before one more byte has arrived then, so at high rates, the buffer should be
    /// twice as large as what arrives until the program reads it. The driver only uses the first 8192 bytes of a larger one, and
    /// doesn't use the DMA if there are less than 4.
    ///
    /// Everything else stays the same, also the places of the errors, except if the DMA itself is too late for a byte. This can
    /// happen above 1/16 of the UART's clock, while the DMA also [copies memory](Channel::memory_transfer). The place of
    /// [`Error::Overrun`] is only approximate then.
    #[must_use]
    pub fn with_dma(self, channel: Channel) -> Self {
        let regs = self.receiver.peri.regs();
        regs.ctrl().sc_set(RX_DMA_STOPS_ON_ERROR);
        STATES[T::INDEX].with_received(|received| {
            // In case it already had another channel
            received.stop_dma();
            received.dma = RxDma::new::<T>(channel, received.buffer, received.size);
            regs.ien().sc_clear(RX_DMA_EVENTS);
            regs.ien().sc_set(RX_READY);
        });
        // The interrupt handler starts it
        T::RxInterrupt::pend();
        self
    }

    /// Keep RTS low as long as there is space for another byte
    #[must_use]
    pub fn with_rts(mut self, rts: Peri<'d, impl RtsPin<T>>) -> Self {
        self.receiver.set_rts(rts);
        self
    }

    /// Change the baud rate, also the one of the transmitter if there is one, which has to be flushed first
    pub fn set_baud(&mut self, baud: Baud) {
        set_baud(&self.receiver.peri, baud);
    }

    /// Change the configuration, also the one of the transmitter if there is one, which has to be flushed first
    pub fn set_config(&mut self, config: &Config) {
        self.receiver.set_config(config);
    }

    /// The bytes before the next error, or that error. `None` if nothing has arrived
    fn received(&mut self) -> Option<Result<&[u8], Error>> {
        let bytes = STATES[T::INDEX].with_received(|received| {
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

    /// Whether [`UartRx::received`] would return something
    fn has_received(&self) -> bool {
        STATES[T::INDEX].with_received(|received| {
            received.count_dma();
            received.first_bytes().is_some()
        })
    }

    /// Copy what [`UartRx::received`] returns
    fn take(&mut self, buf: &mut [u8]) -> Option<Result<usize, Error>> {
        let count = match self.received()? {
            Ok(bytes) => {
                let count = bytes.len().min(buf.len());
                buf[..count].copy_from_slice(&bytes[..count]);
                count
            }
            Err(error) => return Some(Err(error)),
        };
        self.remove(count);
        Some(Ok(count))
    }

    /// Remove bytes which [`UartRx::received`] has returned
    fn remove(&mut self, count: usize) {
        self.update(|received| received.remove(count));
    }

    /// Make space for another byte or error, for which the interrupt handler or the DMA may be waiting
    fn update(&mut self, change: impl FnOnce(&mut Received)) {
        STATES[T::INDEX].with_received(|received| {
            received.count_dma();
            change(received);
            let is_waiting = match received.is_dma_running() {
                true => !received.extend_dma(),
                false => {
                    // This causes an interrupt right away if the receiver still has a byte
                    self.receiver.peri.regs().ien().sc_set(RX_READY);
                    received.dma.is_some()
                }
            };
            if is_waiting {
                // The interrupt handler starts the DMA again, before the next byte arrives
                T::RxInterrupt::pend();
            }
        });
    }

    /// Do the work of the interrupt handler, in case it can't run
    fn poll_receiver(&mut self) {
        STATES[T::INDEX].with_received(receive::<T>);
    }

    /// Wait until [`UartRx::received`] returns something
    async fn wait(&mut self) {
        poll_fn(|cx| {
            STATES[T::INDEX].rx_waker.register(cx.waker());
            if self.has_received() {
                return Poll::Ready(());
            }
            // The DMA takes the next byte without an interrupt if this one isn't enabled
            self.receiver.peri.regs().ien().sc_set(RX_READY);
            match self.has_received() {
                true => Poll::Ready(()),
                false => Poll::Pending,
            }
        })
        .await
    }
}

impl<T: Instance> Drop for UartRx<'_, T> {
    fn drop(&mut self) {
        // The interrupt handler and the DMA don't use the buffer any more after that
        STATES[T::INDEX].with_received(|received| {
            let ien = self.receiver.peri.regs().ien();
            ien.sc_clear(RX_READY | RX_DMA_EVENTS);
            received.stop_dma();
            received.dma = None;
        });
    }
}

impl<T: Instance> embedded_io::ErrorType for UartRx<'_, T> {
    type Error = Error;
}

impl<T: Instance> embedded_io_async::Read for UartRx<'_, T> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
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
}

impl<T: Instance> embedded_io::Read for UartRx<'_, T> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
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
}

impl<T: Instance> embedded_io_async::BufRead for UartRx<'_, T> {
    async fn fill_buf(&mut self) -> Result<&[u8], Self::Error> {
        self.wait().await;
        self.received().unwrap_or(Ok(&[]))
    }

    fn consume(&mut self, amt: usize) {
        self.remove(amt);
    }
}

impl<T: Instance> embedded_io::BufRead for UartRx<'_, T> {
    fn fill_buf(&mut self) -> Result<&[u8], Self::Error> {
        while !self.has_received() {
            self.poll_receiver();
        }
        self.received().unwrap_or(Ok(&[]))
    }

    fn consume(&mut self, amt: usize) {
        self.remove(amt);
    }
}

impl<T: Instance> embedded_io::ReadReady for UartRx<'_, T> {
    fn read_ready(&mut self) -> Result<bool, Self::Error> {
        Ok(self.has_received())
    }
}

impl_both_halves!(Uart);

impl<T: Instance> embedded_io_async::Write for Uart<'_, T> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        embedded_io_async::Write::write(&mut self.tx, buf).await
    }

    async fn flush(&mut self) -> Result<(), Self::Error> {
        embedded_io_async::Write::flush(&mut self.tx).await
    }
}

impl<T: Instance> embedded_io_async::Read for Uart<'_, T> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        embedded_io_async::Read::read(&mut self.rx, buf).await
    }
}

impl<T: Instance> embedded_io_async::BufRead for Uart<'_, T> {
    async fn fill_buf(&mut self) -> Result<&[u8], Self::Error> {
        embedded_io_async::BufRead::fill_buf(&mut self.rx).await
    }

    fn consume(&mut self, amt: usize) {
        self.rx.remove(amt);
    }
}

impl<T: Instance> embedded_io::BufRead for Uart<'_, T> {
    fn fill_buf(&mut self) -> Result<&[u8], Self::Error> {
        embedded_io::BufRead::fill_buf(&mut self.rx)
    }

    fn consume(&mut self, amt: usize) {
        self.rx.remove(amt);
    }
}
