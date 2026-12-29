//! Async LEUART driver

use super::{
    Baud, Config, Error, Instance, Receiver, Regs, RxPin, Transmitter, TxPin, enable, modify_ctrl,
    set_baud, set_config,
};
use crate::{
    dma::Channel,
    interrupt,
    serial::{PortRegisters, Rx, Tx, impl_async, on_rx_interrupt, on_tx_interrupt},
};
use core::marker::PhantomData;
use embassy_hal_internal::Peri;
use interrupt::typelevel::Interrupt as _;

/// Interrupt handler, to be bound to the interrupt of the LEUART with [`crate::bind_interrupts!`]
///
/// ```rust,ignore
/// bind_interrupts!(struct Irqs {
///     LEUART0 => leuart::InterruptHandler<peripherals::LeUart0>;
/// });
/// ```
///
/// It moves the received bytes to the buffer of the driver, and has to run before one more byte has arrived. At 9600 baud, that's 1 ms.
/// With [`LeUartRx::with_dma`], it only runs when the program waits for a byte, after an error, and when the buffer is almost full.
pub struct InterruptHandler<T: Instance> {
    _phantom: PhantomData<T>,
}

impl<T: Instance> interrupt::typelevel::Handler<T::Interrupt> for InterruptHandler<T> {
    unsafe fn on_interrupt() {
        on_tx_interrupt::<T>();
        on_rx_interrupt::<T>();
    }
}

/// Let the DMA send bytes in EM2 (RM 17.3.10)
///
/// The errata LEUART_E201 of the EFM32PG1B and EFM32JG1B says that the transmitter should be off when the bit changes, since the DMA
/// could wake up once without need. That's harmless, while turning the transmitter off would cut off a byte.
pub(crate) fn start_tx_dma(regs: Regs) {
    if !regs.ctrl().read().txdmawu() {
        modify_ctrl(regs, |w| w.set_txdmawu(true));
    }
}

/// Have the interrupt handler call [`finish_tx_dma`] when the last byte leaves the TX buffer
pub(crate) fn stop_tx_dma(regs: Regs) {
    regs.enable(Regs::TX_READY);
}

/// Undo [`start_tx_dma`], or return `false` if that isn't possible yet
///
/// The right moment is when the last byte has just left the TX buffer. Until then, the chip can still enter EM2. After that, there is a
/// DMA request for the next byte, which keeps it in EM1 as long as the bit is set. If the bit changes at another time, such as shortly
/// before the end of the last byte, the high frequency clocks of the EFM32GG11B can keep on running in EM2 until the next transfer.
pub(crate) fn finish_tx_dma(regs: Regs) -> bool {
    if !regs.ctrl().read().txdmawu() {
        return true;
    }
    let is_ready = !regs.syncbusy().read().ctrl();
    if is_ready {
        regs.ctrl().modify(|w| w.set_txdmawu(false));
    }
    is_ready
}

/// Async LEUART
///
/// Use it with the traits of `embedded-io-async`, [`embedded_io_async::Read`] and [`embedded_io_async::Write`], or with the
/// blocking ones of [`embedded_io`], see the [module documentation](super).
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LeUart<'d, T: Instance> {
    tx: LeUartTx<'d, T>,
    rx: LeUartRx<'d, T>,
}

impl<'d, T: Instance> LeUart<'d, T> {
    /// New async LEUART
    ///
    /// The interrupt of the LEUART must be bound to [`InterruptHandler`] with [`crate::bind_interrupts!`]. It's enabled in the NVIC.
    ///
    /// `rx_buffer` has to be large enough for everything which arrives until the program reads it, and at least one byte. The
    /// driver uses it until it is dropped, so don't pass the driver to [`core::mem::forget`] unless the buffer is `'static`.
    ///
    /// The LEUART is clocked by the `LFBCLK`, whose source must not change afterwards. Dropping the driver disconnects the pins,
    /// without waiting for the bytes which are still being sent.
    pub fn new(
        peri: Peri<'d, T>,
        irq: impl interrupt::typelevel::Binding<T::Interrupt, InterruptHandler<T>> + 'd,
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
            tx: LeUartTx::new_enabled(tx_peri, irq, tx),
            rx: LeUartRx::new_enabled(peri, irq, rx, rx_buffer, config),
        }
    }

    /// Have the DMA move the bytes, instead of the CPU
    ///
    /// See [`LeUartTx::with_dma`] and [`LeUartRx::with_dma`]. The channels can have any numbers, but the lower one has the higher
    /// priority, so it's best for the receiver.
    ///
    /// ```rust,ignore
    /// let dma = Dma::init(p.Ldma, Irqs);
    /// let uart = LeUart::new(p.LeUart0, Irqs, p.PD10, p.PD11, &mut rx_buffer, baud, &Config::default())
    ///     .with_dma(dma.ch1, dma.ch0);
    /// ```
    ///
    /// Pass `dma.ch0.reborrow()` to get a channel back when the driver is dropped.
    #[must_use]
    pub fn with_dma(self, tx: Channel<'d>, rx: Channel<'d>) -> Self {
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
    pub fn split(self) -> (LeUartTx<'d, T>, LeUartRx<'d, T>) {
        (self.tx, self.rx)
    }

    /// Borrow the transmitter and the receiver
    pub fn split_ref(&mut self) -> (&mut LeUartTx<'d, T>, &mut LeUartRx<'d, T>) {
        (&mut self.tx, &mut self.rx)
    }
}

/// Transmitter of an async LEUART
///
/// Use it with the trait [`embedded_io_async::Write`], or with [`embedded_io::Write`], see the [module documentation](super).
///
/// `write` returns as soon as the hardware has taken the first byte. If it's cancelled, it hasn't sent anything. After a cancelled
/// `write_all`, it isn't known how much was sent. The task wakes up for every byte.
///
/// With [`LeUartTx::with_dma`], `write` returns when the hardware has taken all the bytes, or the first 2048 ones, and the task only
/// wakes up once. If it's cancelled, it has already sent some of them.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LeUartTx<'d, T: Instance> {
    io: Tx<'d, T>,
    transmitter: Transmitter<'d, T>,
}

impl<'d, T: Instance> LeUartTx<'d, T> {
    /// New async LEUART which only sends. See [`LeUart::new`]
    pub fn new(
        peri: Peri<'d, T>,
        irq: impl interrupt::typelevel::Binding<T::Interrupt, InterruptHandler<T>> + 'd,
        tx: Peri<'d, impl TxPin<T>>,
        baud: Baud,
        config: &Config,
    ) -> Self {
        enable(&peri, baud, config);
        Self::new_enabled(peri, irq, tx)
    }

    fn new_enabled(
        peri: Peri<'d, T>,
        _irq: impl interrupt::typelevel::Binding<T::Interrupt, InterruptHandler<T>> + 'd,
        tx: Peri<'d, impl TxPin<T>>,
    ) -> Self {
        // SAFETY: this copy only sends the bytes
        let io = Tx::new(unsafe { peri.clone_unchecked() });
        let transmitter = Transmitter::new(peri, tx);
        // SAFETY: the interrupt is bound to `InterruptHandler` (checked by the `Binding`)
        unsafe { T::Interrupt::enable() };
        Self { io, transmitter }
    }

    /// Have the DMA send the bytes, also in EM2, so that the CPU wakes up less often
    ///
    /// The functions of [`embedded_io::Write`] and a `write` of less than 7 bytes don't use the DMA, since it would take longer to
    /// set it up.
    #[must_use]
    pub fn with_dma(mut self, channel: Channel<'d>) -> Self {
        self.io.set_dma(channel);
        self.transmitter.uses_dma = true;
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
}

/// Receiver of an async LEUART
///
/// Use it with the traits [`embedded_io_async::Read`] and [`embedded_io_async::BufRead`], or with the ones of [`embedded_io`], see
/// the [module documentation](super).
///
/// A cancelled `read` loses nothing: the bytes stay in the buffer. Reception stops when the buffer is full, and an [`Error::Overrun`]
/// then follows the bytes of the buffer. The same happens after a second error, until the program has read the first one. Several
/// errors without a byte in between only count as the first one.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LeUartRx<'d, T: Instance> {
    io: Rx<'d, T>,
    receiver: Receiver<'d, T>,
}

impl<'d, T: Instance> LeUartRx<'d, T> {
    /// New async LEUART which only receives. See [`LeUart::new`]
    pub fn new(
        peri: Peri<'d, T>,
        irq: impl interrupt::typelevel::Binding<T::Interrupt, InterruptHandler<T>> + 'd,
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
        _irq: impl interrupt::typelevel::Binding<T::Interrupt, InterruptHandler<T>> + 'd,
        rx: Peri<'d, impl RxPin<T>>,
        rx_buffer: &'d mut [u8],
        config: &Config,
    ) -> Self {
        // SAFETY: this copy only takes the bytes
        let io = Rx::new(unsafe { peri.clone_unchecked() }, rx_buffer);
        let receiver = Receiver::new(peri, rx, config);
        // SAFETY: the interrupt is bound to `InterruptHandler` (checked by the `Binding`)
        unsafe { T::Interrupt::enable() };
        Self { io, receiver }
    }

    /// Have the DMA receive the bytes, also in EM2, so that the CPU can sleep meanwhile
    ///
    /// The DMA fills 3/4 of the empty buffer, rounded down, without any help, and then the interrupt handler the rest, until the program
    /// has read half of it. The driver only uses the first 8192 bytes of a larger buffer, and doesn't use the DMA if there are less
    /// than 4.
    ///
    /// Everything else stays the same, also the places of the errors. The receiver is off for about 0.5 ms meanwhile, so a byte which
    /// arrives at this moment gets lost.
    ///
    /// A byte which the DMA can't take keeps its request (RM 17.3.10), which can keep the chip out of EM2 until the program
    /// reads: while the buffer is full, or while a second error waits behind one which wasn't read yet.
    #[must_use]
    pub fn with_dma(mut self, channel: Channel<'d>) -> Self {
        self.receiver.turn_off(true);
        self.io.set_dma(channel);
        self.receiver.turn_on();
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
}

impl<T: Instance> Drop for LeUartRx<'_, T> {
    fn drop(&mut self) {
        // Before `Rx` stops the DMA channel
        self.receiver.turn_off(false);
    }
}

impl_async!(Instance: LeUart, LeUartTx, LeUartRx);
