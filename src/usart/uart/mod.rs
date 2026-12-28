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
mod dma;
#[cfg(feature = "_efemb")]
mod efemb;

pub use super::{Instance, RxPin, TxPin};
#[cfg(feature = "_efemb")]
pub use efemb::{RxInterruptHandler, TxInterruptHandler, Uart, UartRx, UartTx};

use crate::{
    SingleCycleRMW,
    cmu::{Clocks, PeripheralClock},
    emu::{HfUser, WakeGuard},
    gpio::{Drive, Flex, Pin, Pull},
    pac::usart::{
        Usart,
        regs::{Routeloc0, Routeloc1, Routepen},
        vals::{self, Ctsloc, Databits, Ovs, Rtsloc, Rxloc, Txloc},
    },
    usart,
};
use embassy_hal_internal::Peri;
use embedded_io::{ErrorKind, ErrorType, Read, ReadReady, Write, WriteReady};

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

/// The clock of the UART can't reach the baud rate, see [`Baud::new`]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BaudError;

impl core::fmt::Display for BaudError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("the clock can't reach the baud rate")
    }
}

impl core::error::Error for BaudError {}

/// Division, rounded to the nearest number
fn div_round(dividend: u64, divisor: u64) -> u64 {
    (dividend + divisor / 2) / divisor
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

/// Bit after the data bits which reveals some transmission errors
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Parity {
    /// No parity bit
    #[default]
    None,
    /// The number of ones is even, including the parity bit
    Even,
    /// The number of ones is odd, including the parity bit
    Odd,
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
    pub fn with_data_bits(mut self, data_bits: DataBits) -> Self {
        self.data_bits = data_bits;
        self
    }

    /// Set the parity, by default none
    pub fn with_parity(mut self, parity: Parity) -> Self {
        self.parity = parity;
        self
    }

    /// Set the number of stop bits, by default one
    pub fn with_stop_bits(mut self, stop_bits: StopBits) -> Self {
        self.stop_bits = stop_bits;
        self
    }

    /// Enable or disable the pull-up resistor of the RX pin, by default disabled
    ///
    /// The receiver sees random bytes and errors while nothing is connected to the pin, unless it has a pull-up resistor.
    pub fn with_pull_up(mut self, enabled: bool) -> Self {
        self.pull_up = enabled;
        self
    }

    /// Enable or disable the loopback mode, by default disabled
    ///
    /// The receiver then listens to the TX pin instead of the RX pin, so it receives what the transmitter sends.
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

/// Errors of the receiver
///
/// The byte which had the error is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error {
    /// At least one byte got lost, since the program, the interrupt handler or the DMA didn't take the earlier ones in time
    Overrun,
    /// The parity bit was wrong
    Parity,
    /// The stop bit was missing. The other device may have another baud rate or number of bits
    Framing,
    /// The line was low during a whole byte and its stop bit: the other device has sent a break, or is off
    Break,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Overrun => "receiver overrun",
            Self::Parity => "parity error",
            Self::Framing => "framing error",
            Self::Break => "break condition",
        })
    }
}

impl core::error::Error for Error {}

impl embedded_io::Error for Error {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Parity | Self::Framing => ErrorKind::InvalidData,
            Self::Overrun | Self::Break => ErrorKind::Other,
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
    /// Number of bytes which fit in the TX buffer, without the shift register (RM 16.3.2.6)
    const CAPACITY: usize = 2;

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

    /// Whether the TX buffer is empty
    fn is_ready(&self) -> bool {
        self.peri.regs().status().read().txbl()
    }

    /// Send the first bytes, at least one, and return how many. The TX buffer must be empty.
    fn send(&mut self, bytes: &[u8]) -> usize {
        HfUser::Usart(T::INDEX).start();
        let count = bytes.len().min(Self::CAPACITY);
        for &byte in &bytes[..count] {
            self.peri.regs().txdata().write(|w| w.set_txdata(byte));
        }
        count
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
        HfUser::Usart(T::INDEX).stop();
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
    _guard: WakeGuard,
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
            _guard: WakeGuard::new(),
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

/// What the receiver has got next
enum Next {
    Byte(u8),
    Error(Error),
    /// The next one is an error, which can't be taken yet
    Blocked,
    Nothing,
}

/// Takes the bytes and the errors from the receiver, in the right order
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
struct Reception {
    /// A byte got lost after the last one which was taken
    overrun: bool,
    /// A byte got lost after the next one
    overrun_after_next: bool,
}

impl Reception {
    const fn new() -> Self {
        Self {
            overrun: false,
            overrun_after_next: false,
        }
    }

    /// Take the next byte, or the next error if `take_error` is set
    fn next(&mut self, regs: Usart, take_error: bool) -> Next {
        if self.overrun {
            if !take_error {
                return Next::Blocked;
            }
            self.overrun = false;
            return Next::Error(Error::Overrun);
        }
        if !regs.status().read().rxdatav() {
            return Next::Nothing;
        }
        if !take_error {
            let next = regs.rxdataxp().read();
            if next.perrp() || next.ferrp() {
                return Next::Blocked;
            }
        }
        let frame = regs.rxdatax().read();

        // The receiver overwrites the byte in its shift register if the buffer is full (RM 16.3.2.8). At that moment, the buffer had
        // the byte which was just taken, and another one, so the lost byte came after that one.
        self.overrun = self.overrun_after_next;
        self.overrun_after_next = regs.if_().read().rxof();
        if self.overrun_after_next {
            regs.ifc().write(|w| w.set_rxof(true));
        }

        let byte = frame.rxdata() as u8;
        if frame.ferr() && byte == 0 {
            Next::Error(Error::Break)
        } else if frame.ferr() {
            Next::Error(Error::Framing)
        } else if frame.perr() {
            Next::Error(Error::Parity)
        } else {
            Next::Byte(byte)
        }
    }

    /// Whether there is a byte or an error
    fn is_ready(&self, regs: Usart) -> bool {
        self.overrun || regs.status().read().rxdatav()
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
            tx: UartTxBlocking {
                transmitter: Transmitter::new(tx_peri, tx),
                is_sending: false,
            },
            rx: UartRxBlocking {
                receiver: Receiver::new(peri, rx, config),
                reception: Reception::new(),
            },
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
    transmitter: Transmitter<'d, T>,
    /// There was a `write` after the last `flush`
    is_sending: bool,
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
        Self {
            transmitter: Transmitter::new(peri, tx),
            is_sending: false,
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
    receiver: Receiver<'d, T>,
    reception: Reception,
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
        Self {
            receiver: Receiver::new(peri, rx, config),
            reception: Reception::new(),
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

impl<T: Instance> ErrorType for UartTxBlocking<'_, T> {
    type Error = Error;
}

impl<T: Instance> Write for UartTxBlocking<'_, T> {
    fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
        if buf.is_empty() {
            return Ok(0);
        }
        while !self.transmitter.is_ready() {}
        self.is_sending = true;
        Ok(self.transmitter.send(buf))
    }

    fn flush(&mut self) -> Result<(), Self::Error> {
        // `TXC` is only set once something was sent
        if self.is_sending {
            while !self.transmitter.peri.regs().status().read().txc() {}
            self.is_sending = false;
            HfUser::Usart(T::INDEX).stop();
        }
        Ok(())
    }
}

impl<T: Instance> WriteReady for UartTxBlocking<'_, T> {
    fn write_ready(&mut self) -> Result<bool, Self::Error> {
        Ok(self.transmitter.is_ready())
    }
}

impl<T: Instance> ErrorType for UartRxBlocking<'_, T> {
    type Error = Error;
}

impl<T: Instance> Read for UartRxBlocking<'_, T> {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
        let mut count = 0;
        while count < buf.len() {
            // An error waits until the bytes from before it are returned
            match self.reception.next(self.receiver.peri.regs(), count == 0) {
                Next::Byte(byte) => {
                    buf[count] = byte;
                    count += 1;
                }
                Next::Error(error) => return Err(error),
                Next::Blocked | Next::Nothing if count > 0 => break,
                Next::Blocked | Next::Nothing => {}
            }
        }
        Ok(count)
    }
}

impl<T: Instance> ReadReady for UartRxBlocking<'_, T> {
    fn read_ready(&mut self) -> Result<bool, Self::Error> {
        Ok(self.reception.is_ready(self.receiver.peri.regs()))
    }
}

/// Implement the blocking traits for a driver which has both halves, `tx` and `rx`
macro_rules! impl_both_halves {
    ($uart:ident) => {
        impl<T: Instance> embedded_io::ErrorType for $uart<'_, T> {
            type Error = Error;
        }

        impl<T: Instance> embedded_io::Write for $uart<'_, T> {
            fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
                embedded_io::Write::write(&mut self.tx, buf)
            }

            fn flush(&mut self) -> Result<(), Self::Error> {
                embedded_io::Write::flush(&mut self.tx)
            }
        }

        impl<T: Instance> embedded_io::WriteReady for $uart<'_, T> {
            fn write_ready(&mut self) -> Result<bool, Self::Error> {
                embedded_io::WriteReady::write_ready(&mut self.tx)
            }
        }

        impl<T: Instance> embedded_io::Read for $uart<'_, T> {
            fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
                embedded_io::Read::read(&mut self.rx, buf)
            }
        }

        impl<T: Instance> embedded_io::ReadReady for $uart<'_, T> {
            fn read_ready(&mut self) -> Result<bool, Self::Error> {
                embedded_io::ReadReady::read_ready(&mut self.rx)
            }
        }
    };
}
#[cfg(feature = "_efemb")]
use impl_both_halves;

impl_both_halves!(UartBlocking);
