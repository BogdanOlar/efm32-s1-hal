//! Universal Asynchronous Receiver/Transmitter (UART)
//!
//! | Driver           | Its two halves                            | `embedded-io` traits | Needs                                                                 |
//! |------------------|-------------------------------------------|----------------------|-----------------------------------------------------------------------|
//! | [`UartBlocking`] | [`UartTxBlocking`] and [`UartRxBlocking`] | blocking             |                                                                       |
//! | `Uart`           | `UartTx` and `UartRx`                     | blocking and async   | the interrupts of the USART, and one of the `efemb-timdrv-*` features |
//!
//! They work with every USART, and with the UARTs of the EFM32GG11B and EFM32GG12B. Create one of the halves if the other direction
//! isn't needed, or get both from `split`, for example for two tasks.
//!
//! ```rust,ignore
//! use embedded_io_async::{Read, Write};
//!
//! bind_interrupts!(struct Irqs {
//!     USART0_TX => uart::TxInterruptHandler<peripherals::Usart0>;
//!     USART0_RX => uart::RxInterruptHandler<peripherals::Usart0>;
//! });
//!
//! let baud = Baud::new(&clocks, 115_200)?;
//! let mut rx_buffer = [0; 256];
//! // TX comes first, then RX
//! let mut uart = Uart::new(p.Usart0, Irqs, p.PA0, p.PA1, &mut rx_buffer, baud, &Config::default());
//!
//! uart.write_all(b"hello").await?;
//! let mut bytes = [0; 32];
//! let count = uart.read(&mut bytes).await?;
//! ```
//!
//! # Receiving
//!
//! `read` waits for at least one byte, and returns what has arrived.
//!
//! The hardware only has space for two bytes, and the one which it's receiving. The interrupt handler of `UartRx` moves them to
//! its buffer, so nothing gets lost while the program does something else, or if a `read` is cancelled. To find the end of a
//! message without a fixed length, wait for a pause:
//!
//! ```rust,ignore
//! while let Ok(count) = with_timeout(Duration::from_millis(2), rx.read(&mut bytes)).await {
//!     // More bytes of the same message
//! }
//! ```
//!
//! [`UartRxBlocking`] has no buffer: the program has to be in `read` when the bytes arrive.
//!
//! # DMA
//!
//! Without the DMA, the CPU has to do something for each byte, which limits the rate: the interrupt handler must run before two more
//! bytes have arrived. The DMA has no such limit, and `Uart` can use it for both directions:
//!
//! ```rust,ignore
//! // Also bind `LDMA => dma::InterruptHandler`
//! let dma = Dma::init(p.Ldma, Irqs);
//! // TX comes first, then RX
//! let mut uart = uart.with_dma(dma.ch1, dma.ch0);
//! ```
//!
//! The task only wakes up once for each `write`. While it waits in `read`, each byte still wakes it up. To let the CPU sleep
//! longer, wait before the next `read`. The DMA fills the buffer meanwhile:
//!
//! ```rust,ignore
//! loop {
//!     Timer::after_millis(5).await;
//!     let count = uart.read(&mut bytes).await?;
//! }
//! ```
//!
//! # Errors
//!
//! An [`Error`] comes in the right place: `read` first returns all the bytes from before it. The receiver continues after an error
//! without any help. Sending never fails.
//!
//! # Flow control
//!
//! With `with_rts`, the receiver tells the other device to wait when its buffer is full, and with `with_cts` the transmitter
//! waits for the other device. `with_flow_control` sets up both. RTS is an output, to be connected to the CTS of the other device.
//! Both are active low.
//!
//! # Sleep modes
//!
//! A receiver needs the high frequency clocks all the time, so the chip never enters EM2 or EM3 while one exists. A transmitter only
//! keeps it in EM1 while it sends. After `write` of [`UartTxBlocking`], this lasts until `flush`. See [`crate::emu`].

#[cfg(feature = "_efemb")]
mod efemb;

pub use super::{Instance, RxPin, TxPin};
pub use crate::serial::{BaudError, Error, Parity};
#[cfg(feature = "_efemb")]
pub use efemb::{RxInterruptHandler, TxInterruptHandler, Uart, UartRx, UartTx};

use crate::{
    SingleCycleRMW,
    cmu::{Clocks, PeripheralClock},
    emu::{HfGuard, HfUser},
    gpio::{Drive, Flex, Pin, Pull},
    pac::usart::{
        Usart,
        regs::{Ien, Routeloc0, Routeloc1, Routepen},
        vals::{self, Ctsloc, Databits, Ovs, Rtsloc, Rxloc, Txloc},
    },
    serial::{Frame, PortRegisters, RxBlocking, TxBlocking, div_round, impl_blocking},
    usart,
};
use embassy_hal_internal::Peri;

/// Baud rate of a UART, which its clock can reach
///
/// ```rust,ignore
/// let baud = Baud::new(&clocks, 115_200)?;
/// ```
///
/// It's only right for the [`Clocks`] with which it was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Baud {
    /// Samples per bit
    oversampling: u8,
    /// Clock cycles per sample, in 1/32
    divider: u32,
    rate: u32,
}

impl Baud {
    /// Shortest sample: one clock cycle
    const DIVIDER_MIN: u32 = 32;
    /// `DIV` in `USARTn_CLKDIV` has 20 bits
    const DIVIDER_MAX: u32 = Self::DIVIDER_MIN + 0xF_FFFF;

    /// Baud rate in bits per second
    ///
    /// Fails if the frequency of the UART's clock, [`Clocks::hf_per_clk`], doesn't allow it: the highest rate is a quarter of it,
    /// and the lowest one about 1/524288. With the default clock of 19 MHz, this is from 37 to 4750000.
    ///
    /// The rate gets rounded to what the clock divider can do, see [`Baud::rate`]. The difference is less than 1.6 %, and less
    /// than 0.1 % if the clock is more than 256 times as fast as the rate.
    ///
    /// The accuracy also depends on the source of the clock: the internal oscillator can be off by 2.5 %. That works if the
    /// other device is accurate, since a UART can tolerate about 4 % in total. A crystal is better.
    pub fn new(clocks: &Clocks, rate: u32) -> Result<Self, BaudError> {
        let clock = clocks.hf_per_clk();
        if rate == 0 {
            return Err(BaudError);
        }

        // The more samples, the better the receiver finds the middle of each bit
        let oversampling = [16, 8, 6, 4]
            .into_iter()
            .find(|&samples| u64::from(rate) * samples <= u64::from(clock))
            .ok_or(BaudError)?;
        // RM 16.3.2.3
        let cycles = u64::from(clock) * u64::from(Self::DIVIDER_MIN);
        let divider = div_round(cycles, oversampling * u64::from(rate));
        if divider > u64::from(Self::DIVIDER_MAX) {
            return Err(BaudError);
        }

        Ok(Self {
            oversampling: oversampling as u8,
            divider: divider as u32,
            rate: div_round(cycles, oversampling * divider) as u32,
        })
    }

    /// The real rate, after rounding
    pub fn rate(self) -> u32 {
        self.rate
    }
}

/// Number of data bits in each byte
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DataBits {
    /// 7 data bits: the highest bit of each byte isn't sent, and is received as 0
    Seven,
    /// 8 data bits
    #[default]
    Eight,
}

/// Shortest pause after each byte which the transmitter makes. The receiver always accepts one bit
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum StopBits {
    /// 1 bit
    #[default]
    One,
    /// 1.5 bits
    OneAndAHalf,
    /// 2 bits
    Two,
}

/// Configuration of the UART drivers, besides the [`Baud`]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Config {
    data_bits: DataBits,
    parity: Parity,
    stop_bits: StopBits,
    pull_up: bool,
    loopback: bool,
}

impl Config {
    /// Set the number of data bits, by default 8. The parity bit isn't one of them
    #[must_use]
    pub fn with_data_bits(mut self, data_bits: DataBits) -> Self {
        self.data_bits = data_bits;
        self
    }

    /// Set the parity, by default none
    #[must_use]
    pub fn with_parity(mut self, parity: Parity) -> Self {
        self.parity = parity;
        self
    }

    /// Set the number of stop bits, by default one
    #[must_use]
    pub fn with_stop_bits(mut self, stop_bits: StopBits) -> Self {
        self.stop_bits = stop_bits;
        self
    }

    /// Enable or disable the pull-up resistor of the RX pin, by default disabled
    ///
    /// The receiver sees random bytes and errors while nothing is connected to the pin, unless it has a pull-up resistor.
    #[must_use]
    pub fn with_pull_up(mut self, enabled: bool) -> Self {
        self.pull_up = enabled;
        self
    }

    /// Enable or disable the loopback mode, by default disabled
    ///
    /// The receiver then listens to the TX pin instead of the RX pin, so it receives what the transmitter sends.
    #[must_use]
    pub fn with_loopback(mut self, enabled: bool) -> Self {
        self.loopback = enabled;
        self
    }

    fn pull(&self) -> Pull {
        match self.pull_up {
            true => Pull::Up,
            false => Pull::None,
        }
    }
}

/// Pins which can be used as the RTS output of the USART `T`
///
/// See the alternate functions `US0_RTS`, etc. in the datasheet.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as the RTS pin of `{T}`",
    label = "this pin can't be routed to the RTS signal of the USART"
)]
pub trait RtsPin<T: Instance>: Pin {
    /// `USARTn_ROUTELOC1` value which selects this pin
    fn loc(&self) -> u8;
}

/// Pins which can be used as the CTS input of the USART `T`
///
/// See the alternate functions `US0_CTS`, etc. in the datasheet.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as the CTS pin of `{T}`",
    label = "this pin can't be routed to the CTS signal of the USART"
)]
pub trait CtsPin<T: Instance>: Pin {
    /// `USARTn_ROUTELOC1` value which selects this pin
    fn loc(&self) -> u8;
}

/// Turn the UART on, without its transmitter and receiver
fn enable<T: Instance>(peri: &Peri<'_, T>, baud: Baud, config: &Config) {
    usart::enable(peri);
    set_baud(peri, baud);
    set_config(peri, config);
}

/// Both halves of the UART use these registers, hence the critical section
fn set_baud<T: Instance>(peri: &Peri<'_, T>, baud: Baud) {
    let regs = peri.regs();
    critical_section::with(|_| {
        regs.ctrl().modify(|w| {
            w.set_ovs(match baud.oversampling {
                16 => Ovs::X16,
                8 => Ovs::X8,
                6 => Ovs::X6,
                _ => Ovs::X4,
            })
        });
        regs.clkdiv()
            .write(|w| w.set_div(baud.divider - Baud::DIVIDER_MIN));
    });
}

/// Both halves of the UART use these registers, hence the critical section
fn set_config<T: Instance>(peri: &Peri<'_, T>, config: &Config) {
    let regs = peri.regs();
    critical_section::with(|_| {
        regs.ctrl().modify(|w| w.set_loopbk(config.loopback));
        regs.frame().write(|w| {
            w.set_databits(match config.data_bits {
                DataBits::Seven => Databits::Seven,
                DataBits::Eight => Databits::Eight,
            });
            w.set_parity(match config.parity {
                Parity::None => vals::Parity::None,
                Parity::Even => vals::Parity::Even,
                Parity::Odd => vals::Parity::Odd,
            });
            w.set_stopbits(match config.stop_bits {
                StopBits::One => vals::Stopbits::One,
                StopBits::OneAndAHalf => vals::Stopbits::Oneandahalf,
                StopBits::Two => vals::Stopbits::Two,
            });
        });
    });
}

/// Turn the UART off if none of its halves is left
fn disable_if_unused<T: Instance>(peri: &Peri<'_, T>) {
    critical_section::with(|_| {
        let status = peri.regs().status().read();
        if !status.txens() && !status.rxens() {
            usart::reset(peri);
            PeripheralClock::Usart(T::INDEX).disable();
        }
    });
}

/// What the transmitters have in common
///
/// It only changes the bits of the transmitter in the registers which it shares with the receiver, atomically.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
struct Transmitter<'d, T: Instance> {
    peri: Peri<'d, T>,
    tx: Flex<'d>,
    cts: Option<Flex<'d>>,
}

impl<'d, T: Instance> Transmitter<'d, T> {
    /// The UART must be enabled
    fn new(peri: Peri<'d, T>, tx: Peri<'d, impl TxPin<T>>) -> Self {
        let regs = peri.regs();
        let mut loc = Routeloc0::default();
        loc.set_txloc(Txloc::from_bits(tx.loc()));
        let mut pen = Routepen::default();
        pen.set_txpen(true);

        // The line is high between the bytes, also until the USART controls it
        let mut tx = Flex::new(tx);
        tx.set_high();
        tx.set_as_output(Drive::Primary);
        regs.cmd().write(|w| w.set_txen(true));
        regs.routeloc0().sc_set(loc.0);
        regs.routepen().sc_set(pen.0);

        Self {
            peri,
            tx,
            cts: None,
        }
    }

    fn set_cts(&mut self, cts: Peri<'d, impl CtsPin<T>>) {
        let regs = self.peri.regs();
        let mut loc = Routeloc1::default();
        loc.set_ctsloc(Ctsloc::from_bits(cts.loc()));
        let mut pen = Routepen::default();
        pen.set_ctspen(true);

        self.cts
            .insert(Flex::new(cts))
            .set_as_input(Pull::None, false);
        // In case it already had another pin
        regs.routeloc1().sc_clear(CTSLOC_MASK);
        regs.routeloc1().sc_set(loc.0);
        regs.routepen().sc_set(pen.0);
        // Only the transmitter uses this register
        regs.ctrlx().modify(|w| w.set_ctsen(true));
    }
}

impl<T: Instance> Drop for Transmitter<'_, T> {
    fn drop(&mut self) {
        // While the USART still controls the pin, so that it doesn't glitch
        self.tx.set_as_disconnected();
        if let Some(cts) = &mut self.cts {
            cts.set_as_disconnected();
        }

        let regs = self.peri.regs();
        regs.cmd().write(|w| {
            w.set_txdis(true);
            w.set_cleartx(true);
        });
        let mut pen = Routepen::default();
        pen.set_txpen(true);
        pen.set_ctspen(true);
        regs.routepen().sc_clear(pen.0);
        regs.routeloc0().sc_clear(TXLOC_MASK);
        regs.routeloc1().sc_clear(CTSLOC_MASK);
        regs.ctrlx().write(|_| {});
        disable_if_unused(&self.peri);
        T::stop_sending();
    }
}

/// `TXLOC` in `USARTn_ROUTELOC0`
const TXLOC_MASK: u32 = 0x3F << 8;
/// `RXLOC` in `USARTn_ROUTELOC0`
const RXLOC_MASK: u32 = 0x3F;
/// `CTSLOC` in `USARTn_ROUTELOC1`
const CTSLOC_MASK: u32 = 0x3F;
/// `RTSLOC` in `USARTn_ROUTELOC1`
const RTSLOC_MASK: u32 = 0x3F << 8;

/// What the receivers have in common
///
/// It only changes the bits of the receiver in the registers which it shares with the transmitter, atomically.
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
struct Receiver<'d, T: Instance> {
    peri: Peri<'d, T>,
    rx: Flex<'d>,
    rts: Option<Flex<'d>>,
    /// A byte can arrive at any time, and the USART doesn't notice it without its clock
    _guard: HfGuard,
}

impl<'d, T: Instance> Receiver<'d, T> {
    /// The UART must be enabled
    fn new(peri: Peri<'d, T>, rx: Peri<'d, impl RxPin<T>>, config: &Config) -> Self {
        let regs = peri.regs();
        let mut loc = Routeloc0::default();
        loc.set_rxloc(Rxloc::from_bits(rx.loc()));
        let mut pen = Routepen::default();
        pen.set_rxpen(true);

        let mut rx = Flex::new(rx);
        rx.set_as_input(config.pull(), false);
        regs.routeloc0().sc_set(loc.0);
        regs.routepen().sc_set(pen.0);
        regs.cmd().write(|w| w.set_rxen(true));

        Self {
            peri,
            rx,
            rts: None,
            _guard: HfGuard::new(HfUser::UartRx(T::INDEX)),
        }
    }

    fn set_rts(&mut self, rts: Peri<'d, impl RtsPin<T>>) {
        let regs = self.peri.regs();
        let mut loc = Routeloc1::default();
        loc.set_rtsloc(Rtsloc::from_bits(rts.loc()));
        let mut pen = Routepen::default();
        pen.set_rtspen(true);

        let mut rts = Flex::new(rts);
        // The other device has to wait until the USART controls the pin
        rts.set_high();
        rts.set_as_output(Drive::Primary);
        self.rts = Some(rts);
        // In case it already had another pin
        regs.routeloc1().sc_clear(RTSLOC_MASK);
        regs.routeloc1().sc_set(loc.0);
        regs.routepen().sc_set(pen.0);
    }

    fn set_config(&mut self, config: &Config) {
        self.rx.set_as_input(config.pull(), false);
        set_config(&self.peri, config);
    }
}

impl<T: Instance> Drop for Receiver<'_, T> {
    fn drop(&mut self) {
        // While the USART still controls RTS, so that it doesn't glitch
        self.rx.set_as_disconnected();
        if let Some(rts) = &mut self.rts {
            rts.set_as_disconnected();
        }

        let regs = self.peri.regs();
        regs.cmd().write(|w| {
            w.set_rxdis(true);
            w.set_clearrx(true);
        });
        let mut pen = Routepen::default();
        pen.set_rxpen(true);
        pen.set_rtspen(true);
        regs.routepen().sc_clear(pen.0);
        regs.routeloc0().sc_clear(RXLOC_MASK);
        regs.routeloc1().sc_clear(RTSLOC_MASK);
        disable_if_unused(&self.peri);
    }
}

impl PortRegisters for Usart {
    const CAPACITY: usize = 2;

    const TX_READY: u32 = {
        let mut ien = Ien(0);
        ien.set_txbl(true);
        ien.0
    };
    const TX_COMPLETE: u32 = {
        let mut ien = Ien(0);
        ien.set_txc(true);
        ien.0
    };
    const RX_READY: u32 = {
        let mut ien = Ien(0);
        ien.set_rxdatav(true);
        ien.0
    };
    const RX_FULL: u32 = {
        let mut ien = Ien(0);
        ien.set_rxfull(true);
        ien.0
    };
    const RX_OVERRUN: u32 = {
        let mut ien = Ien(0);
        ien.set_rxof(true);
        ien.0
    };
    const RX_ERRORS: u32 = {
        let mut ien = Ien(0);
        ien.set_perr(true);
        ien.set_ferr(true);
        ien.0
    };

    #[inline]
    fn enabled(self) -> u32 {
        self.ien().read().0
    }

    #[inline]
    fn enable(self, events: u32) {
        self.ien().sc_set(events);
    }

    #[inline]
    fn disable(self, events: u32) {
        self.ien().sc_clear(events);
    }

    #[inline]
    fn flags(self) -> u32 {
        self.if_().read().0
    }

    #[inline]
    fn clear_flags(self, flags: u32) {
        self.ifc().write(|w| w.0 = flags);
    }

    #[inline]
    fn is_tx_ready(self) -> bool {
        self.status().read().txbl()
    }

    #[inline]
    fn is_tx_complete(self) -> bool {
        self.status().read().txc()
    }

    #[inline]
    fn write(self, byte: u8) {
        self.txdata().write(|w| w.set_txdata(byte));
    }

    #[inline]
    fn is_rx_ready(self) -> bool {
        self.status().read().rxdatav()
    }

    #[inline]
    fn is_rx_full(self) -> bool {
        self.status().read().rxfull()
    }

    #[inline]
    fn read(self) -> Frame {
        let frame = self.rxdatax().read();
        Frame {
            byte: frame.rxdata() as u8,
            has_parity_error: frame.perr(),
            has_framing_error: frame.ferr(),
        }
    }

    #[inline]
    fn has_error(self) -> bool {
        let next = self.rxdataxp().read();
        next.perrp() || next.ferrp()
    }

    fn clear_rx(self) {
        self.cmd().write(|w| w.set_clearrx(true));
    }

    fn tx_address(self) -> usize {
        self.txdata().as_ptr().addr()
    }

    fn rx_address(self) -> usize {
        self.rxdata().as_ptr().addr()
    }
}

/// Blocking UART
///
/// Use it with the traits [`embedded_io::Read`] and [`embedded_io::Write`], see the [module documentation](self).
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct UartBlocking<'d, T: Instance> {
    tx: UartTxBlocking<'d, T>,
    rx: UartRxBlocking<'d, T>,
}

impl<'d, T: Instance> UartBlocking<'d, T> {
    /// New blocking UART
    ///
    /// The UART is clocked by the `HFPERCLK`, whose frequency must not change afterwards. Dropping the driver disconnects the
    /// pins, without waiting for the bytes which are still being sent.
    pub fn new(
        peri: Peri<'d, T>,
        tx: Peri<'d, impl TxPin<T>>,
        rx: Peri<'d, impl RxPin<T>>,
        baud: Baud,
        config: &Config,
    ) -> Self {
        enable(&peri, baud, config);
        // SAFETY: each half only changes its own bits
        let tx_peri = unsafe { peri.clone_unchecked() };
        Self {
            tx: UartTxBlocking::new_enabled(tx_peri, tx),
            rx: UartRxBlocking::new_enabled(peri, rx, config),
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

    /// Change the baud rate. Flush the transmitter first
    pub fn set_baud(&mut self, baud: Baud) {
        self.rx.set_baud(baud);
    }

    /// Change the configuration. Flush the transmitter first
    pub fn set_config(&mut self, config: &Config) {
        self.rx.set_config(config);
    }

    /// Split the driver into its transmitter and its receiver
    pub fn split(self) -> (UartTxBlocking<'d, T>, UartRxBlocking<'d, T>) {
        (self.tx, self.rx)
    }

    /// Borrow the transmitter and the receiver
    pub fn split_ref(&mut self) -> (&mut UartTxBlocking<'d, T>, &mut UartRxBlocking<'d, T>) {
        (&mut self.tx, &mut self.rx)
    }
}

/// Transmitter of a blocking UART
///
/// Use it with the trait [`embedded_io::Write`], see the [module documentation](self).
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct UartTxBlocking<'d, T: Instance> {
    io: TxBlocking<'d, T>,
    transmitter: Transmitter<'d, T>,
}

impl<'d, T: Instance> UartTxBlocking<'d, T> {
    /// New blocking UART which only sends. See [`UartBlocking::new`]
    pub fn new(
        peri: Peri<'d, T>,
        tx: Peri<'d, impl TxPin<T>>,
        baud: Baud,
        config: &Config,
    ) -> Self {
        enable(&peri, baud, config);
        Self::new_enabled(peri, tx)
    }

    fn new_enabled(peri: Peri<'d, T>, tx: Peri<'d, impl TxPin<T>>) -> Self {
        // SAFETY: this copy only sends the bytes
        let io = TxBlocking::new(unsafe { peri.clone_unchecked() });
        Self {
            io,
            transmitter: Transmitter::new(peri, tx),
        }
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

/// Receiver of a blocking UART
///
/// Use it with the trait [`embedded_io::Read`], see the [module documentation](self).
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct UartRxBlocking<'d, T: Instance> {
    io: RxBlocking<'d, T>,
    receiver: Receiver<'d, T>,
}

impl<'d, T: Instance> UartRxBlocking<'d, T> {
    /// New blocking UART which only receives. See [`UartBlocking::new`]
    pub fn new(
        peri: Peri<'d, T>,
        rx: Peri<'d, impl RxPin<T>>,
        baud: Baud,
        config: &Config,
    ) -> Self {
        enable(&peri, baud, config);
        Self::new_enabled(peri, rx, config)
    }

    fn new_enabled(peri: Peri<'d, T>, rx: Peri<'d, impl RxPin<T>>, config: &Config) -> Self {
        // SAFETY: this copy only takes the bytes
        let io = RxBlocking::new(unsafe { peri.clone_unchecked() });
        Self {
            io,
            receiver: Receiver::new(peri, rx, config),
        }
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

impl_blocking!(Instance: UartBlocking, UartTxBlocking, UartRxBlocking);

#[cfg(test)]
mod tests {
    use super::*;

    /// Difference between the rate and the one which was asked for, in 1/1000 of a percent
    fn error(baud: Baud, rate: u32) -> u64 {
        u64::from(baud.rate().abs_diff(rate)) * 100_000 / u64::from(rate)
    }

    #[test]
    fn baud_at_19_mhz() {
        let clocks = Clocks::for_test(19_000_000, None);

        let baud = Baud::new(&clocks, 115_200).unwrap();
        assert_eq!(baud.oversampling, 16);
        // 19 MHz / (16 * 330 / 32)
        assert_eq!(baud.divider, 330);
        assert_eq!(baud.rate(), 115_152);

        // The limits which the documentation names
        assert_eq!(Baud::new(&clocks, 0), Err(BaudError));
        assert_eq!(Baud::new(&clocks, 36), Err(BaudError));
        assert_eq!(Baud::new(&clocks, 37).unwrap().rate(), 37);
        assert_eq!(Baud::new(&clocks, 4_750_000).unwrap().rate(), 4_750_000);
        assert_eq!(Baud::new(&clocks, 4_750_001), Err(BaudError));
    }

    /// The fewer samples a bit has, the higher the rate can be
    #[test]
    fn baud_oversampling() {
        let clocks = Clocks::for_test(40_000_000, None);
        for (rate, oversampling) in [
            (2_500_000, 16),
            (2_500_001, 8),
            (5_000_000, 8),
            (5_000_001, 6),
            (6_666_666, 6),
            (6_666_667, 4),
            (10_000_000, 4),
        ] {
            assert_eq!(Baud::new(&clocks, rate).unwrap().oversampling, oversampling);
        }
    }

    #[test]
    fn baud_accuracy() {
        for clock in [1_000_000, 19_000_000, 40_000_000, 50_000_000, 72_000_000] {
            let clocks = Clocks::for_test(clock, None);
            let mut rate = 300;
            while rate <= clock / 4 {
                let baud = Baud::new(&clocks, rate).unwrap();
                assert!((Baud::DIVIDER_MIN..=Baud::DIVIDER_MAX).contains(&baud.divider));
                assert!(error(baud, rate) < 1_600, "{rate} baud at {clock} Hz");
                if clock / rate > 256 {
                    assert!(error(baud, rate) < 100, "{rate} baud at {clock} Hz");
                }
                rate += rate / 23 + 1;
            }
        }
    }
}
