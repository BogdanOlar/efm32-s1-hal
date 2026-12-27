//! EFM32PG1B, in a QFN48 package
//!
//! `PD10` and `PD11` must be left unconnected. The other pins below are only used by the SPI tests, which drive the CLK
//! and TX pins.

use efm32_s1_hal::{pac, peripherals};

/// A peripheral or a pin, by its name in the tests: `peri!(p, SPI0_CLK)` is `p.PC8`
#[rustfmt::skip]
#[macro_export]
macro_rules! peri {
    // Two unconnected pins, on external interrupts whose numbers are even and odd, and differ from the pin numbers
    ($p:ident, PIN_EVEN) => { $p.PD10 };
    ($p:ident, EXTI_EVEN) => { $p.Exti8 };
    ($p:ident, PIN_ODD) => { $p.PD11 };
    ($p:ident, EXTI_ODD) => { $p.Exti9 };
    // Two SPIs which can be used at the same time
    ($p:ident, SPI0) => { $p.Usart0 };
    ($p:ident, SPI0_CLK) => { $p.PC8 };
    ($p:ident, SPI0_TX) => { $p.PC6 };
    ($p:ident, SPI0_RX) => { $p.PC7 };
    ($p:ident, SPI1) => { $p.Usart1 };
    ($p:ident, SPI1_CLK) => { $p.PD9 };
    ($p:ident, SPI1_TX) => { $p.PD10 };
    ($p:ident, SPI1_RX) => { $p.PD11 };
}

/// Type of `peri!(p, SPI0)`
pub type Spi0 = peripherals::Usart0;
/// Registers of `peri!(p, SPI0)`
pub const SPI0_REGS: pac::usart::Usart = pac::USART0;
/// Type of `peri!(p, SPI1)`
pub type Spi1 = peripherals::Usart1;
/// Registers of `peri!(p, SPI1)`
pub const SPI1_REGS: pac::usart::Usart = pac::USART1;

/// Frequency of the internal high frequency oscillator after reset
pub const HFRCO: u32 = 19_000_000;

/// An address without memory: an access from the DMA is a bus error
pub const UNMAPPED: usize = 0x7000_0000;
