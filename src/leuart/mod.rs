//! Low Energy Universal Asynchronous Receiver/Transmitter (LEUART)
//!
//! A UART which also works in EM2, with a clock of only 32768 Hz. It has the same functions as the [`uart`](crate::usart::uart), but
//! only reaches 10922 baud, and has no flow control.
//!
//! | Driver             | Its two halves                                | `embedded-io` traits | Needs                                                                  |
//! |--------------------|-----------------------------------------------|----------------------|------------------------------------------------------------------------|
//! | [`LeUartBlocking`] | [`LeUartTxBlocking`] and [`LeUartRxBlocking`] | blocking             |                                                                        |
//! | `LeUart`           | `LeUartTx` and `LeUartRx`                     | blocking and async   | the interrupt of the LEUART, and one of the `efemb-timdrv-*` features  |
//!
//! Create one of the halves if the other direction isn't needed, or get both from `split`, for example for two tasks.
//!
//! ```rust,ignore
//! use embedded_io_async::{Read, Write};
//!
//! bind_interrupts!(struct Irqs {
//!     LEUART0 => leuart::InterruptHandler<peripherals::LeUart0>;
//! });
//!
//! // The LEUARTs run from the low frequency B clock, which is off by default
//! let clocks = ClockConfig {
//!     lfb: Some(LfBClockSource::LfXO(32_768)),
//!     ..Default::default()
//! };
//! let p = efm32_s1_hal::init(efm32_s1_hal::Config {
//!     clocks,
//!     deep_sleep: true,
//!     ..Default::default()
//! });
//! let clocks = Cmu::new(p.Cmu).freeze();
//!
//! let baud = Baud::new(clocks.lfb_clk()?, 9600)?;
//! let mut rx_buffer = [0; 64];
//! // TX comes first, then RX
//! let mut uart = LeUart::new(p.LeUart0, Irqs, p.PD10, p.PD11, &mut rx_buffer, baud, &Config::default());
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
//! The hardware only has space for one byte, and the one which it's receiving. The interrupt handler of `LeUartRx` moves them to its
//! buffer, so nothing gets lost while the program does something else, or if a `read` is cancelled. To find the end of a message
//! without a fixed length, wait for a pause:
//!
//! ```rust,ignore
//! while let Ok(count) = with_timeout(Duration::from_millis(20), rx.read(&mut bytes)).await {
//!     // More bytes of the same message
//! }
//! ```
//!
//! [`LeUartRxBlocking`] has no buffer: the program has to be in `read` when the bytes arrive.
//!
//! # Sleep modes
//!
//! With [deep sleep](crate::emu), the chip stays in EM2 while the LEUART waits for a byte, and also while it sends and receives one.
//! Without the DMA, the CPU wakes up for each byte. With `with_dma`, it sleeps through most of them:
//!
//! ```rust,ignore
//! // Also bind `LDMA => dma::InterruptHandler`
//! let dma = Dma::new(p.Ldma, Irqs);
//! // TX comes first, then RX
//! let mut uart = uart.with_dma(dma.ch1, dma.ch0);
//! ```
//!
//! A task which waits in `read` still wakes up for each byte. To let the CPU sleep longer, wait before the next `read`. The DMA fills
//! the buffer meanwhile:
//!
//! ```rust,ignore
//! loop {
//!     Timer::after_millis(50).await;
//!     let count = uart.read(&mut bytes).await?;
//! }
//! ```
//!
//! While they send and receive at 9600 baud without a pause, our kits need less than 0.1 mA with the DMA, and 0.4 to 0.8 mA without. This
//! is with the HFRCO as the clock of the CPU. A crystal (HFXO) also has to start for each byte which the DMA moves, so the current then
//! is 1 to 2.5 mA in both cases.
//!
//! This only works if the low frequency B clock comes from the LFXO or the LFRCO. With the other sources, the chip never enters EM2 or
//! EM3 while a driver exists.
//!
//! # Errors
//!
//! An [`Error`] comes in the right place: `read` first returns all the bytes from before it. The receiver continues after an error
//! without any help. Sending never fails.

#[cfg(feature = "_efemb")]
mod efemb;

pub use crate::serial::{BaudError, Error, Parity};
#[cfg(feature = "_efemb")]
pub use efemb::{InterruptHandler, LeUart, LeUartRx, LeUartTx};

use crate::{
    Registers,
    cmu::{self, LfbClock, PeripheralClock},
    emu::{HfGuard, HfUser},
    gpio::{Drive, Flex, Pin, Pull},
    interrupt,
    pac::leuart::{
        LeUart as Regs,
        regs::{Cmd, Ctrl, Ien, Routepen, Syncbusy},
        vals::{self, Rxloc, Txloc},
    },
    serial::{Frame, Port, PortRegisters, RxBlocking, TxBlocking, div_round, impl_blocking},
};
use embassy_hal_internal::Peri;

/// A LEUART instance
///
/// Sealed and implemented only for the singleton types [`peripherals::LeUart0`](crate::peripherals::LeUart0), etc., obtained
/// from [`crate::init`]. The drivers are generic over `T: Instance` and store the singleton (via [`Peri`]), so the same peripheral
/// cannot be used to build two drivers.
#[allow(private_bounds)]
pub trait Instance: SealedInstance {
    /// Interrupt of this LEUART
    type Interrupt: interrupt::typelevel::Interrupt;
}

pub(crate) trait SealedInstance: Port + Registers<Block = Regs> {
    /// Number of this LEUART
    const INDEX: usize;
}

/// Implement [`Instance`] for the LEUARTs of the chip: singleton, registers and interrupt, number, TX and RX DMA requests
macro_rules! impl_instances {
    ($($leuart:ident: $regs:ident, $index:literal, $tx:ident, $rx:ident;)+) => {
        $(
            $crate::impl_registers!($leuart: $crate::pac::leuart::LeUart = $regs);
            impl $crate::leuart::SealedInstance for $crate::peripherals::$leuart {
                const INDEX: usize = $index;
            }
            impl $crate::leuart::Instance for $crate::peripherals::$leuart {
                type Interrupt = $crate::interrupt::typelevel::$regs;
            }
            impl $crate::serial::Port for $crate::peripherals::$leuart {
                const TX_REQUEST: $crate::dma::ChReqSel = $crate::dma::ChReqSel::$tx;
                const RX_REQUEST: $crate::dma::ChReqSel = $crate::dma::ChReqSel::$rx;

                #[cfg(feature = "_efemb")]
                #[inline]
                fn needs_em1() -> bool {
                    !$crate::cmu::is_lfb_clk_on_in_em2()
                }

                #[cfg(feature = "_efemb")]
                fn start_tx_dma() {
                    $crate::leuart::start_tx_dma($crate::pac::$regs);
                }

                #[cfg(feature = "_efemb")]
                fn stop_tx_dma() {
                    $crate::leuart::stop_tx_dma($crate::pac::$regs);
                }

                #[cfg(feature = "_efemb")]
                #[inline]
                fn finish_tx_dma() -> bool {
                    $crate::leuart::finish_tx_dma($crate::pac::$regs)
                }

                $crate::serial::impl_port!($regs, $regs);
            }
        )+
    };
}
#[cfg(feature = "_efemb")]
pub(crate) use efemb::{finish_tx_dma, start_tx_dma, stop_tx_dma};
pub(crate) use impl_instances;

/// Pins which can be used as the TX signal of the LEUART `T`
///
/// See the alternate functions `LEU0_TX`, etc. in the datasheet.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as the TX pin of `{T}`",
    label = "this pin can't be routed to the TX signal of the LEUART"
)]
pub trait TxPin<T: Instance>: Pin {
    /// `LEUARTn_ROUTELOC0` value which selects this pin
    fn loc(&self) -> u8;
}

/// Pins which can be used as the RX signal of the LEUART `T`
///
/// See the alternate functions `LEU0_RX`, etc. in the datasheet.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as the RX pin of `{T}`",
    label = "this pin can't be routed to the RX signal of the LEUART"
)]
pub trait RxPin<T: Instance>: Pin {
    /// `LEUARTn_ROUTELOC0` value which selects this pin
    fn loc(&self) -> u8;
}

/// Baud rate of a LEUART, which its clock can reach
///
/// ```rust,ignore
/// let baud = Baud::new(clocks.lfb_clk()?, 9600)?;
/// ```
///
/// It's only right for the [`Clocks`](crate::cmu::Clocks) with which it was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Baud {
    /// Clock cycles per bit, in 1/32
    divider: u32,
    rate: u32,
}

impl Baud {
    /// `DIV` in `LEUARTn_CLKDIV` is 0 for one clock cycle per bit
    const DIVIDER_ONE: u32 = 32;
    /// Shortest bit: 3 clock cycles. The manual has no limit, but the receiver gets nothing right with less
    const DIVIDER_MIN: u32 = 3 * Self::DIVIDER_ONE;
    /// `DIV` has 14 bits
    const DIVIDER_MAX: u32 = Self::DIVIDER_ONE + 0x3FFF;

    /// Baud rate in bits per second
    ///
    /// Takes the LEUART's clock, from [`Clocks::lfb_clk`](crate::cmu::Clocks::lfb_clk). Fails if its frequency doesn't allow the
    /// rate: the highest one is a third of it, and the lowest one about 1/513. With 32768 Hz, this is from 64 to 10922.
    ///
    /// The rate gets rounded to what the clock divider can do, see [`Baud::rate`]. The difference is at most 0.52 %, and 0.2 % for
    /// 9600 baud with 32768 Hz.
    ///
    /// The source of the clock should be the LFXO. A receiver at 9600 baud only tolerates about 2 % in total, since a bit has so few
    /// clock cycles, and the LFRCO can be off by several percent. It's good enough for some lower rates if the other device is
    /// accurate.
    pub fn new(clock: LfbClock, rate: u32) -> Result<Self, BaudError> {
        let clock = clock.frequency();
        if rate == 0 {
            return Err(BaudError);
        }

        // RM 17.3.3
        let cycles = u64::from(clock) * u64::from(Self::DIVIDER_ONE);
        let divider = div_round(cycles, u64::from(rate));
        if !(u64::from(Self::DIVIDER_MIN)..=u64::from(Self::DIVIDER_MAX)).contains(&divider) {
            return Err(BaudError);
        }

        Ok(Self {
            divider: divider as u32,
            rate: div_round(cycles, divider) as u32,
        })
    }

    /// The real rate, after rounding
    pub fn rate(self) -> u32 {
        self.rate
    }
}

/// Shortest pause after each byte which the transmitter makes. The receiver always accepts one bit
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum StopBits {
    /// 1 bit
    #[default]
    One,
    /// 2 bits
    Two,
}

/// Configuration of the LEUART drivers, besides the [`Baud`]. There are always 8 data bits
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Config {
    parity: Parity,
    stop_bits: StopBits,
    pull_up: bool,
    loopback: bool,
}

impl Config {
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

/// Write a register as soon as its previous value has reached the domain of the low frequency clock. That takes about 0.1 ms, and
/// writing it again before that isn't allowed (RM 4.3.1.1)
///
/// Both halves of the LEUART and the interrupt handler use the same registers, hence the critical section. They don't have the
/// addresses for atomic changes (errata EFR_E201).
fn write_when_ready(regs: Regs, is_busy: impl Fn(Syncbusy) -> bool, mut write: impl FnMut()) {
    while !critical_section::with(|_| {
        let is_ready = !is_busy(regs.syncbusy().read());
        if is_ready {
            write();
        }
        is_ready
    }) {}
}

fn command(regs: Regs, f: impl Fn(&mut Cmd)) {
    write_when_ready(regs, |busy| busy.cmd(), || regs.cmd().write(&f));
}

fn modify_ctrl(regs: Regs, f: impl Fn(&mut Ctrl)) {
    write_when_ready(regs, |busy| busy.ctrl(), || regs.ctrl().modify(&f));
}

/// Wait until everything which was written has an effect
fn wait_for_sync(regs: Regs) {
    while regs.syncbusy().read().0 != 0 {}
}

/// Turn the LEUART on, without its transmitter and receiver, and set all of its registers
fn enable<T: Instance>(peri: &Peri<'_, T>, baud: Baud, config: &Config) {
    PeripheralClock::Le.enable();
    PeripheralClock::LeUart(T::INDEX).enable();

    let regs = peri.regs();
    wait_for_sync(regs);
    regs.cmd().write(|w| {
        w.set_rxdis(true);
        w.set_txdis(true);
        w.set_rxblockdis(true);
        w.set_cleartx(true);
        w.set_clearrx(true);
    });
    // `default()` is 0, which is also the reset value of all of these registers
    regs.ctrl().write_value(Default::default());
    regs.startframe().write_value(Default::default());
    regs.sigframe().write_value(Default::default());
    regs.pulsectrl().write_value(Default::default());
    regs.ien().write_value(Default::default());
    regs.routepen().write_value(Default::default());
    regs.routeloc0().write_value(Default::default());
    regs.input().write_value(Default::default());
    set_baud(peri, baud);
    set_config(peri, config);
    wait_for_sync(regs);
    // All of the flags which can be cleared
    regs.ifc().write(|w| w.0 = 0x7F9);
}

fn set_baud<T: Instance>(peri: &Peri<'_, T>, baud: Baud) {
    let regs = peri.regs();
    write_when_ready(
        regs,
        |busy| busy.clkdiv(),
        || {
            regs.clkdiv()
                .write(|w| w.set_div((baud.divider - Baud::DIVIDER_ONE) as u16))
        },
    );
}

fn set_config<T: Instance>(peri: &Peri<'_, T>, config: &Config) {
    modify_ctrl(peri.regs(), |w| {
        w.set_parity(match config.parity {
            Parity::None => vals::Parity::None,
            Parity::Even => vals::Parity::Even,
            Parity::Odd => vals::Parity::Odd,
        });
        w.set_stopbits(config.stop_bits == StopBits::Two);
        w.set_loopbk(config.loopback);
    });
}

/// Disconnect one half, and turn the LEUART off if there is no other one
///
/// The bits of `ROUTEPEN` tell which halves exist. `TXENS` and `RXENS` don't, since a receiver can be off for a moment.
fn release<T: Instance>(peri: &Peri<'_, T>, disconnect: impl FnOnce(&mut Routepen)) {
    let regs = peri.regs();
    let is_unused = critical_section::with(|_| {
        regs.routepen().modify(disconnect);
        regs.routepen().read().0 == 0
    });
    if is_unused {
        wait_for_sync(regs);
        PeripheralClock::LeUart(T::INDEX).disable();
    }
}

/// Keeps the chip in EM1 if the clock of the LEUARTs would stop in EM2
fn guard(user: HfUser) -> Option<HfGuard> {
    (!cmu::is_lfb_clk_on_in_em2()).then(|| HfGuard::new(user))
}

/// What the transmitters have in common
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
struct Transmitter<'d, T: Instance> {
    peri: Peri<'d, T>,
    tx: Flex<'d>,
    /// The DMA may have sent something
    uses_dma: bool,
    _guard: Option<HfGuard>,
}

impl<'d, T: Instance> Transmitter<'d, T> {
    /// The LEUART must be enabled
    fn new(peri: Peri<'d, T>, tx: Peri<'d, impl TxPin<T>>) -> Self {
        let regs = peri.regs();
        let loc = Txloc::from_bits(tx.loc());

        // The line is high between the bytes, also until the LEUART controls it
        let mut tx = Flex::new(tx);
        tx.set_high();
        tx.set_as_output(Drive::Primary);
        command(regs, |w| w.set_txen(true));
        critical_section::with(|_| {
            regs.routeloc0().modify(|w| w.set_txloc(loc));
            regs.routepen().modify(|w| w.set_txpen(true));
        });

        Self {
            peri,
            tx,
            uses_dma: false,
            _guard: guard(HfUser::LeUartTx(T::INDEX)),
        }
    }
}

impl<T: Instance> Drop for Transmitter<'_, T> {
    fn drop(&mut self) {
        // While the LEUART still controls the pin, so that it doesn't glitch
        self.tx.set_as_disconnected();

        let regs = self.peri.regs();
        let turn_off = || {
            command(regs, |w| {
                w.set_txdis(true);
                w.set_cleartx(true);
            });
            wait_for_sync(regs);
        };
        turn_off();
        if self.uses_dma {
            // This cuts off the last byte. If the DMA has sent it, its last request would never go away, and the chip never enter EM2
            // again. The request follows the wake-up bit while the transmitter is on, but idle.
            command(regs, |w| w.set_txen(true));
            wait_for_sync(regs);
            for is_enabled in [true, false] {
                modify_ctrl(regs, |w| w.set_txdmawu(is_enabled));
                wait_for_sync(regs);
            }
            turn_off();
        }
        release(&self.peri, |w| w.set_txpen(false));
    }
}

/// What the receivers have in common
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
struct Receiver<'d, T: Instance> {
    peri: Peri<'d, T>,
    rx: Flex<'d>,
    _guard: Option<HfGuard>,
}

impl<'d, T: Instance> Receiver<'d, T> {
    /// The LEUART must be enabled
    fn new(peri: Peri<'d, T>, rx: Peri<'d, impl RxPin<T>>, config: &Config) -> Self {
        let regs = peri.regs();
        let loc = Rxloc::from_bits(rx.loc());

        let mut rx = Flex::new(rx);
        rx.set_as_input(config.pull(), false);
        critical_section::with(|_| {
            regs.routeloc0().modify(|w| w.set_rxloc(loc));
            regs.routepen().modify(|w| w.set_rxpen(true));
        });
        let receiver = Self {
            peri,
            rx,
            _guard: guard(HfUser::LeUartRx(T::INDEX)),
        };
        receiver.turn_on();
        receiver
    }

    fn turn_on(&self) {
        let regs = self.peri.regs();
        command(regs, |w| w.set_rxen(true));
        // The other device can send as soon as the driver exists
        wait_for_sync(regs);
    }

    /// Turn the receiver off, and use or don't use the DMA in EM2 after that
    ///
    /// `RXDMAWU` may only change while the receiver is off (errata LEUART_E201), and while there is no DMA request. Otherwise the chip
    /// can never enter EM2 again. The request of the last byte needs a few clock cycles to go away, which is what the second command
    /// is for. The DMA channel must still be active, if there is one.
    fn turn_off(&self, with_dma: bool) {
        let regs = self.peri.regs();
        for _ in 0..2 {
            command(regs, |w| {
                w.set_rxdis(true);
                w.set_clearrx(true);
            });
            wait_for_sync(regs);
        }
        modify_ctrl(regs, |w| {
            w.set_rxdmawu(with_dma);
            // No DMA request for a byte with an error. The interrupt handler takes it
            w.set_errsdma(with_dma);
        });
        wait_for_sync(regs);
    }

    fn set_config(&mut self, config: &Config) {
        self.rx.set_as_input(config.pull(), false);
        set_config(&self.peri, config);
    }
}

impl<T: Instance> Drop for Receiver<'_, T> {
    fn drop(&mut self) {
        self.rx.set_as_disconnected();

        let regs = self.peri.regs();
        if regs.status().read().rxens() {
            self.turn_off(false);
        }
        release(&self.peri, |w| w.set_rxpen(false));
    }
}

impl PortRegisters for Regs {
    const CAPACITY: usize = 1;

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
    const RX_FULL: u32 = 0;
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
        critical_section::with(|_| self.ien().modify(|w| w.0 |= events));
    }

    #[inline]
    fn disable(self, events: u32) {
        critical_section::with(|_| self.ien().modify(|w| w.0 &= !events));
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
        // `TXC` in `STATUS` stays 0 if the last byte ended in EM2. The interrupt flag is always set, but if a byte is written in the
        // last 3 clock cycles of the previous one, it's already set after that one.
        let status = self.status().read();
        status.txbl() && status.txidle()
    }

    fn is_tx_idle(self) -> bool {
        if !self.is_tx_complete() {
            return false;
        }
        // Both bits are still set for one clock cycle before a byte starts. An empty command takes 2 or 3
        command(self, |_| {});
        while self.syncbusy().read().cmd() {}
        self.is_tx_complete()
    }

    #[inline]
    fn write(self, byte: u8) {
        // The last one has reached the other clock domain if the TX buffer is empty
        self.txdata().write(|w| w.set_txdata(byte));
    }

    #[inline]
    fn is_rx_ready(self) -> bool {
        self.status().read().rxdatav()
    }

    #[inline]
    fn is_rx_full(self) -> bool {
        self.is_rx_ready()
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
        command(self, |w| w.set_clearrx(true));
    }

    fn tx_address(self) -> usize {
        self.txdata().as_ptr().addr()
    }

    fn rx_address(self) -> usize {
        self.rxdata().as_ptr().addr()
    }
}

/// Blocking LEUART
///
/// Use it with the traits [`embedded_io::Read`] and [`embedded_io::Write`], see the [module documentation](self).
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LeUartBlocking<'d, T: Instance> {
    tx: LeUartTxBlocking<'d, T>,
    rx: LeUartRxBlocking<'d, T>,
}

impl<'d, T: Instance> LeUartBlocking<'d, T> {
    /// New blocking LEUART
    ///
    /// The LEUART is clocked by the `LFBCLK`, whose source must not change afterwards. Dropping the driver disconnects the pins,
    /// without waiting for the bytes which are still being sent.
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
            tx: LeUartTxBlocking::new_enabled(tx_peri, tx),
            rx: LeUartRxBlocking::new_enabled(peri, rx, config),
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
    pub fn split(self) -> (LeUartTxBlocking<'d, T>, LeUartRxBlocking<'d, T>) {
        (self.tx, self.rx)
    }

    /// Borrow the transmitter and the receiver
    pub fn split_ref(&mut self) -> (&mut LeUartTxBlocking<'d, T>, &mut LeUartRxBlocking<'d, T>) {
        (&mut self.tx, &mut self.rx)
    }
}

/// Transmitter of a blocking LEUART
///
/// Use it with the trait [`embedded_io::Write`], see the [module documentation](self).
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LeUartTxBlocking<'d, T: Instance> {
    io: TxBlocking<'d, T>,
    transmitter: Transmitter<'d, T>,
}

impl<'d, T: Instance> LeUartTxBlocking<'d, T> {
    /// New blocking LEUART which only sends. See [`LeUartBlocking::new`]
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

/// Receiver of a blocking LEUART
///
/// Use it with the trait [`embedded_io::Read`], see the [module documentation](self).
#[derive(Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct LeUartRxBlocking<'d, T: Instance> {
    io: RxBlocking<'d, T>,
    receiver: Receiver<'d, T>,
}

impl<'d, T: Instance> LeUartRxBlocking<'d, T> {
    /// New blocking LEUART which only receives. See [`LeUartBlocking::new`]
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

    /// Change the baud rate, also the one of the transmitter if there is one, which has to be flushed first
    pub fn set_baud(&mut self, baud: Baud) {
        set_baud(&self.receiver.peri, baud);
    }

    /// Change the configuration, also the one of the transmitter if there is one, which has to be flushed first
    pub fn set_config(&mut self, config: &Config) {
        self.receiver.set_config(config);
    }
}

impl_blocking!(Instance: LeUartBlocking, LeUartTxBlocking, LeUartRxBlocking);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmu::Clocks;

    fn baud(clock: u32, rate: u32) -> Result<Baud, BaudError> {
        let clocks = Clocks::for_test(19_000_000, Some(clock));
        Baud::new(clocks.lfb_clk().unwrap(), rate)
    }

    /// The numbers which the documentation names for 32768 Hz
    #[test]
    fn baud_with_the_crystal() {
        // 32768 Hz / (109 / 32)
        let at_9600 = baud(32_768, 9600).unwrap();
        assert_eq!(at_9600.divider, 109);
        assert_eq!(at_9600.rate(), 9620);

        assert_eq!(baud(32_768, 0), Err(BaudError));
        assert_eq!(baud(32_768, 63), Err(BaudError));
        assert_eq!(baud(32_768, 64).unwrap().rate(), 64);
        // A third of the clock, which is 10922.67 baud
        let fastest = baud(32_768, 10_922).unwrap();
        assert_eq!(fastest.divider, Baud::DIVIDER_MIN);
        assert_eq!(fastest.rate(), 10_923);
        // A rate which is rounded to that one is accepted too
        assert_eq!(baud(32_768, 10_970), Ok(fastest));
        assert_eq!(baud(32_768, 11_000), Err(BaudError));
    }

    #[test]
    fn baud_accuracy() {
        let mut worst = 0;
        for rate in 64..=10_922 {
            let baud = baud(32_768, rate).unwrap();
            assert!((Baud::DIVIDER_MIN..=Baud::DIVIDER_MAX).contains(&baud.divider));
            // In 1/1000 of a percent
            let error = u64::from(baud.rate().abs_diff(rate)) * 100_000 / u64::from(rate);
            worst = worst.max(error);
        }
        // Half a step of the divider at its smallest value, 1/96
        assert!(worst <= 520, "{worst}");
    }

    /// With the high frequency clock, as the tests on a board without a crystal use it
    #[test]
    fn baud_with_a_fast_clock() {
        // 19 MHz / 2
        assert_eq!(baud(9_500_000, 9600), Err(BaudError));
        // 9.5 MHz / (2639 / 32)
        assert_eq!(baud(9_500_000, 115_200).unwrap().rate(), 115_195);
    }
}
