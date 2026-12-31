//! EFM32PG1B, in a QFN48 package
//!
//! `PD10` and `PD11` must be left unconnected. The other pins below are only used by the SPI and UART tests, which drive
//! `PC6`, `PC8` and `PD9`.

use efm32_s1_hal::{
    interrupt,
    pac::{self, msc::vals::Mode},
    peripherals,
};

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
    // Two UARTs. The TX and CTS pins of the first one are also the RX and RTS pins of the second one.
    ($p:ident, UART0) => { $p.Usart0 };
    ($p:ident, UART0_TX) => { $p.PD10 };
    ($p:ident, UART0_RX) => { $p.PC7 };
    ($p:ident, UART0_RTS) => { $p.PC8 };
    ($p:ident, UART0_CTS) => { $p.PD11 };
    ($p:ident, UART1) => { $p.Usart1 };
    ($p:ident, UART1_TX) => { $p.PC6 };
    ($p:ident, UART1_RX) => { $p.PD10 };
    ($p:ident, UART1_RTS) => { $p.PD11 };
    // A LEUART. It shares the RX pin with the TX of one UART, and the TX pin with the RX of another one
    ($p:ident, LEUART) => { $p.LeUart0 };
    ($p:ident, LEUART_TX) => { $p.PD11 };
    ($p:ident, LEUART_RX) => { $p.PD10 };
    ($p:ident, LEUART_SENDER) => { $p.Usart0 };
    ($p:ident, LEUART_RECEIVER) => { $p.Usart1 };
    // An I2C. The pins have different numbers.
    ($p:ident, I2C) => { $p.I2c0 };
    ($p:ident, I2C_SCL) => { $p.PD11 };
    ($p:ident, I2C_SDA) => { $p.PD10 };
    // A timer with 3 channels, and one with 4. The PWM outputs of a timer may share a pin.
    ($p:ident, TIMER_3CH) => { $p.Timer0 };
    ($p:ident, TIMER_3CH_CC0) => { $p.PD10 };
    ($p:ident, TIMER_3CH_CC1) => { $p.PD11 };
    ($p:ident, TIMER_3CH_CC2) => { $p.PD10 };
    ($p:ident, TIMER_4CH) => { $p.Timer1 };
    ($p:ident, TIMER_4CH_CC0) => { $p.PD10 };
    ($p:ident, TIMER_4CH_CC1) => { $p.PD11 };
    ($p:ident, TIMER_4CH_CC2) => { $p.PD10 };
    ($p:ident, TIMER_4CH_CC3) => { $p.PD11 };
    ($p:ident, LETIMER_OUT0) => { $p.PD10 };
    ($p:ident, LETIMER_OUT1) => { $p.PD11 };
    // The last channels
    ($p:ident, DMA_LAST) => { $p.ch7 };
    ($p:ident, PRS_LAST) => { $p.ch11 };
}

/// Call `$check` with the parts of an SPI for each USART
#[macro_export]
macro_rules! for_each_usart {
    ($p:ident, $check:ident) => {{
        use efm32_s1_hal::usart::spi::Parts;
        $check(Parts::new($p.Usart0, $p.PC8, $p.PC6, $p.PC7));
        $check(Parts::new($p.Usart1, $p.PD9, $p.PD10, $p.PD11));
    }};
}

/// Call `$check` with the registers, the peripheral, and the TX and RX pins of each USART and UART
#[macro_export]
macro_rules! for_each_uart {
    ($p:ident, $check:ident) => {{
        use efm32_s1_hal::pac;
        $check(pac::USART0, $p.Usart0, $p.PC6, $p.PC7);
        $check(pac::USART1, $p.Usart1, $p.PD10, $p.PD11);
    }};
}

/// Call `$check` with the registers, the peripheral, and the TX and RX pins of each LEUART
#[macro_export]
macro_rules! for_each_leuart {
    ($p:ident, $check:ident) => {{
        use efm32_s1_hal::pac;
        $check(pac::LEUART0, $p.LeUart0, $p.PD10, $p.PD11);
    }};
}

/// Call `$check` with each timer
#[macro_export]
macro_rules! for_each_timer {
    ($p:ident, $check:ident) => {{
        $check($p.Timer0);
        $check($p.Timer1);
    }};
}

/// Type of `peri!(p, SPI0)`
pub type Spi0 = peripherals::Usart0;
/// Registers of `peri!(p, SPI0)`
pub const SPI0_REGS: pac::usart::Usart = pac::USART0;
/// Type of `peri!(p, SPI1)`
pub type Spi1 = peripherals::Usart1;
/// Registers of `peri!(p, SPI1)`
pub const SPI1_REGS: pac::usart::Usart = pac::USART1;
/// Type of `peri!(p, UART0)`
pub type Uart0 = peripherals::Usart0;
/// Registers of `peri!(p, UART0)`
pub const UART0_REGS: pac::usart::Usart = pac::USART0;
/// Type of `peri!(p, UART1)`
pub type Uart1 = peripherals::Usart1;
/// Type of `peri!(p, LEUART)`
pub type LeUart = peripherals::LeUart0;
/// Registers of `peri!(p, LEUART)`
pub const LEUART_REGS: pac::leuart::LeUart = pac::LEUART0;
/// Type of `peri!(p, LEUART_SENDER)`
pub type LeUartSender = peripherals::Usart0;
/// Registers of `peri!(p, LEUART_SENDER)`
pub const LEUART_SENDER_REGS: pac::usart::Usart = pac::USART0;
/// Type of `peri!(p, LEUART_RECEIVER)`
pub type LeUartReceiver = peripherals::Usart1;
/// Type of `peri!(p, I2C)`
pub type I2c = peripherals::I2c0;
/// Interrupt of `peri!(p, I2C)`
pub type I2cInterrupt = interrupt::typelevel::I2C0;
/// Registers of `peri!(p, I2C)`
pub const I2C_REGS: pac::i2c::I2c = pac::I2C0;
/// Registers of `peri!(p, TIMER_3CH)`
pub const TIMER_3CH_REGS: pac::timer::Timer = pac::TIMER0;

/// Frequency of the internal high frequency oscillator after reset
pub const HFRCO: u32 = 19_000_000;
/// Wait states of the flash at this frequency
pub const HFRCO_WAIT_STATES: Mode = Mode::Ws0;

/// What the tests of `profile_cost` take without the profiler, in cycles of the core clock at [`HFRCO`]: a turn of the
/// executor with one task for which the CPU wakes up from EM1 or from EM2, one for a task which another one has woken
/// up, each further task of a turn, an interrupt with an empty handler, and a `WakeGuard` which is created and dropped
pub const NAP_CYCLES: u32 = 257;
pub const DEEP_NAP_CYCLES: u32 = 264;
pub const TURN_CYCLES: u32 = 177;
pub const TASK_CYCLES: u32 = 101;
pub const INTERRUPT_CYCLES: u32 = 50;
pub const GUARD_CYCLES: u32 = 220;

/// An address without memory: an access from the DMA is a bus error
pub const UNMAPPED: usize = 0x7000_0000;
/// Size of the flash which every part of the family has, in bytes
pub const FLASH_MIN: usize = 128 * 1024;

/// The registers which enable the clocks of the high frequency peripherals
pub fn peripheral_clocks() -> [u32; 2] {
    [pac::CMU.hfperclken0().read().0, 0]
}

/// Turn on the clocks of all the USARTs, to read their registers without a driver
pub fn enable_uart_clocks() {
    pac::CMU.hfperclken0().modify(|w| {
        w.set_usart(0, true);
        w.set_usart(1, true);
    });
}
