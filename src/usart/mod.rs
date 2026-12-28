//! Universal Synchronous Asynchronous Receiver/Transmitter
//!
//! This module provides SPI drivers for the USART peripherals

pub mod spi;

use crate::{Registers, dma::ChReqSel};

/// A USART peripheral instance usable by the HAL USART/SPI drivers.
///
/// Sealed and implemented only for the singleton types [`peripherals::Usart0`](crate::peripherals::Usart0), etc.,
/// obtained from [`crate::init`]. Drivers such as [`spi::dma::Spi`] are generic over `T: Instance` and store the
/// peripheral singleton (via [`Peri`](embassy_hal_internal::Peri)), so the same peripheral cannot be used to build two
/// drivers.
#[allow(private_bounds)]
pub trait Instance: SealedInstance {}

pub(crate) trait SealedInstance: Registers<Block = crate::pac::usart::Usart> {
    /// Number of this USART
    const INDEX: usize;
    /// DMA request for the next byte to send
    const TX_REQUEST: ChReqSel;
    /// DMA request to take a received byte
    const RX_REQUEST: ChReqSel;
    /// Mode which only some of the instances have
    const EXTRA_MODE: ExtraMode;
}

/// Mode which only some of the instances have, with a register of its own
#[allow(dead_code, reason = "only the EFM32GG11B has a USART without one")]
pub(crate) enum ExtraMode {
    None,
    /// `USARTn_IRCTRL`
    Irda,
    /// `USARTn_I2SCTRL`
    I2s,
}

/// Implement [`Instance`] for the USARTs of the chip: singleton, registers, number, TX and RX DMA requests, and
/// [`ExtraMode`]
macro_rules! impl_instances {
    ($($usart:ident: $regs:ident, $index:literal, $tx:ident, $rx:ident, $extra:ident;)+) => {
        $(
            $crate::impl_registers!($usart: $crate::pac::usart::Usart = $regs);
            impl $crate::usart::SealedInstance for $crate::peripherals::$usart {
                const INDEX: usize = $index;
                const TX_REQUEST: $crate::dma::ChReqSel = $crate::dma::ChReqSel::$tx;
                const RX_REQUEST: $crate::dma::ChReqSel = $crate::dma::ChReqSel::$rx;
                const EXTRA_MODE: $crate::usart::ExtraMode = $crate::usart::ExtraMode::$extra;
            }
            impl $crate::usart::Instance for $crate::peripherals::$usart {}
        )+
    };
}
pub(crate) use impl_instances;
