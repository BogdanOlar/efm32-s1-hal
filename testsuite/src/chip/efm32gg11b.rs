//! EFM32GG11B, in a BGA192 package
//!
//! The pins of [`peri!`](crate::peri) must be left unconnected. The SPI tests also drive the CLK and TX pins of
//! [`for_each_usart!`](crate::for_each_usart).

use efm32_s1_hal::{
    interrupt,
    pac::{self, msc::vals::Mode},
    peripherals,
};

/// A peripheral or a pin, by its name in the tests: `peri!(p, SPI0_CLK)` is `p.PI2`
#[rustfmt::skip]
#[macro_export]
macro_rules! peri {
    // Two unconnected pins, on external interrupts whose numbers are even and odd, and differ from the pin numbers
    ($p:ident, PIN_EVEN) => { $p.PH0 };
    ($p:ident, EXTI_EVEN) => { $p.Exti2 };
    ($p:ident, PIN_ODD) => { $p.PH1 };
    ($p:ident, EXTI_ODD) => { $p.Exti3 };
    // Two SPIs which can be used at the same time
    ($p:ident, SPI0) => { $p.Usart4 };
    ($p:ident, SPI0_CLK) => { $p.PI2 };
    ($p:ident, SPI0_TX) => { $p.PI0 };
    ($p:ident, SPI0_RX) => { $p.PI1 };
    ($p:ident, SPI1) => { $p.Usart3 };
    ($p:ident, SPI1_CLK) => { $p.PG8 };
    ($p:ident, SPI1_TX) => { $p.PG6 };
    ($p:ident, SPI1_RX) => { $p.PG7 };
    // An I2C. The pins have different numbers.
    ($p:ident, I2C) => { $p.I2c1 };
    ($p:ident, I2C_SCL) => { $p.PC5 };
    ($p:ident, I2C_SDA) => { $p.PC4 };
    // A timer with 3 channels, and one with 4. The PWM outputs of a timer may share a pin.
    ($p:ident, TIMER_3CH) => { $p.Timer0 };
    ($p:ident, TIMER_3CH_CC0) => { $p.PC4 };
    ($p:ident, TIMER_3CH_CC1) => { $p.PC5 };
    ($p:ident, TIMER_3CH_CC2) => { $p.PA10 };
    ($p:ident, TIMER_4CH) => { $p.Timer1 };
    ($p:ident, TIMER_4CH_CC0) => { $p.PI6 };
    ($p:ident, TIMER_4CH_CC1) => { $p.PI7 };
    ($p:ident, TIMER_4CH_CC2) => { $p.PI8 };
    ($p:ident, TIMER_4CH_CC3) => { $p.PI9 };
    ($p:ident, LETIMER_OUT0) => { $p.PC4 };
    ($p:ident, LETIMER_OUT1) => { $p.PC5 };
    // The last channels
    ($p:ident, DMA_LAST) => { $p.ch23 };
    ($p:ident, PRS_LAST) => { $p.ch23 };
}

/// Call `$check` with the parts of an SPI for each USART
///
/// In loopback mode, an SPI reads the level of its TX pin (RM 19.3.2.14). It must not be connected to something which slows
/// down its edges, such as `PD0` on the SLSTK3701A.
#[macro_export]
macro_rules! for_each_usart {
    ($p:ident, $check:ident) => {{
        use efm32_s1_hal::usart::spi::Parts;
        $check(Parts::new($p.Usart0, $p.PE5, $p.PG12, $p.PE6));
        $check(Parts::new($p.Usart1, $p.PD2, $p.PF6, $p.PD1));
        $check(Parts::new($p.Usart2, $p.PB5, $p.PC2, $p.PC3));
        $check(Parts::new($p.Usart3, $p.PG8, $p.PG6, $p.PG7));
        $check(Parts::new($p.Usart4, $p.PI2, $p.PI0, $p.PI1));
        $check(Parts::new($p.Usart5, $p.PH12, $p.PF15, $p.PB1));
    }};
}

/// Call `$check` with each timer
#[macro_export]
macro_rules! for_each_timer {
    ($p:ident, $check:ident) => {{
        $check($p.Timer0);
        $check($p.Timer1);
        $check($p.Timer2);
        $check($p.Timer3);
        $check($p.Timer4);
        $check($p.Timer5);
        $check($p.Timer6);
    }};
}

/// Type of `peri!(p, SPI0)`
pub type Spi0 = peripherals::Usart4;
/// Registers of `peri!(p, SPI0)`
pub const SPI0_REGS: pac::usart::Usart = pac::USART4;
/// Type of `peri!(p, SPI1)`
pub type Spi1 = peripherals::Usart3;
/// Registers of `peri!(p, SPI1)`
pub const SPI1_REGS: pac::usart::Usart = pac::USART3;
/// Type of `peri!(p, I2C)`
pub type I2c = peripherals::I2c1;
/// Interrupt of `peri!(p, I2C)`
pub type I2cInterrupt = interrupt::typelevel::I2C1;
/// Registers of `peri!(p, TIMER_3CH)`
pub const TIMER_3CH_REGS: pac::timer::Timer = pac::TIMER0;

/// Frequency of the internal high frequency oscillator after reset
pub const HFRCO: u32 = 19_000_000;
/// Wait states of the flash at this frequency
pub const HFRCO_WAIT_STATES: Mode = Mode::Ws1;

/// An address without memory: an access from the DMA is a bus error
pub const UNMAPPED: usize = 0x7000_0000;
