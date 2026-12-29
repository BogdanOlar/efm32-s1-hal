//! EFM32GG11B (Giant Gecko)

use crate::{
    acmp,
    cmu::{ClkOut0Pin, ClkOut1Pin},
    csen,
    emu::supply,
    i2c::{self, SclPin, SdaPin},
    leuart,
    pac::emu::vals::Dcdcmode,
    timer::{self, ChannelPin},
    timer_le::{self, OutPin},
    usart::{
        self, RxPin, TxPin,
        spi::{ClkPin, CsPin},
        uart::{CtsPin, RtsPin},
    },
};
use peripherals::*;

// ==== Peripheral singletons ====

peripherals_definition!(
    Acmp0,
    Acmp1,
    Acmp2,
    Acmp3,
    Adc0,
    Adc1,
    Can0,
    Can1,
    Cmu,
    Crypto0,
    Cryotimer,
    Csen,
    Ebi,
    Emu,
    Eth,
    Fpueh,
    Gpcrc,
    Gpio,
    I2c0,
    I2c1,
    I2c2,
    Idac0,
    Lcd,
    Ldma,
    Lesense,
    LeTimer0,
    LeTimer1,
    LeUart0,
    LeUart1,
    Msc,
    Pcnt0,
    Pcnt1,
    Pcnt2,
    Prs,
    Qspi0,
    Rmu,
    Rtc,
    Rtcc,
    Sdio,
    Smu,
    Timer0,
    Timer1,
    Timer2,
    Timer3,
    Timer4,
    Timer5,
    Timer6,
    Trng0,
    Uart0,
    Uart1,
    Usart0,
    Usart1,
    Usart2,
    Usart3,
    Usart4,
    Usart5,
    Usb,
    Vdac0,
    Wdog0,
    Wdog1,
    WTimer0,
    WTimer1,
    WTimer2,
    WTimer3,
    // Every pin of the chip, even the ones which the package doesn't bond out, so that the pin tables of the drivers
    // don't depend on the package
    PA0,
    PA1,
    PA2,
    PA3,
    PA4,
    PA5,
    PA6,
    PA7,
    PA8,
    PA9,
    PA10,
    PA11,
    PA12,
    PA13,
    PA14,
    PA15,
    PB0,
    PB1,
    PB2,
    PB3,
    PB4,
    PB5,
    PB6,
    PB7,
    PB8,
    PB9,
    PB10,
    PB11,
    PB12,
    PB13,
    PB14,
    PB15,
    PC0,
    PC1,
    PC2,
    PC3,
    PC4,
    PC5,
    PC6,
    PC7,
    PC8,
    PC9,
    PC10,
    PC11,
    PC12,
    PC13,
    PC14,
    PC15,
    PD0,
    PD1,
    PD2,
    PD3,
    PD4,
    PD5,
    PD6,
    PD7,
    PD8,
    PD9,
    PD10,
    PD11,
    PD12,
    PD13,
    PD14,
    PD15,
    PE0,
    PE1,
    PE2,
    PE3,
    PE4,
    PE5,
    PE6,
    PE7,
    PE8,
    PE9,
    PE10,
    PE11,
    PE12,
    PE13,
    PE14,
    PE15,
    PF0,
    PF1,
    PF2,
    PF3,
    PF4,
    PF5,
    PF6,
    PF7,
    PF8,
    PF9,
    PF10,
    PF11,
    PF12,
    PF13,
    PF14,
    PF15,
    PG0,
    PG1,
    PG2,
    PG3,
    PG4,
    PG5,
    PG6,
    PG7,
    PG8,
    PG9,
    PG10,
    PG11,
    PG12,
    PG13,
    PG14,
    PG15,
    PH0,
    PH1,
    PH2,
    PH3,
    PH4,
    PH5,
    PH6,
    PH7,
    PH8,
    PH9,
    PH10,
    PH11,
    PH12,
    PH13,
    PH14,
    PH15,
    PI0,
    PI1,
    PI2,
    PI3,
    PI4,
    PI5,
    PI6,
    PI7,
    PI8,
    PI9,
    PI10,
    PI11,
    PI12,
    PI13,
    PI14,
    PI15,
    // External interrupts
    Exti0,
    Exti1,
    Exti2,
    Exti3,
    Exti4,
    Exti5,
    Exti6,
    Exti7,
    Exti8,
    Exti9,
    Exti10,
    Exti11,
    Exti12,
    Exti13,
    Exti14,
    Exti15,
    // The debug pins, released as GPIO pins with `gpio::debug::release`
    #[cfg(feature = "use_debug_pins_as_gpio")]
    DebugPins,
);

peripherals_struct!(
    Acmp0,
    Acmp1,
    Acmp2,
    Acmp3,
    Adc0,
    Adc1,
    Can0,
    Can1,
    Cmu,
    Crypto0,
    Cryotimer,
    Csen,
    Ebi,
    Emu,
    #[cfg(any(line = "4", line = "8"))]
    Eth,
    Fpueh,
    Gpcrc,
    Gpio,
    I2c0,
    I2c1,
    I2c2,
    Idac0,
    #[cfg(not(line = "1"))]
    Lcd,
    Ldma,
    Lesense,
    // Only there if the embassy time driver doesn't use it
    #[cfg(not(feature = "_timdrv-letim0"))]
    LeTimer0,
    LeTimer1,
    LeUart0,
    LeUart1,
    Msc,
    Pcnt0,
    Pcnt1,
    Pcnt2,
    Prs,
    #[cfg(any(line = "4", line = "8"))]
    Qspi0,
    Rmu,
    Rtc,
    // Only there if the embassy time driver doesn't use it
    #[cfg(not(feature = "_timdrv-rtcc"))]
    Rtcc,
    #[cfg(any(line = "4", line = "8"))]
    Sdio,
    Smu,
    Timer0,
    Timer1,
    Timer2,
    Timer3,
    Timer4,
    Timer5,
    Timer6,
    Trng0,
    Uart0,
    Uart1,
    Usart0,
    Usart1,
    Usart2,
    Usart3,
    Usart4,
    Usart5,
    #[cfg(any(line = "4", line = "8"))]
    Usb,
    Vdac0,
    Wdog0,
    Wdog1,
    WTimer0,
    WTimer1,
    WTimer2,
    WTimer3,
    // External interrupts
    Exti0,
    Exti1,
    Exti2,
    Exti3,
    Exti4,
    Exti5,
    Exti6,
    Exti7,
    Exti8,
    Exti9,
    Exti10,
    Exti11,
    Exti12,
    Exti13,
    Exti14,
    Exti15,
    #[cfg(feature = "use_debug_pins_as_gpio")]
    DebugPins;
    // The pins which the package has. The debug pins PF0, PF1, PF2 and PF5 come from `gpio::debug` instead
    PA0 PA1 PA2 PA3 PA4 PA5 PA6 PA7 PA8 PA9 PA10 PA11 PA12 PA13 PA14 PA15
    PB0 PB1 PB2 PB3 PB4 PB5 PB6 PB7 PB8 PB9 PB10 PB11 PB12 PB13 PB14 PB15
    PC0 PC1 PC2 PC3 PC4 PC5 PC6 PC7 PC8 PC9 PC10 PC11 PC12 PC13 PC14 PC15
    PD0 PD1 PD2 PD3 PD4 PD5 PD6 PD7 PD8 PD9 PD10 PD11 PD12 PD13 PD14 PD15
    PE0 PE1 PE2 PE3 PE4 PE5 PE6 PE7 PE8 PE9 PE10 PE11 PE12 PE13 PE14 PE15
    PF3 PF4 PF6 PF7 PF8 PF9 PF10 PF11 PF12 PF13 PF14 PF15
    PG0 PG1 PG2 PG3 PG4 PG5 PG6 PG7 PG8 PG9 PG10 PG11 PG12 PG13 PG14 PG15
    PH0 PH1 PH2 PH3 PH4 PH5 PH6 PH7 PH8 PH9 PH10 PH11 PH12 PH13 PH14 PH15
    PI0 PI1 PI2 PI3 PI4 PI5 PI6 PI7 PI8 PI9 PI10 PI11 PI12 PI13 PI14 PI15
);

// ==== Interrupts ====

embassy_hal_internal::interrupt_mod!(
    ACMP0, ACMP2, ADC0, ADC1, CAN0, CAN1, CMU, CRYOTIMER, CRYPTO0, CSEN, EBI, EMU, ETH, FPUEH,
    GPIO_EVEN, GPIO_ODD, I2C0, I2C1, I2C2, IDAC0, LCD, LDMA, LESENSE, LETIMER0, LETIMER1, LEUART0,
    LEUART1, MSC, PCNT0, PCNT1, PCNT2, QSPI0, RTC, RTCC, SDIO, SMU, TIMER0, TIMER1, TIMER2, TIMER3,
    TIMER4, TIMER5, TIMER6, TRNG0, UART0_RX, UART0_TX, UART1_RX, UART1_TX, USART0_RX, USART0_TX,
    USART1_RX, USART1_TX, USART2_RX, USART2_TX, USART3_RX, USART3_TX, USART4_RX, USART4_TX,
    USART5_RX, USART5_TX, USB, VDAC0, WDOG0, WDOG1, WTIMER0, WTIMER1, WTIMER2, WTIMER3,
);

// ==== Clocks ====

/// Highest frequencies of `HFCLK` for 0, 1 and 2 wait states of the flash. Above them, three are needed. (RM 10.3.3)
pub(crate) const FLASH_WAIT_STATES: [u32; 3] = [18_000_000, 36_000_000, 54_000_000];

/// Whether `RTCC_LOCK` is written while the clock of the RTCC is off: these chips don't have the errata RTCC_E203, and ignore the write without the clock
pub(crate) const RTCC_LOCK_WITHOUT_CLOCK: bool = false;

/// Enable the wait state of the RAM if the given frequency of `HFCLK` needs it (RM 10.3.3)
pub(crate) fn set_ram_wait_states(hf_clk: u32) {
    let wait = hf_clk > 38_000_000;
    // With `RAMxPREFETCHEN` instead of `RAMxWSEN`, bursts would only wait once, but it doesn't work together with the
    // ECC (errata MSC_E202, called CORE_E204 before)
    crate::pac::MSC.ramctrl().modify(|w| {
        w.set_ram_wsen(0, wait);
        w.set_ram_wsen(1, wait);
        w.set_ram_wsen(2, wait);
    });
}

/// Set the divider of the clocks of the high frequency peripherals, minus 1
///
/// Some peripherals have a clock with its own divider: TIMER0 and USART2 (`HFPERBCLK`), and the ones which are also
/// analog, such as the ACMPs (`HFPERCCLK`). All of them get the same frequency.
pub(crate) fn set_hf_per_prescaler(cmu: crate::pac::cmu::Cmu, prescaler: u16) {
    use crate::pac::cmu::vals::HfperprescPresc;
    let prescaler = HfperprescPresc::from_bits(prescaler);
    cmu.hfperpresc().write(|w| w.set_presc(prescaler));
    cmu.hfperprescb().write(|w| w.set_presc(prescaler));
    cmu.hfperprescc().write(|w| w.set_presc(prescaler));
}

/// Divider of the bus clock
pub(crate) fn hf_bus_divider(cmu: crate::pac::cmu::Cmu) -> u32 {
    u32::from(cmu.hfbuspresc().read().presc().to_bits()) + 1
}

/// Number of the first UART, after the USARTs
const FIRST_UART: usize = 6;

/// Whether the clock of a USART or UART is on
pub(crate) fn usart_clock(cmu: crate::pac::cmu::Cmu, index: usize) -> bool {
    match index.checked_sub(FIRST_UART) {
        None => cmu.hfperclken0().read().usart(index),
        Some(uart) => cmu.hfperclken1().read().uart(uart),
    }
}

/// Turn the clock of a USART or UART on or off
pub(crate) fn set_usart_clock(cmu: crate::pac::cmu::Cmu, index: usize, enabled: bool) {
    match index.checked_sub(FIRST_UART) {
        None => cmu.hfperclken0().modify(|w| w.set_usart(index, enabled)),
        Some(uart) => cmu.hfperclken1().modify(|w| w.set_uart(uart, enabled)),
    }
}

/// Whether the clock of the capacitive sense module is on
pub(crate) fn csen_clock(cmu: crate::pac::cmu::Cmu) -> bool {
    cmu.hfperclken1().read().csen()
}

/// Turn the clock of the capacitive sense module on or off
pub(crate) fn set_csen_clock(cmu: crate::pac::cmu::Cmu, enabled: bool) {
    cmu.hfperclken1().modify(|w| w.set_csen(enabled));
}

// ==== Energy modes ====

/// EM2 and EM3 need no workaround, as long as the HAL doesn't scale the voltage (errata EMU_E220)
pub(crate) fn init_emu() {}

// ==== Supply voltage ====

/// The registers of the supply are never locked
pub(crate) fn unlock_supply() {}

/// Supply the digital part of the chip from `DVDD` instead of `AVDD`, which can only supply 20 mA (RM 9.3.7)
///
/// The hardware waits until the DC-DC converter supplies `DVDD`, unless it has to happen immediately.
pub(crate) fn supply_from_dvdd(immediately: bool) {
    let register = crate::pac::EMU.pwrctrl();
    register.modify(|w| w.set_immediatepwrswitch(immediately));
    register.modify(|w| w.set_regpwrsel(true));
}

/// Go back to the state after a power-on, where the digital part of the chip gets its supply from `AVDD` (RM 9.3.4.1)
pub(crate) fn reset_supply() {
    let register = crate::pac::EMU.pwrctrl();
    register.modify(|w| w.set_immediatepwrswitch(true));
    register.modify(|w| w.set_regpwrsel(false));
    supply::set_mode(Dcdcmode::Off);
    supply::limit_bypass_current(false);
}

// ==== Peripheral instances ====

// Two comparators share an interrupt
acmp::impl_instances!(
    Acmp0: ACMP0, 0, ACMP0;
    Acmp1: ACMP1, 1, ACMP0;
    Acmp2: ACMP2, 2, ACMP2;
    Acmp3: ACMP3, 3, ACMP2;
);

i2c::impl_instances!(
    I2c0: I2C0, 0, I2C0, I2c0TxBl, I2c0RxDataAvl;
    I2c1: I2C1, 1, I2C1, I2c1TxBl, I2c1RxDataAvl;
    I2c2: I2C2, 2, I2C2, I2c2TxBl, I2c2RxDataAvl;
);

// The WTIMERs, which count 32 bits, have no driver yet
timer::impl_instances!(
    Timer0: TIMER0, 0, Channels3;
    Timer1: TIMER1, 1, Channels4;
    Timer2: TIMER2, 2, Channels3;
    Timer3: TIMER3, 3, Channels3;
    Timer4: TIMER4, 4, Channels3;
    Timer5: TIMER5, 5, Channels3;
    Timer6: TIMER6, 6, Channels3;
);

timer_le::impl_instances!(
    LeTimer0: LETIMER0, 0;
    LeTimer1: LETIMER1, 1;
);
leuart::impl_instances!(
    LeUart0: LEUART0, 0, LeUart0TxBl, LeUart0RxDataAvl;
    LeUart1: LEUART1, 1, LeUart1TxBl, LeUart1RxDataAvl;
);

usart::impl_instances!(
    Usart0: USART0, 0, USART0_TX, USART0_RX, Usart0TxBl, Usart0RxDataAvl, Irda;
    Usart1: USART1, 1, USART1_TX, USART1_RX, Usart1TxBl, Usart1RxDataAvl, I2s;
    Usart2: USART2, 2, USART2_TX, USART2_RX, Usart2TxBl, Usart2RxDataAvl, Irda;
    Usart3: USART3, 3, USART3_TX, USART3_RX, Usart3TxBl, Usart3RxDataAvl, I2s;
    Usart4: USART4, 4, USART4_TX, USART4_RX, Usart4TxBl, Usart4RxDataAvl, I2s;
    Usart5: USART5, 5, USART5_TX, USART5_RX, Usart5TxBl, Usart5RxDataAvl, None;
    Uart0: UART0, 6, UART0_TX, UART0_RX, Uart0TxBl, Uart0RxDataAvl, None;
    Uart1: UART1, 7, UART1_TX, UART1_RX, Uart1TxBl, Uart1RxDataAvl, None;
);
// The UARTs can't be used as SPI
usart::spi::impl_instances!(Usart0 Usart1 Usart2 Usart3 Usart4 Usart5);

// ==== GPIO ====

/// Define the ports
macro_rules! gpio_ports {
    ($define:ident) => {
        $define!(
            port_a: A 'A' = 0,
            port_b: B 'B' = 1,
            port_c: C 'C' = 2,
            port_d: D 'D' = 3,
            port_e: E 'E' = 4,
            port_f: F 'F' = 5,
            port_g: G 'G' = 6,
            port_h: H 'H' = 7,
            port_i: I 'I' = 8,
        );
    };
}
pub(crate) use gpio_ports;

/// Define the debug pins: `PF0`, `PF1`, `PF2`, and this one for `TDI`
#[cfg(feature = "use_debug_pins_as_gpio")]
macro_rules! gpio_debug_pins {
    ($define:ident) => {
        $define!(PF5 5);
    };
}
#[cfg(feature = "use_debug_pins_as_gpio")]
pub(crate) use gpio_debug_pins;

crate::gpio::impl_pins!(
    (PA0, A, 0, Group0),
    (PA1, A, 1, Group0),
    (PA2, A, 2, Group0),
    (PA3, A, 3, Group0),
    (PA4, A, 4, Group1),
    (PA5, A, 5, Group1),
    (PA6, A, 6, Group1),
    (PA7, A, 7, Group1),
    (PA8, A, 8, Group2),
    (PA9, A, 9, Group2),
    (PA10, A, 10, Group2),
    (PA11, A, 11, Group2),
    (PA12, A, 12, Group3),
    (PA13, A, 13, Group3),
    (PA14, A, 14, Group3),
    (PA15, A, 15, Group3),
    (PB0, B, 0, Group0),
    (PB1, B, 1, Group0),
    (PB2, B, 2, Group0),
    (PB3, B, 3, Group0),
    (PB4, B, 4, Group1),
    (PB5, B, 5, Group1),
    (PB6, B, 6, Group1),
    (PB7, B, 7, Group1),
    (PB8, B, 8, Group2),
    (PB9, B, 9, Group2),
    (PB10, B, 10, Group2),
    (PB11, B, 11, Group2),
    (PB12, B, 12, Group3),
    (PB13, B, 13, Group3),
    (PB14, B, 14, Group3),
    (PB15, B, 15, Group3),
    (PC0, C, 0, Group0),
    (PC1, C, 1, Group0),
    (PC2, C, 2, Group0),
    (PC3, C, 3, Group0),
    (PC4, C, 4, Group1),
    (PC5, C, 5, Group1),
    (PC6, C, 6, Group1),
    (PC7, C, 7, Group1),
    (PC8, C, 8, Group2),
    (PC9, C, 9, Group2),
    (PC10, C, 10, Group2),
    (PC11, C, 11, Group2),
    (PC12, C, 12, Group3),
    (PC13, C, 13, Group3),
    (PC14, C, 14, Group3),
    (PC15, C, 15, Group3),
    (PD0, D, 0, Group0),
    (PD1, D, 1, Group0),
    (PD2, D, 2, Group0),
    (PD3, D, 3, Group0),
    (PD4, D, 4, Group1),
    (PD5, D, 5, Group1),
    (PD6, D, 6, Group1),
    (PD7, D, 7, Group1),
    (PD8, D, 8, Group2),
    (PD9, D, 9, Group2),
    (PD10, D, 10, Group2),
    (PD11, D, 11, Group2),
    (PD12, D, 12, Group3),
    (PD13, D, 13, Group3),
    (PD14, D, 14, Group3),
    (PD15, D, 15, Group3),
    (PE0, E, 0, Group0),
    (PE1, E, 1, Group0),
    (PE2, E, 2, Group0),
    (PE3, E, 3, Group0),
    (PE4, E, 4, Group1),
    (PE5, E, 5, Group1),
    (PE6, E, 6, Group1),
    (PE7, E, 7, Group1),
    (PE8, E, 8, Group2),
    (PE9, E, 9, Group2),
    (PE10, E, 10, Group2),
    (PE11, E, 11, Group2),
    (PE12, E, 12, Group3),
    (PE13, E, 13, Group3),
    (PE14, E, 14, Group3),
    (PE15, E, 15, Group3),
    (PF0, F, 0, Group0),
    (PF1, F, 1, Group0),
    (PF2, F, 2, Group0),
    (PF3, F, 3, Group0),
    (PF4, F, 4, Group1),
    (PF5, F, 5, Group1),
    (PF6, F, 6, Group1),
    (PF7, F, 7, Group1),
    (PF8, F, 8, Group2),
    (PF9, F, 9, Group2),
    (PF10, F, 10, Group2),
    (PF11, F, 11, Group2),
    (PF12, F, 12, Group3),
    (PF13, F, 13, Group3),
    (PF14, F, 14, Group3),
    (PF15, F, 15, Group3),
    (PG0, G, 0, Group0),
    (PG1, G, 1, Group0),
    (PG2, G, 2, Group0),
    (PG3, G, 3, Group0),
    (PG4, G, 4, Group1),
    (PG5, G, 5, Group1),
    (PG6, G, 6, Group1),
    (PG7, G, 7, Group1),
    (PG8, G, 8, Group2),
    (PG9, G, 9, Group2),
    (PG10, G, 10, Group2),
    (PG11, G, 11, Group2),
    (PG12, G, 12, Group3),
    (PG13, G, 13, Group3),
    (PG14, G, 14, Group3),
    (PG15, G, 15, Group3),
    (PH0, H, 0, Group0),
    (PH1, H, 1, Group0),
    (PH2, H, 2, Group0),
    (PH3, H, 3, Group0),
    (PH4, H, 4, Group1),
    (PH5, H, 5, Group1),
    (PH6, H, 6, Group1),
    (PH7, H, 7, Group1),
    (PH8, H, 8, Group2),
    (PH9, H, 9, Group2),
    (PH10, H, 10, Group2),
    (PH11, H, 11, Group2),
    (PH12, H, 12, Group3),
    (PH13, H, 13, Group3),
    (PH14, H, 14, Group3),
    (PH15, H, 15, Group3),
    (PI0, I, 0, Group0),
    (PI1, I, 1, Group0),
    (PI2, I, 2, Group0),
    (PI3, I, 3, Group0),
    (PI4, I, 4, Group1),
    (PI5, I, 5, Group1),
    (PI6, I, 6, Group1),
    (PI7, I, 7, Group1),
    (PI8, I, 8, Group2),
    (PI9, I, 9, Group2),
    (PI10, I, 10, Group2),
    (PI11, I, 11, Group2),
    (PI12, I, 12, Group3),
    (PI13, I, 13, Group3),
    (PI14, I, 14, Group3),
    (PI15, I, 15, Group3),
);

// ==== DMA ====

/// Define the DMA channels
macro_rules! dma_channels {
    ($define:ident) => {
        $define!(
            ch0: Ch0 = 0,
            ch1: Ch1 = 1,
            ch2: Ch2 = 2,
            ch3: Ch3 = 3,
            ch4: Ch4 = 4,
            ch5: Ch5 = 5,
            ch6: Ch6 = 6,
            ch7: Ch7 = 7,
            ch8: Ch8 = 8,
            ch9: Ch9 = 9,
            ch10: Ch10 = 10,
            ch11: Ch11 = 11,
            ch12: Ch12 = 12,
            ch13: Ch13 = 13,
            ch14: Ch14 = 14,
            ch15: Ch15 = 15,
            ch16: Ch16 = 16,
            ch17: Ch17 = 17,
            ch18: Ch18 = 18,
            ch19: Ch19 = 19,
            ch20: Ch20 = 20,
            ch21: Ch21 = 21,
            ch22: Ch22 = 22,
            ch23: Ch23 = 23,
        );
    };
}
pub(crate) use dma_channels;

/// Define the peripheral requests of the DMA, with the values of `SOURCESEL` and `SIGSEL` in `LDMA_CHx_REQSEL`
macro_rules! dma_requests {
    ($define:ident) => {
        $define!(
            PrsReq0 "PRS `REQ0`" = 1, 0;
            PrsReq1 "PRS `REQ1`" = 1, 1;
            Adc0Single "ADC0 `SINGLE`" = 8, 0;
            Adc0Scan "ADC0 `SCAN`" = 8, 1;
            Adc1Single "ADC1 `SINGLE`" = 9, 0;
            Adc1Scan "ADC1 `SCAN`" = 9, 1;
            Vdac0Ch0 "VDAC0 `CH0`" = 10, 0;
            Vdac0Ch1 "VDAC0 `CH1`" = 10, 1;
            Usart0RxDataAvl "USART0 `RXDATAV`" = 12, 0;
            Usart0TxBl "USART0 `TXBL`" = 12, 1;
            Usart0TxEmpty "USART0 `TXEMPTY`" = 12, 2;
            Usart1RxDataAvl "USART1 `RXDATAV`" = 13, 0;
            Usart1TxBl "USART1 `TXBL`" = 13, 1;
            Usart1TxEmpty "USART1 `TXEMPTY`" = 13, 2;
            Usart1RxDataAvlRight "USART1 `RXDATAVRIGHT`" = 13, 3;
            Usart1TxBlRight "USART1 `TXBLRIGHT`" = 13, 4;
            Usart2RxDataAvl "USART2 `RXDATAV`" = 14, 0;
            Usart2TxBl "USART2 `TXBL`" = 14, 1;
            Usart2TxEmpty "USART2 `TXEMPTY`" = 14, 2;
            Usart3RxDataAvl "USART3 `RXDATAV`" = 15, 0;
            Usart3TxBl "USART3 `TXBL`" = 15, 1;
            Usart3TxEmpty "USART3 `TXEMPTY`" = 15, 2;
            Usart3RxDataAvlRight "USART3 `RXDATAVRIGHT`" = 15, 3;
            Usart3TxBlRight "USART3 `TXBLRIGHT`" = 15, 4;
            Usart4RxDataAvl "USART4 `RXDATAV`" = 16, 0;
            Usart4TxBl "USART4 `TXBL`" = 16, 1;
            Usart4TxEmpty "USART4 `TXEMPTY`" = 16, 2;
            Usart4RxDataAvlRight "USART4 `RXDATAVRIGHT`" = 16, 3;
            Usart4TxBlRight "USART4 `TXBLRIGHT`" = 16, 4;
            Usart5RxDataAvl "USART5 `RXDATAV`" = 17, 0;
            Usart5TxBl "USART5 `TXBL`" = 17, 1;
            Usart5TxEmpty "USART5 `TXEMPTY`" = 17, 2;
            Uart0RxDataAvl "UART0 `RXDATAV`" = 18, 0;
            Uart0TxBl "UART0 `TXBL`" = 18, 1;
            Uart0TxEmpty "UART0 `TXEMPTY`" = 18, 2;
            Uart1RxDataAvl "UART1 `RXDATAV`" = 19, 0;
            Uart1TxBl "UART1 `TXBL`" = 19, 1;
            Uart1TxEmpty "UART1 `TXEMPTY`" = 19, 2;
            LeUart0RxDataAvl "LEUART0 `RXDATAV`" = 20, 0;
            LeUart0TxBl "LEUART0 `TXBL`" = 20, 1;
            LeUart0TxEmpty "LEUART0 `TXEMPTY`" = 20, 2;
            LeUart1RxDataAvl "LEUART1 `RXDATAV`" = 21, 0;
            LeUart1TxBl "LEUART1 `TXBL`" = 21, 1;
            LeUart1TxEmpty "LEUART1 `TXEMPTY`" = 21, 2;
            I2c0RxDataAvl "I2C0 `RXDATAV`" = 22, 0;
            I2c0TxBl "I2C0 `TXBL`" = 22, 1;
            I2c1RxDataAvl "I2C1 `RXDATAV`" = 23, 0;
            I2c1TxBl "I2C1 `TXBL`" = 23, 1;
            I2c2RxDataAvl "I2C2 `RXDATAV`" = 24, 0;
            I2c2TxBl "I2C2 `TXBL`" = 24, 1;
            Timer0UfOf "TIMER0 `UFOF`" = 25, 0;
            Timer0Cc0 "TIMER0 `CC0`" = 25, 1;
            Timer0Cc1 "TIMER0 `CC1`" = 25, 2;
            Timer0Cc2 "TIMER0 `CC2`" = 25, 3;
            Timer1UfOf "TIMER1 `UFOF`" = 26, 0;
            Timer1Cc0 "TIMER1 `CC0`" = 26, 1;
            Timer1Cc1 "TIMER1 `CC1`" = 26, 2;
            Timer1Cc2 "TIMER1 `CC2`" = 26, 3;
            Timer1Cc3 "TIMER1 `CC3`" = 26, 4;
            Timer2UfOf "TIMER2 `UFOF`" = 27, 0;
            Timer2Cc0 "TIMER2 `CC0`" = 27, 1;
            Timer2Cc1 "TIMER2 `CC1`" = 27, 2;
            Timer2Cc2 "TIMER2 `CC2`" = 27, 3;
            Timer3UfOf "TIMER3 `UFOF`" = 28, 0;
            Timer3Cc0 "TIMER3 `CC0`" = 28, 1;
            Timer3Cc1 "TIMER3 `CC1`" = 28, 2;
            Timer3Cc2 "TIMER3 `CC2`" = 28, 3;
            Timer4UfOf "TIMER4 `UFOF`" = 29, 0;
            Timer4Cc0 "TIMER4 `CC0`" = 29, 1;
            Timer4Cc1 "TIMER4 `CC1`" = 29, 2;
            Timer4Cc2 "TIMER4 `CC2`" = 29, 3;
            Timer5UfOf "TIMER5 `UFOF`" = 30, 0;
            Timer5Cc0 "TIMER5 `CC0`" = 30, 1;
            Timer5Cc1 "TIMER5 `CC1`" = 30, 2;
            Timer5Cc2 "TIMER5 `CC2`" = 30, 3;
            Timer6UfOf "TIMER6 `UFOF`" = 31, 0;
            Timer6Cc0 "TIMER6 `CC0`" = 31, 1;
            Timer6Cc1 "TIMER6 `CC1`" = 31, 2;
            Timer6Cc2 "TIMER6 `CC2`" = 31, 3;
            WTimer0UfOf "WTIMER0 `UFOF`" = 32, 0;
            WTimer0Cc0 "WTIMER0 `CC0`" = 32, 1;
            WTimer0Cc1 "WTIMER0 `CC1`" = 32, 2;
            WTimer0Cc2 "WTIMER0 `CC2`" = 32, 3;
            WTimer1UfOf "WTIMER1 `UFOF`" = 33, 0;
            WTimer1Cc0 "WTIMER1 `CC0`" = 33, 1;
            WTimer1Cc1 "WTIMER1 `CC1`" = 33, 2;
            WTimer1Cc2 "WTIMER1 `CC2`" = 33, 3;
            WTimer1Cc3 "WTIMER1 `CC3`" = 33, 4;
            WTimer2UfOf "WTIMER2 `UFOF`" = 34, 0;
            WTimer2Cc0 "WTIMER2 `CC0`" = 34, 1;
            WTimer2Cc1 "WTIMER2 `CC1`" = 34, 2;
            WTimer2Cc2 "WTIMER2 `CC2`" = 34, 3;
            WTimer3UfOf "WTIMER3 `UFOF`" = 35, 0;
            WTimer3Cc0 "WTIMER3 `CC0`" = 35, 1;
            WTimer3Cc1 "WTIMER3 `CC1`" = 35, 2;
            WTimer3Cc2 "WTIMER3 `CC2`" = 35, 3;
            MscWData "MSC `WDATA`" = 48, 0;
            Crypto0Data0Wr "CRYPTO0 `DATA0WR`" = 49, 0;
            Crypto0Data0XWr "CRYPTO0 `DATA0XWR`" = 49, 1;
            Crypto0Data0Rd "CRYPTO0 `DATA0RD`" = 49, 2;
            Crypto0Data1Wr "CRYPTO0 `DATA1WR`" = 49, 3;
            Crypto0Data1Rd "CRYPTO0 `DATA1RD`" = 49, 4;
            EbiPxl0Empty "EBI `PXL0EMPTY`" = 50, 0;
            EbiPxl1Empty "EBI `PXL1EMPTY`" = 50, 1;
            EbiPxlFull "EBI `PXLFULL`" = 50, 2;
            EbiDdEmpty "EBI `DDEMPTY`" = 50, 3;
            EbiVSync "EBI `VSYNC`" = 50, 4;
            EbiHSync "EBI `HSYNC`" = 50, 5;
            CsenData "CSEN `DATA`" = 61, 0;
            CsenBsln "CSEN `BSLN`" = 61, 1;
            LesenseBufDataAvl "LESENSE `BUFDATAV`" = 62, 0;
        );
    };
}
pub(crate) use dma_requests;

// ==== PRS ====

/// Define the PRS channels
macro_rules! prs_channels {
    ($define:ident) => {
        $define!(
            ch0: Ch0 = 0,
            ch1: Ch1 = 1,
            ch2: Ch2 = 2,
            ch3: Ch3 = 3,
            ch4: Ch4 = 4,
            ch5: Ch5 = 5,
            ch6: Ch6 = 6,
            ch7: Ch7 = 7,
            ch8: Ch8 = 8,
            ch9: Ch9 = 9,
            ch10: Ch10 = 10,
            ch11: Ch11 = 11,
            ch12: Ch12 = 12,
            ch13: Ch13 = 13,
            ch14: Ch14 = 14,
            ch15: Ch15 = 15,
            ch16: Ch16 = 16,
            ch17: Ch17 = 17,
            ch18: Ch18 = 18,
            ch19: Ch19 = 19,
            ch20: Ch20 = 20,
            ch21: Ch21 = 21,
            ch22: Ch22 = 22,
            ch23: Ch23 = 23,
        );
    };
}
pub(crate) use prs_channels;

/// Define the peripherals which can be the source of a PRS channel, besides the GPIO and the other channels
macro_rules! prs_sources {
    ($define:ident) => {
        $define!(
            /// Analog Comparator 0
            Acmp0,
            /// Analog Comparator 1
            Acmp1,
            /// Analog Comparator 2
            Acmp2,
            /// Analog Comparator 3
            Acmp3,
            /// Analog to Digital Converter 0
            Adc0(signal: AdcSignal),
            /// Analog to Digital Converter 1
            Adc1(signal: AdcSignal),
            /// Universal Synchronous/Asynchronous Receiver/Transmitter 0
            Usart0(signal: UsartIrdaSignal),
            /// Universal Synchronous/Asynchronous Receiver/Transmitter 1
            Usart1(signal: UsartSignal),
            /// Universal Synchronous/Asynchronous Receiver/Transmitter 2
            Usart2(signal: UsartIrdaSignal),
            /// Universal Synchronous/Asynchronous Receiver/Transmitter 3
            Usart3(signal: UsartSignal),
            /// Universal Synchronous/Asynchronous Receiver/Transmitter 4
            Usart4(signal: UsartSignal),
            /// Universal Synchronous/Asynchronous Receiver/Transmitter 5
            Usart5(signal: UsartSignal),
            /// Universal Asynchronous Receiver/Transmitter 0
            Uart0(signal: UsartSignal),
            /// Universal Asynchronous Receiver/Transmitter 1
            Uart1(signal: UsartSignal),
            /// Timer 0
            Timer0(signal: TimerSignal),
            /// Timer 1
            Timer1(signal: TimerSignal4),
            /// Timer 2
            Timer2(signal: TimerSignal),
            /// Timer 3
            Timer3(signal: TimerSignal),
            /// Timer 4
            Timer4(signal: TimerSignal),
            /// Timer 5
            Timer5(signal: TimerSignal),
            /// Timer 6
            Timer6(signal: TimerSignal),
            /// Wide Timer 0
            Wtimer0(signal: TimerSignal),
            /// Wide Timer 1
            Wtimer1(signal: TimerSignal4),
            /// Wide Timer 2
            Wtimer2(signal: TimerSignal),
            /// Wide Timer 3
            Wtimer3(signal: TimerSignal),
            /// Real-Time Counter and Calendar
            Rtcc(signal: rtcc::ChannelId),
            /// Low Energy Timer 0
            Letimer0(signal: timer_le::ChannelId),
            /// Low Energy Timer 1
            Letimer1(signal: timer_le::ChannelId),
            /// Pulse Counter 0
            Pcnt0(signal: PcntSignal),
            /// Pulse Counter 1
            Pcnt1(signal: PcntSignal),
            /// Pulse Counter 2
            Pcnt2(signal: PcntSignal),
            /// Cryotimer period
            Cryotimer,
            /// Clock Management Unit
            Cmu(signal: cmu::ClkOutId),
            /// Core
            Cm4,
        );
    };
}
pub(crate) use prs_sources;

// ==== Routing locations of the pins (alternate functions in the datasheet) ====

impl_locations!(ChannelPin<Timer0, 0> => [
    0 PA0, 1 PF6, 2 PD1, 3 PB6, 4 PF0, 5 PC4, 6 PA8, 7 PA1,
]);
impl_locations!(ChannelPin<Timer0, 1> => [
    0 PA1, 1 PF7, 2 PD2, 3 PC0, 4 PF1, 5 PC5, 6 PA9, 7 PA0,
]);
impl_locations!(ChannelPin<Timer0, 2> => [
    0 PA2, 1 PF8, 2 PD3, 3 PC1, 4 PF2, 5 PA7, 6 PA10, 7 PA13,
]);
impl_locations!(ChannelPin<Timer1, 0> => [
    0 PC13, 1 PE10, 2 PB0, 3 PB7, 4 PD6, 5 PF2, 6 PF13, 7 PI6,
]);
impl_locations!(ChannelPin<Timer1, 1> => [
    0 PC14, 1 PE11, 2 PB1, 3 PB8, 4 PD7, 5 PF3, 6 PF14, 7 PI7,
]);
impl_locations!(ChannelPin<Timer1, 2> => [
    0 PC15, 1 PE12, 2 PB2, 3 PB11, 4 PC13, 5 PF4, 6 PF15, 7 PI8,
]);
impl_locations!(ChannelPin<Timer1, 3> => [
    0 PC12, 1 PE13, 2 PB3, 3 PB12, 4 PC14, 5 PF12, 6 PF5, 7 PI9,
]);
impl_locations!(ChannelPin<Timer2, 0> => [
    0 PA8, 1 PA12, 2 PC8, 3 PF2, 4 PB6, 5 PC2, 6 PG8, 7 PG5,
]);
impl_locations!(ChannelPin<Timer2, 1> => [
    0 PA9, 1 PA13, 2 PC9, 3 PE12, 4 PC0, 5 PC3, 6 PG9, 7 PG6,
]);
impl_locations!(ChannelPin<Timer2, 2> => [
    0 PA10, 1 PA14, 2 PC10, 3 PE13, 4 PC1, 5 PC4, 6 PG10, 7 PG7,
]);
impl_locations!(ChannelPin<Timer3, 0> => [
    0 PE14, 1 PE0, 2 PE3, 3 PE5, 4 PA0, 5 PA3, 6 PA6, 7 PD15,
]);
impl_locations!(ChannelPin<Timer3, 1> => [
    0 PE15, 1 PE1, 2 PE4, 3 PE6, 4 PA1, 5 PA4, 6 PD13, 7 PB15,
]);
impl_locations!(ChannelPin<Timer3, 2> => [
    0 PA15, 1 PE2, 2 PE5, 3 PE7, 4 PA2, 5 PA5, 6 PD14, 7 PB0,
]);
impl_locations!(ChannelPin<Timer4, 0> => [
    0 PF3, 1 PF13, 2 PF5, 3 PI8, 4 PF6, 5 PF9, 6 PD11, 7 PE9,
]);
impl_locations!(ChannelPin<Timer4, 1> => [
    0 PF4, 1 PF14, 2 PI6, 3 PI9, 4 PF7, 5 PD9, 6 PD12, 7 PE10,
]);
impl_locations!(ChannelPin<Timer4, 2> => [
    0 PF12, 1 PF15, 2 PI7, 3 PI10, 4 PF8, 5 PD10, 6 PE8, 7 PE11,
]);
impl_locations!(ChannelPin<Timer5, 0> => [
    0 PE4, 1 PE7, 2 PH13, 3 PI0, 4 PC8, 5 PC11, 6 PC14, 7 PF12,
]);
impl_locations!(ChannelPin<Timer5, 1> => [
    0 PE5, 1 PH11, 2 PH14, 3 PI1, 4 PC9, 5 PC12, 6 PF10, 7 PF13,
]);
impl_locations!(ChannelPin<Timer5, 2> => [
    0 PE6, 1 PH12, 2 PH15, 3 PI2, 4 PC10, 5 PC13, 6 PF11, 7 PF14,
]);
impl_locations!(ChannelPin<Timer6, 0> => [
    0 PG0, 1 PG6, 2 PG12, 3 PH2, 4 PH8, 5 PB13, 6 PD1, 7 PD4,
]);
impl_locations!(ChannelPin<Timer6, 1> => [
    0 PG1, 1 PG7, 2 PG13, 3 PH3, 4 PH9, 5 PB14, 6 PD2, 7 PD5,
]);
impl_locations!(ChannelPin<Timer6, 2> => [
    0 PG2, 1 PG8, 2 PG14, 3 PH4, 4 PH10, 5 PD0, 6 PD3, 7 PD6,
]);
impl_locations!(OutPin<LeTimer0, 0> => [
    0 PD6, 1 PB11, 2 PF0, 3 PC4, 4 PE12, 5 PC14, 6 PA8, 7 PB9,
]);
impl_locations!(OutPin<LeTimer0, 1> => [
    0 PD7, 1 PB12, 2 PF1, 3 PC5, 4 PE13, 5 PC15, 6 PA9, 7 PB10,
]);
impl_locations!(OutPin<LeTimer1, 0> => [
    0 PA7, 1 PA11, 2 PA12, 3 PC2, 4 PB5, 5 PB2, 6 PG0, 7 PG2,
]);
impl_locations!(OutPin<LeTimer1, 1> => [
    0 PA6, 1 PA13, 2 PA14, 3 PC3, 4 PB6, 5 PB1, 6 PG1, 7 PG3,
]);
impl_locations!(leuart::TxPin<LeUart0> => [
    0 PD4, 1 PB13, 2 PE14, 3 PF0, 4 PF2, 5 PC14,
]);
impl_locations!(leuart::TxPin<LeUart1> => [
    0 PC6, 1 PA5, 2 PD2, 3 PB0, 4 PB4, 5 PH0,
]);
impl_locations!(leuart::RxPin<LeUart0> => [
    0 PD5, 1 PB14, 2 PE15, 3 PF1, 4 PA0, 5 PC15,
]);
impl_locations!(leuart::RxPin<LeUart1> => [
    0 PC7, 1 PA6, 2 PD3, 3 PB1, 4 PB5, 5 PH1,
]);
impl_locations!(ClkPin<Usart0> => [
    0 PE12, 1 PE5, 2 PC9, 3 PC15, 4 PB13, 5 PA12, 6 PG14,
]);
impl_locations!(ClkPin<Usart1> => [
    0 PB7, 1 PD2, 2 PF0, 3 PC15, 4 PC3, 5 PB11, 6 PE5,
]);
impl_locations!(ClkPin<Usart2> => [
    0 PC4, 1 PB5, 2 PA9, 3 PA15, 4 PF8, 5 PF2,
]);
impl_locations!(ClkPin<Usart3> => [
    0 PA2, 1 PD7, 2 PD4, 3 PG8, 4 PG2, 5 PI14,
]);
impl_locations!(ClkPin<Usart4> => [
    0 PC4, 1 PD11, 2 PI2, 3 PI8, 4 PH6,
]);
impl_locations!(ClkPin<Usart5> => [
    0 PB11, 1 PD13, 2 PF13, 3 PH12,
]);
impl_locations!(TxPin<Usart0> => [
    0 PE10, 1 PE7, 2 PC11, 3 PE13, 4 PB7, 5 PC0, 6 PG12,
]);
impl_locations!(TxPin<Usart1> => [
    0 PC0, 1 PD0, 2 PD7, 3 PF6, 4 PC1, 5 PF2, 6 PA14,
]);
impl_locations!(TxPin<Usart2> => [
    0 PC2, 1 PB3, 2 PA7, 3 PA13, 4 PF6, 5 PF0,
]);
impl_locations!(TxPin<Usart3> => [
    0 PA0, 1 PE6, 2 PB3, 3 PG6, 4 PG0, 5 PI12,
]);
impl_locations!(TxPin<Usart4> => [
    0 PB7, 1 PD9, 2 PI0, 3 PI6, 4 PH4,
]);
impl_locations!(TxPin<Usart5> => [
    0 PE8, 1 PA6, 2 PF15, 3 PH10,
]);
impl_locations!(RxPin<Usart0> => [
    0 PE11, 1 PE6, 2 PC10, 3 PE12, 4 PB8, 5 PC1, 6 PG13,
]);
impl_locations!(RxPin<Usart1> => [
    0 PC1, 1 PD1, 2 PD6, 3 PF7, 4 PC2, 5 PA0, 6 PA2,
]);
impl_locations!(RxPin<Usart2> => [
    0 PC3, 1 PB4, 2 PA8, 3 PA14, 4 PF7, 5 PF1,
]);
impl_locations!(RxPin<Usart3> => [
    0 PA1, 1 PE7, 2 PB7, 3 PG7, 4 PG1, 5 PI13,
]);
impl_locations!(RxPin<Usart4> => [
    0 PB8, 1 PD10, 2 PI1, 3 PI7, 4 PH5,
]);
impl_locations!(RxPin<Usart5> => [
    0 PE9, 1 PA7, 2 PB1, 3 PH11,
]);
impl_locations!(CsPin<Usart0> => [
    0 PE13, 1 PE4, 2 PC8, 3 PC14, 4 PB14, 5 PA13, 6 PG15,
]);
impl_locations!(CsPin<Usart1> => [
    0 PB8, 1 PD3, 2 PF1, 3 PC14, 4 PC0, 5 PE4, 6 PB2,
]);
impl_locations!(CsPin<Usart2> => [
    0 PC5, 1 PB6, 2 PA10, 3 PB11, 4 PF9, 5 PF5,
]);
impl_locations!(CsPin<Usart3> => [
    0 PA3, 1 PE4, 2 PC14, 3 PC0, 4 PG3, 5 PI15,
]);
impl_locations!(CsPin<Usart4> => [
    0 PC5, 1 PD12, 2 PI3, 3 PI9, 4 PH7,
]);
impl_locations!(CsPin<Usart5> => [
    0 PB13, 1 PD14, 2 PF12, 3 PH13,
]);
impl_locations!(TxPin<Uart0> => [
    0 PF6, 1 PE0, 2 PA3, 3 PC14, 4 PC4, 5 PF1, 6 PD7,
]);
impl_locations!(TxPin<Uart1> => [
    0 PC12, 1 PF10, 2 PB9, 3 PE2, 4 PE12, 5 PH11,
]);
impl_locations!(RxPin<Uart0> => [
    0 PF7, 1 PE1, 2 PA4, 3 PC15, 4 PC5, 5 PF2, 6 PE4,
]);
impl_locations!(RxPin<Uart1> => [
    0 PC13, 1 PF11, 2 PB10, 3 PE3, 4 PE13, 5 PH12,
]);
impl_locations!(CtsPin<Uart0> => [
    0 PF8, 1 PE2, 2 PA5, 3 PC13, 4 PB7, 5 PD5,
]);
impl_locations!(CtsPin<Uart1> => [
    0 PC14, 1 PF9, 2 PB11, 3 PE4, 4 PC4, 5 PH13,
]);
impl_locations!(CtsPin<Usart0> => [
    0 PE14, 1 PE3, 2 PC7, 3 PC13, 4 PB6, 5 PB11, 6 PH0,
]);
impl_locations!(CtsPin<Usart1> => [
    0 PB9, 1 PD4, 2 PF3, 3 PC6, 4 PC12, 5 PB13, 6 PH2,
]);
impl_locations!(CtsPin<Usart2> => [
    0 PC1, 1 PB12, 2 PA11, 3 PB10, 4 PC12, 5 PD6,
]);
impl_locations!(CtsPin<Usart3> => [
    0 PA4, 1 PE5, 2 PD6, 3 PG10, 4 PG4, 5 PG9,
]);
impl_locations!(CtsPin<Usart4> => [
    0 PA7, 1 PD13, 2 PI4, 3 PI10, 4 PH8,
]);
impl_locations!(CtsPin<Usart5> => [
    0 PB14, 1 PD15, 2 PF11, 3 PH14,
]);
impl_locations!(RtsPin<Uart0> => [
    0 PF9, 1 PE3, 2 PA6, 3 PC12, 4 PB8, 5 PD6,
]);
impl_locations!(RtsPin<Uart1> => [
    0 PC15, 1 PF8, 2 PB12, 3 PE5, 4 PC5, 5 PH14,
]);
impl_locations!(RtsPin<Usart0> => [
    0 PE15, 1 PE2, 2 PC6, 3 PC12, 4 PB5, 5 PD6, 6 PH1,
]);
impl_locations!(RtsPin<Usart1> => [
    0 PB10, 1 PD5, 2 PF4, 3 PC7, 4 PC13, 5 PB14, 6 PH3,
]);
impl_locations!(RtsPin<Usart2> => [
    0 PC0, 1 PB15, 2 PA12, 3 PC14, 4 PC13, 5 PD8,
]);
impl_locations!(RtsPin<Usart3> => [
    0 PA5, 1 PC1, 2 PA14, 3 PC15, 4 PG5, 5 PG11,
]);
impl_locations!(RtsPin<Usart4> => [
    0 PA8, 1 PD14, 2 PI5, 3 PI11, 4 PH9,
]);
impl_locations!(RtsPin<Usart5> => [
    0 PB12, 1 PB15, 2 PF10, 3 PH15,
]);
impl_locations!(SclPin<I2c0> => [
    0 PA1, 1 PD7, 2 PC7, 3 PD15, 4 PC1, 5 PF1, 6 PE13, 7 PE5,
]);
impl_locations!(SclPin<I2c1> => [
    0 PC5, 1 PB12, 2 PE1, 3 PD5, 4 PF2, 5 PH12, 6 PH14, 7 PI3,
]);
impl_locations!(SclPin<I2c2> => [
    0 PF5, 1 PC15, 2 PF11, 3 PF12, 4 PF14, 5 PF3, 6 PC13, 7 PI5,
]);
impl_locations!(SdaPin<I2c0> => [
    0 PA0, 1 PD6, 2 PC6, 3 PD14, 4 PC0, 5 PF0, 6 PE12, 7 PE4,
]);
impl_locations!(SdaPin<I2c1> => [
    0 PC4, 1 PB11, 2 PE0, 3 PD4, 4 PC11, 5 PH11, 6 PH13, 7 PI2,
]);
impl_locations!(SdaPin<I2c2> => [
    0 PE8, 1 PC14, 2 PF10, 3 PF4, 4 PF13, 5 PF15, 6 PC12, 7 PI4,
]);
impl_locations!(ClkOut0Pin => [
    0 PA2, 1 PC12, 2 PD7, 3 PG2, 4 PF2, 5 PA12,
]);
impl_locations!(ClkOut1Pin => [
    0 PA1, 1 PD8, 2 PE12, 3 PG1, 4 PF3, 5 PB11,
]);

// ==== Inputs of the capacitive sense module ("CSEN Bus and Pin Mapping" in the datasheet, table 5.29) ====

// The inputs 0 to 31 are the channels of APORT1, and the inputs 32 to 63 the ones of APORT3
#[rustfmt::skip]
csen::impl_inputs!(
    PA0 = 0, PA1 = 1, PA2 = 2, PA3 = 3, PA4 = 4, PA5 = 5, PA6 = 6, PA7 = 7, PA8 = 8, PA9 = 9,
    PA10 = 10, PA11 = 11, PA12 = 12, PA13 = 13, PA14 = 14, PA15 = 15, PB0 = 16, PB1 = 17, PB2 = 18,
    PB3 = 19, PB4 = 20, PB5 = 21, PB6 = 22, PB9 = 25, PB10 = 26, PB11 = 27, PB12 = 28, PB13 = 29,
    PB14 = 30, PB15 = 31,
    PE0 = 32, PE1 = 33, PE4 = 36, PE5 = 37, PE6 = 38, PE7 = 39, PE8 = 40, PE9 = 41, PE10 = 42,
    PE11 = 43, PE12 = 44, PE13 = 45, PE14 = 46, PE15 = 47, PF0 = 48, PF1 = 49, PF2 = 50, PF3 = 51,
    PF4 = 52, PF5 = 53, PF6 = 54, PF7 = 55, PF8 = 56, PF9 = 57, PF10 = 58, PF11 = 59, PF12 = 60,
    PF13 = 61, PF14 = 62, PF15 = 63,
);
