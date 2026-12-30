//! Async UART driver

use super::{
    Baud, Config, CtsPin, Error, Instance, Receiver, RtsPin, RxPin, Transmitter, TxPin, enable,
    set_baud, set_config,
};
use crate::{
    SingleCycleRMW,
    dma::Channel,
    interrupt,
    pac::usart::regs::Ctrl,
    serial::{Rx, Tx, impl_async, on_rx_interrupt, on_tx_interrupt},
};
use core::marker::PhantomData;
use embassy_hal_internal::Peri;
use interrupt::typelevel::Interrupt as _;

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
        on_tx_interrupt::<T>();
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
        on_rx_interrupt::<T>();
    }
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
    io: Tx<'d, T>,
    transmitter: Transmitter<'d, T>,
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
        // SAFETY: this copy only sends the bytes
        let io = Tx::new(unsafe { peri.clone_unchecked() });
        let transmitter = Transmitter::new(peri, tx);
        T::TxInterrupt::unpend();
        // SAFETY: the interrupt is bound to `TxInterruptHandler` (checked by the `Binding`)
        unsafe { T::TxInterrupt::enable() };
        Self { io, transmitter }
    }

    /// Have the DMA send the bytes, so that the task wakes up less often
    ///
    /// The functions of [`embedded_io::Write`] and a `write` of less than 7 bytes don't use the DMA, since it would take longer to
    /// set it up.
    #[must_use]
    pub fn with_dma(mut self, channel: Channel<'d>) -> Self {
        self.io.set_dma(channel);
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
    io: Rx<'d, T>,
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
        // SAFETY: this copy only takes the bytes
        let io = Rx::new(unsafe { peri.clone_unchecked() }, rx_buffer);
        let receiver = Receiver::new(peri, rx, config);
        T::RxInterrupt::unpend();
        // SAFETY: the interrupt is bound to `RxInterruptHandler` (checked by the `Binding`)
        unsafe { T::RxInterrupt::enable() };
        Self { io, receiver }
    }

    /// Have the DMA receive the bytes, so that they also arrive at high rates, and while the interrupts are late
    ///
    /// The DMA fills 3/4 of the empty buffer, rounded down, without any help, and then the interrupt handler the rest, until the program
    /// has read half of it. The handler has to run before one more byte has arrived then, so at high rates, the buffer should be
    /// twice as large as what arrives until the program reads it. The driver only uses the first 8192 bytes of a larger one, and
    /// doesn't use the DMA if there are less than 4.
    ///
    /// Everything else stays the same, also the places of the errors, except if the DMA itself is too late for a byte. This can
    /// happen while a channel with a lower number [copies memory](Channel::memory_transfer) for longer than two bytes take,
    /// and above 1/8 of the UART's clock also while a channel with a higher number does. The place of [`Error::Overrun`] is
    /// only approximate then.
    ///
    /// On the EFM32GG11B, EFM32PG12B and EFM32JG12B, keep the prescaler of the peripheral clock at 1: according to the errata
    /// USART_E201, transfers over DMA can fail with a slower one. This never happened in the tests on an EFM32GG11B.
    #[must_use]
    pub fn with_dma(mut self, channel: Channel<'d>) -> Self {
        let regs = self.receiver.peri.regs();
        regs.ctrl().sc_set(RX_DMA_STOPS_ON_ERROR);
        self.io.set_dma(channel);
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
}

impl_async!(Instance: Uart, UartTx, UartRx);
