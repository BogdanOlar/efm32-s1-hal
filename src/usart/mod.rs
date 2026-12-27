//! Universal Synchronous Asynchronous Receiver/Transmitter
//!
//! This module provides SPI drivers for the USART peripherals

pub mod spi;

use crate::peripherals;
use embassy_hal_internal::PeripheralType;

/// USART peripheral ID
#[derive(Clone, Copy)]
enum UsartId {
    /// USART0.
    Usart0,
    /// USART1.
    Usart1,
}

/// A USART peripheral instance usable by the HAL USART/SPI drivers.
///
/// Sealed and implemented only for the singleton types [`peripherals::Usart0`] and
/// [`peripherals::Usart1`], obtained from [`crate::init`]. Drivers such as
/// [`spi::dma::Spi`] are generic over `T: UsartInstance` and store the
/// peripheral singleton (via [`Peri`](embassy_hal_internal::Peri)), so the same
/// peripheral cannot be used to build two drivers.
#[allow(private_bounds)]
pub trait UsartInstance: SealedInstance {}

trait SealedInstance: PeripheralType + 'static {
    /// Returns the runtime [`UsartId`] for this instance (used e.g. for DMA source selection).
    fn id(&self) -> UsartId;
    /// Returns the chiptool PAC register-block handle for this USART instance.
    fn regs(&self) -> crate::pac::usart::Usart;
}

impl UsartInstance for peripherals::Usart0 {}
impl SealedInstance for peripherals::Usart0 {
    fn id(&self) -> UsartId {
        UsartId::Usart0
    }
    fn regs(&self) -> crate::pac::usart::Usart {
        crate::pac::USART0
    }
}

impl UsartInstance for peripherals::Usart1 {}
impl SealedInstance for peripherals::Usart1 {
    fn id(&self) -> UsartId {
        UsartId::Usart1
    }
    fn regs(&self) -> crate::pac::usart::Usart {
        crate::pac::USART1
    }
}
