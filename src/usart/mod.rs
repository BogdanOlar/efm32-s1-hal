//! Universal Synchronous/Asynchronous Receiver/Transmitter (USART)
//!
//! The same peripheral works as an [`spi`] or as a [`uart`].

pub mod spi;
pub mod uart;

use crate::{
    Registers,
    cmu::PeripheralClock,
    gpio::Pin,
    interrupt,
    pac::usart::vals::{Databits, Stopbits},
    serial::Port,
};
use embassy_hal_internal::Peri;

/// A USART or UART instance
///
/// Sealed and implemented only for the singleton types [`peripherals::Usart0`](crate::peripherals::Usart0), etc., obtained
/// from [`crate::init`]. The drivers are generic over `T: Instance` and store the singleton (via [`Peri`]), so the same peripheral
/// cannot be used to build two drivers.
///
/// The UARTs of the EFM32GG11B and EFM32GG12B only work with [`uart`]. The others are also a [`spi::Instance`].
#[allow(private_bounds)]
pub trait Instance: SealedInstance {
    /// Interrupt for the transmitter
    type TxInterrupt: interrupt::typelevel::Interrupt;
    /// Interrupt for the receiver
    type RxInterrupt: interrupt::typelevel::Interrupt;
}

pub(crate) trait SealedInstance: Port + Registers<Block = crate::pac::usart::Usart> {
    /// Number of this USART. The UARTs come after the USARTs.
    const INDEX: usize;
    /// Mode which only some of the instances have
    const EXTRA_MODE: ExtraMode;
}

/// Mode which only some of the instances have, with a register of its own
#[allow(
    dead_code,
    reason = "only the EFM32GG11B and EFM32GG12B have an instance without one"
)]
pub(crate) enum ExtraMode {
    None,
    /// `USARTn_IRCTRL`
    Irda,
    /// `USARTn_I2SCTRL`
    I2s,
}

/// Implement [`Instance`] for the USARTs and UARTs of the chip: singleton, registers, number, TX and RX interrupts, TX and RX
/// DMA requests, and [`ExtraMode`]
macro_rules! impl_instances {
    ($($usart:ident: $regs:ident, $index:literal, $tx_irq:ident, $rx_irq:ident, $tx:ident, $rx:ident, $extra:ident;)+) => {
        $(
            $crate::impl_registers!($usart: $crate::pac::usart::Usart = $regs);
            impl $crate::usart::SealedInstance for $crate::peripherals::$usart {
                const INDEX: usize = $index;
                const EXTRA_MODE: $crate::usart::ExtraMode = $crate::usart::ExtraMode::$extra;
            }
            impl $crate::usart::Instance for $crate::peripherals::$usart {
                type TxInterrupt = $crate::interrupt::typelevel::$tx_irq;
                type RxInterrupt = $crate::interrupt::typelevel::$rx_irq;
            }
            impl $crate::serial::Port for $crate::peripherals::$usart {
                const TX_REQUEST: $crate::dma::ChReqSel = $crate::dma::ChReqSel::$tx;
                const RX_REQUEST: $crate::dma::ChReqSel = $crate::dma::ChReqSel::$rx;

                #[inline]
                fn start_sending() {
                    $crate::emu::HfUser::Usart($index).start();
                }

                #[inline]
                fn stop_sending() {
                    $crate::emu::HfUser::Usart($index).stop();
                }

                $crate::serial::impl_port!($tx_irq, $rx_irq);
            }
        )+

        /// Number of USARTs. The instances after them are the UARTs
        pub(crate) const USART_COUNT: usize = $crate::usart::count_usarts(&[$(stringify!($regs)),+]);
    };
}
pub(crate) use impl_instances;

/// How many of the instances with these names are a USART, and not a UART
pub(crate) const fn count_usarts(names: &[&str]) -> usize {
    let (mut count, mut n) = (0, 0);
    while n < names.len() {
        if let [b'U', b'S', ..] = names[n].as_bytes() {
            count += 1;
        }
        n += 1;
    }
    count
}

/// Pins which can be used as the TX signal of the USART `T`: the data output of an SPI (MOSI) or of a UART
///
/// See the alternate functions `US0_TX`, etc. in the datasheet.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as the TX pin of `{T}`",
    label = "this pin can't be routed to the TX signal of the USART"
)]
pub trait TxPin<T: Instance>: Pin {
    /// `USARTn_ROUTELOC0` value which selects this pin
    fn loc(&self) -> u8;
}

/// Pins which can be used as the RX signal of the USART `T`: the data input of an SPI (MISO) or of a UART
///
/// See the alternate functions `US0_RX`, etc. in the datasheet.
#[diagnostic::on_unimplemented(
    message = "`{Self}` can't be used as the RX pin of `{T}`",
    label = "this pin can't be routed to the RX signal of the USART"
)]
pub trait RxPin<T: Instance>: Pin {
    /// `USARTn_ROUTELOC0` value which selects this pin
    fn loc(&self) -> u8;
}

/// Turn on the clock of the USART, and set all of its registers back
fn enable<T: Instance>(peri: &Peri<'_, T>) {
    PeripheralClock::Usart(T::INDEX).enable();
    reset(peri);
}

/// Turn the USART off, and set all of its registers back. Its clock must be enabled.
fn reset<T: Instance>(peri: &Peri<'_, T>) {
    let usart_p = peri.regs();

    // Use CMD first
    usart_p.cmd().write(|w| {
        w.set_rxdis(true);
        w.set_txdis(true);
        w.set_masterdis(true);
        w.set_rxblockdis(true);
        w.set_txtridis(true);
        w.set_cleartx(true);
        w.set_clearrx(true)
    });

    // `default()` is 0, which is also the reset value of all of these registers except `FRAME`
    usart_p.frame().write(|w| {
        w.set_databits(Databits::Eight);
        w.set_stopbits(Stopbits::One);
    });
    usart_p.ctrl().write_value(Default::default());
    usart_p.ctrlx().write_value(Default::default());
    usart_p.trigctrl().write_value(Default::default());
    usart_p.clkdiv().write_value(Default::default());
    usart_p.ien().write_value(Default::default());

    // All flags for the IFC register fields
    const IFC_MASK: u32 = 0x0001FFF9;
    usart_p
        .ifc()
        .write_value(crate::pac::usart::regs::Ifs(IFC_MASK));

    usart_p.timing().write_value(Default::default());
    usart_p.routepen().write_value(Default::default());
    usart_p.routeloc0().write_value(Default::default());
    usart_p.routeloc1().write_value(Default::default());
    usart_p.input().write_value(Default::default());

    match T::EXTRA_MODE {
        ExtraMode::Irda => usart_p.irctrl().write_value(Default::default()),
        ExtraMode::I2s => usart_p.i2sctrl().write_value(Default::default()),
        ExtraMode::None => {}
    }
}
