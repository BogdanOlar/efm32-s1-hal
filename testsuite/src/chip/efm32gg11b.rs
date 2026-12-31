//! EFM32GG11B, in a BGA192 package
//!
//! The pins of [`peri!`](crate::peri) must be left unconnected. The SPI, UART and LEUART tests also drive the
//! CLK and TX pins of [`for_each_usart!`](crate::for_each_usart), [`for_each_uart!`](crate::for_each_uart) and
//! [`for_each_leuart!`](crate::for_each_leuart).

use efm32_s1_hal::{
    acmp, interrupt,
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
    // Two UARTs. The TX and CTS pins of the first one are also the RX and RTS pins of the second one.
    ($p:ident, UART0) => { $p.Usart1 };
    ($p:ident, UART0_TX) => { $p.PC1 };
    ($p:ident, UART0_RX) => { $p.PC2 };
    ($p:ident, UART0_RTS) => { $p.PH3 };
    ($p:ident, UART0_CTS) => { $p.PC12 };
    ($p:ident, UART1) => { $p.Usart0 };
    ($p:ident, UART1_TX) => { $p.PC0 };
    ($p:ident, UART1_RX) => { $p.PC1 };
    ($p:ident, UART1_RTS) => { $p.PC12 };
    // A LEUART. It shares the RX pin with the TX of one UART, and the TX pin with the RX of another one
    ($p:ident, LEUART) => { $p.LeUart1 };
    ($p:ident, LEUART_TX) => { $p.PB4 };
    ($p:ident, LEUART_RX) => { $p.PA6 };
    ($p:ident, LEUART_SENDER) => { $p.Usart5 };
    ($p:ident, LEUART_RECEIVER) => { $p.Usart2 };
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
    // Inputs of the capacitive sense module: two on the buses of APORT1 and APORT2, then two on the ones of APORT3 and APORT4
    ($p:ident, CSEN_INPUT0) => { $p.PA8 };
    ($p:ident, CSEN_INPUT1) => { $p.PB9 };
    ($p:ident, CSEN_INPUT2) => { $p.PE8 };
    ($p:ident, CSEN_INPUT3) => { $p.PE9 };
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

/// Call `$check` with the registers, the peripheral, and the TX and RX pins of each USART and UART
#[macro_export]
macro_rules! for_each_uart {
    ($p:ident, $check:ident) => {{
        use efm32_s1_hal::pac;
        $check(pac::USART0, $p.Usart0, $p.PG12, $p.PE6);
        $check(pac::USART1, $p.Usart1, $p.PF6, $p.PD1);
        $check(pac::USART2, $p.Usart2, $p.PC2, $p.PC3);
        $check(pac::USART3, $p.Usart3, $p.PG6, $p.PG7);
        $check(pac::USART4, $p.Usart4, $p.PI0, $p.PI1);
        $check(pac::USART5, $p.Usart5, $p.PF15, $p.PB1);
        $check(pac::UART0, $p.Uart0, $p.PC4, $p.PC5);
        $check(pac::UART1, $p.Uart1, $p.PE12, $p.PE13);
    }};
}

/// Call `$check` with the registers, the peripheral, and the TX and RX pins of each LEUART
#[macro_export]
macro_rules! for_each_leuart {
    ($p:ident, $check:ident) => {{
        use efm32_s1_hal::pac;
        $check(pac::LEUART0, $p.LeUart0, $p.PD4, $p.PD5);
        $check(pac::LEUART1, $p.LeUart1, $p.PH0, $p.PH1);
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
/// Type of `peri!(p, UART0)`
pub type Uart0 = peripherals::Usart1;
/// Registers of `peri!(p, UART0)`
pub const UART0_REGS: pac::usart::Usart = pac::USART1;
/// Type of `peri!(p, UART1)`
pub type Uart1 = peripherals::Usart0;
/// Type of `peri!(p, LEUART)`
pub type LeUart = peripherals::LeUart1;
/// Registers of `peri!(p, LEUART)`
pub const LEUART_REGS: pac::leuart::LeUart = pac::LEUART1;
/// Type of `peri!(p, LEUART_SENDER)`
pub type LeUartSender = peripherals::Usart5;
/// Registers of `peri!(p, LEUART_SENDER)`
pub const LEUART_SENDER_REGS: pac::usart::Usart = pac::USART5;
/// Type of `peri!(p, LEUART_RECEIVER)`
pub type LeUartReceiver = peripherals::Usart2;
/// A channel of the analog bus which charges `peri!(p, CSEN_INPUT0)`, and one of the bus through which its voltage is measured
pub const CSEN_BUS: acmp::InputSelect = acmp::InputSelect::Aport1XCh0;
pub const CSEN_SENSE_BUS: acmp::InputSelect = acmp::InputSelect::Aport2YCh0;

/// Type of `peri!(p, I2C)`
pub type I2c = peripherals::I2c1;
/// Interrupt of `peri!(p, I2C)`
pub type I2cInterrupt = interrupt::typelevel::I2C1;
/// Registers of `peri!(p, I2C)`
pub const I2C_REGS: pac::i2c::I2c = pac::I2C1;
/// Registers of `peri!(p, TIMER_3CH)`
pub const TIMER_3CH_REGS: pac::timer::Timer = pac::TIMER0;

/// Frequency of the internal high frequency oscillator after reset
pub const HFRCO: u32 = 19_000_000;
/// Wait states of the flash at this frequency
pub const HFRCO_WAIT_STATES: Mode = Mode::Ws1;

/// What the tests of `profile_cost` take without the profiler, in cycles of the core clock at [`HFRCO`]: a turn of the
/// executor with one task for which the CPU wakes up from EM1 or from EM2, one for a task which another one has woken
/// up, each further task of a turn, an interrupt with an empty handler, and a `WakeGuard` which is created and dropped
pub const NAP_CYCLES: u32 = 271;
pub const DEEP_NAP_CYCLES: u32 = 278;
pub const TURN_CYCLES: u32 = 185;
pub const TASK_CYCLES: u32 = 107;
pub const INTERRUPT_CYCLES: u32 = 54;
pub const GUARD_CYCLES: u32 = 223;

/// An address without memory: an access from the DMA is a bus error
pub const UNMAPPED: usize = 0x7000_0000;
/// Size of the flash which every part of the family has, in bytes
pub const FLASH_MIN: usize = 1024 * 1024;

/// The registers which enable the clocks of the high frequency peripherals
pub fn peripheral_clocks() -> [u32; 2] {
    let cmu = pac::CMU;
    [cmu.hfperclken0().read().0, cmu.hfperclken1().read().0]
}

/// Turn on the clocks of all the USARTs and UARTs, to read their registers without a driver
pub fn enable_uart_clocks() {
    let cmu = pac::CMU;
    cmu.hfperclken0().modify(|w| {
        for usart in 0..6 {
            w.set_usart(usart, true);
        }
    });
    cmu.hfperclken1().modify(|w| {
        w.set_uart(0, true);
        w.set_uart(1, true);
    });
}
