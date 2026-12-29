//! EFM32PG12B (Pearl Gecko) and EFM32JG12B (Jade Gecko)
//!
//! They only differ in the core: the EFM32JG12B has a Cortex-M3, without FPU.

use crate::{
    acmp,
    cmu::{ClkOut0Pin, ClkOut1Pin},
    csen,
    emu::supply,
    i2c::{self, SclPin, SdaPin},
    leuart,
    pac::emu::vals::{Dcdcmode, Pwrcfg},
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
    Adc0,
    Cmu,
    Crypto0,
    Crypto1,
    Cryotimer,
    Csen,
    Emu,
    #[cfg(efm32pg12b)]
    Fpueh,
    Gpcrc,
    Gpio,
    I2c0,
    I2c1,
    Idac0,
    Ldma,
    Lesense,
    LeTimer0,
    LeUart0,
    Msc,
    Pcnt0,
    Pcnt1,
    Pcnt2,
    Prs,
    Rmu,
    Rtcc,
    Smu,
    Timer0,
    Timer1,
    Trng0,
    Usart0,
    Usart1,
    Usart2,
    Usart3,
    Vdac0,
    Wdog0,
    Wdog1,
    WTimer0,
    WTimer1,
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
    PD8,
    PD9,
    PD10,
    PD11,
    PD12,
    PD13,
    PD14,
    PD15,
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
    PI0,
    PI1,
    PI2,
    PI3,
    PJ14,
    PJ15,
    PK0,
    PK1,
    PK2,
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
    Adc0,
    Cmu,
    Crypto0,
    Crypto1,
    Cryotimer,
    Csen,
    Emu,
    #[cfg(efm32pg12b)]
    Fpueh,
    Gpcrc,
    Gpio,
    I2c0,
    I2c1,
    Idac0,
    Ldma,
    Lesense,
    // Only there if the embassy time driver doesn't use it
    #[cfg(not(feature = "_timdrv-letim0"))]
    LeTimer0,
    LeUart0,
    Msc,
    Pcnt0,
    Pcnt1,
    Pcnt2,
    Prs,
    Rmu,
    // Only there if the embassy time driver doesn't use it
    #[cfg(not(feature = "_timdrv-rtcc"))]
    Rtcc,
    Smu,
    Timer0,
    Timer1,
    Trng0,
    Usart0,
    Usart1,
    Usart2,
    Usart3,
    Vdac0,
    Wdog0,
    Wdog1,
    WTimer0,
    WTimer1,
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
    // The pins which the package has. The debug pins PF0..PF3 come from `gpio::debug` instead
    PA0 PA1 PA2 PA3 PA4 PA5 PA6 PA7 PA8 PA9
    PB6 PB7 PB8 PB9 PB10 PB11 PB12 PB13 PB14 PB15
    PC0 PC1 PC2 PC3 PC4 PC5 PC6 PC7 PC8 PC9 PC10 PC11
    PD8 PD9 PD10 PD11 PD12 PD13 PD14 PD15
    PF4 PF5 PF6 PF7 PF8 PF9 PF10 PF11 PF12 PF13 PF14 PF15
    PI0 PI1 PI2 PI3
    PJ14 PJ15
    PK0 PK1 PK2
);

// ==== Interrupts ====

/// Define the interrupts, with the ones which not every chip has as arguments
macro_rules! interrupts {
    ($($irq:ident),*) => {
        embassy_hal_internal::interrupt_mod!(
            ACMP0, ADC0, CMU, CRYOTIMER, CRYPTO0, CRYPTO1, CSEN, EMU, GPIO_EVEN, GPIO_ODD, I2C0,
            I2C1, IDAC0, LDMA, LESENSE, LETIMER0, LEUART0, MSC, PCNT0, PCNT1, PCNT2, RTCC, SMU,
            TIMER0, TIMER1, TRNG0, USART0_RX, USART0_TX, USART1_RX, USART1_TX, USART2_RX,
            USART2_TX, USART3_RX, USART3_TX, VDAC0, WDOG0, WDOG1, WTIMER0, WTIMER1, $($irq),*
        );
    };
}
#[cfg(efm32pg12b)]
interrupts!(FPUEH);
#[cfg(efm32jg12b)]
interrupts!();

// ==== Clocks ====

/// Highest frequency of `HFCLK` for 0 wait states of the flash. Above it, one is needed. (RM 10.3.3)
pub(crate) const FLASH_WAIT_STATES: [u32; 1] = [25_000_000];

/// Whether `RTCC_LOCK` is written while the clock of the RTCC is off: errata RTCC_E203
pub(crate) const RTCC_LOCK_WITHOUT_CLOCK: bool = true;

/// The RAM doesn't need wait states
pub(crate) fn set_ram_wait_states(_hf_clk: u32) {}

/// Set the divider of the clock of the high frequency peripherals, minus 1
pub(crate) fn set_hf_per_prescaler(cmu: crate::pac::cmu::Cmu, prescaler: u16) {
    use crate::pac::cmu::vals::HfperprescPresc;
    cmu.hfperpresc()
        .write(|w| w.set_presc(HfperprescPresc::from_bits(prescaler)));
}

/// Divider of the bus clock, which always has the frequency of `HFCLK`
pub(crate) fn hf_bus_divider(_cmu: crate::pac::cmu::Cmu) -> u32 {
    1
}

/// Whether the clock of a USART is on
pub(crate) fn usart_clock(cmu: crate::pac::cmu::Cmu, index: usize) -> bool {
    cmu.hfperclken0().read().usart(index)
}

/// Turn the clock of a USART on or off
pub(crate) fn set_usart_clock(cmu: crate::pac::cmu::Cmu, index: usize, enabled: bool) {
    cmu.hfperclken0().modify(|w| w.set_usart(index, enabled));
}

/// Whether the clock of the capacitive sense module is on
pub(crate) fn csen_clock(cmu: crate::pac::cmu::Cmu) -> bool {
    cmu.hfperclken0().read().csen()
}

/// Turn the clock of the capacitive sense module on or off
pub(crate) fn set_csen_clock(cmu: crate::pac::cmu::Cmu, enabled: bool) {
    cmu.hfperclken0().modify(|w| w.set_csen(enabled));
}

// ==== Energy modes ====

/// EM2 and EM3 need no workaround, as long as the HAL doesn't scale the voltage (errata EMU_E220)
pub(crate) fn init_emu() {}

// ==== Supply voltage ====

/// Unlock the registers of the supply, until the next power-on (RM 9.5.14)
pub(crate) fn unlock_supply() {
    crate::pac::EMU
        .pwrcfg()
        .write(|w| w.set_pwrcfg(Pwrcfg::Dcdctodvdd));
}

/// Supply the digital part of the chip from `DVDD` instead of `AVDD`, which can only supply 20 mA (RM 9.3.7)
pub(crate) fn supply_from_dvdd(_immediately: bool) {
    crate::pac::EMU.pwrctrl().write(|w| w.set_regpwrsel(true));
}

/// Go back to the state after a power-on, where the digital part of the chip gets its supply from `AVDD` (RM 9.3.4.1)
///
/// If the registers are still locked, the chip is already in this state, and the writes have no effect.
pub(crate) fn reset_supply() {
    crate::pac::EMU.pwrctrl().write(|w| w.set_regpwrsel(false));
    supply::set_mode(Dcdcmode::Off);
    supply::limit_bypass_current(false);
}

// ==== Peripheral instances ====

// ACMP0 and ACMP1 share an interrupt
acmp::impl_instances!(
    Acmp0: ACMP0, 0, ACMP0;
    Acmp1: ACMP1, 1, ACMP0;
);

i2c::impl_instances!(
    I2c0: I2C0, 0, I2C0, I2c0TxBl, I2c0RxDataAvl;
    I2c1: I2C1, 1, I2C1, I2c1TxBl, I2c1RxDataAvl;
);

// The WTIMERs, which count 32 bits, have no driver yet
timer::impl_instances!(
    Timer0: TIMER0, 0, Channels3;
    Timer1: TIMER1, 1, Channels4;
);

timer_le::impl_instances!(
    LeTimer0: LETIMER0, 0;
);
leuart::impl_instances!(
    LeUart0: LEUART0, 0, LeUart0TxBl, LeUart0RxDataAvl;
);

usart::impl_instances!(
    Usart0: USART0, 0, USART0_TX, USART0_RX, Usart0TxBl, Usart0RxDataAvl, Irda;
    Usart1: USART1, 1, USART1_TX, USART1_RX, Usart1TxBl, Usart1RxDataAvl, I2s;
    Usart2: USART2, 2, USART2_TX, USART2_RX, Usart2TxBl, Usart2RxDataAvl, Irda;
    Usart3: USART3, 3, USART3_TX, USART3_RX, Usart3TxBl, Usart3RxDataAvl, I2s;
);
usart::spi::impl_instances!(Usart0 Usart1 Usart2 Usart3);

// ==== GPIO ====

/// Define the ports
macro_rules! gpio_ports {
    ($define:ident) => {
        $define!(
            port_a: A 'A' = 0,
            port_b: B 'B' = 1,
            port_c: C 'C' = 2,
            port_d: D 'D' = 3,
            port_f: F 'F' = 5,
            port_i: I 'I' = 8,
            port_j: J 'J' = 9,
            port_k: K 'K' = 10,
        );
    };
}
pub(crate) use gpio_ports;

/// Define the debug pins: `PF0`, `PF1`, `PF2`, and this one for `TDI`
#[cfg(feature = "use_debug_pins_as_gpio")]
macro_rules! gpio_debug_pins {
    ($define:ident) => {
        $define!(PF3 3);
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
    (PD8, D, 8, Group2),
    (PD9, D, 9, Group2),
    (PD10, D, 10, Group2),
    (PD11, D, 11, Group2),
    (PD12, D, 12, Group3),
    (PD13, D, 13, Group3),
    (PD14, D, 14, Group3),
    (PD15, D, 15, Group3),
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
    (PI0, I, 0, Group0),
    (PI1, I, 1, Group0),
    (PI2, I, 2, Group0),
    (PI3, I, 3, Group0),
    (PJ14, J, 14, Group3),
    (PJ15, J, 15, Group3),
    (PK0, K, 0, Group0),
    (PK1, K, 1, Group0),
    (PK2, K, 2, Group0),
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
            LeUart0RxDataAvl "LEUART0 `RXDATAV`" = 16, 0;
            LeUart0TxBl "LEUART0 `TXBL`" = 16, 1;
            LeUart0TxEmpty "LEUART0 `TXEMPTY`" = 16, 2;
            I2c0RxDataAvl "I2C0 `RXDATAV`" = 20, 0;
            I2c0TxBl "I2C0 `TXBL`" = 20, 1;
            I2c1RxDataAvl "I2C1 `RXDATAV`" = 21, 0;
            I2c1TxBl "I2C1 `TXBL`" = 21, 1;
            Timer0UfOf "TIMER0 `UFOF`" = 24, 0;
            Timer0Cc0 "TIMER0 `CC0`" = 24, 1;
            Timer0Cc1 "TIMER0 `CC1`" = 24, 2;
            Timer0Cc2 "TIMER0 `CC2`" = 24, 3;
            Timer1UfOf "TIMER1 `UFOF`" = 25, 0;
            Timer1Cc0 "TIMER1 `CC0`" = 25, 1;
            Timer1Cc1 "TIMER1 `CC1`" = 25, 2;
            Timer1Cc2 "TIMER1 `CC2`" = 25, 3;
            Timer1Cc3 "TIMER1 `CC3`" = 25, 4;
            WTimer0UfOf "WTIMER0 `UFOF`" = 26, 0;
            WTimer0Cc0 "WTIMER0 `CC0`" = 26, 1;
            WTimer0Cc1 "WTIMER0 `CC1`" = 26, 2;
            WTimer0Cc2 "WTIMER0 `CC2`" = 26, 3;
            WTimer1UfOf "WTIMER1 `UFOF`" = 27, 0;
            WTimer1Cc0 "WTIMER1 `CC0`" = 27, 1;
            WTimer1Cc1 "WTIMER1 `CC1`" = 27, 2;
            WTimer1Cc2 "WTIMER1 `CC2`" = 27, 3;
            WTimer1Cc3 "WTIMER1 `CC3`" = 27, 4;
            MscWData "MSC `WDATA`" = 48, 0;
            Crypto0Data0Wr "CRYPTO0 `DATA0WR`" = 49, 0;
            Crypto0Data0XWr "CRYPTO0 `DATA0XWR`" = 49, 1;
            Crypto0Data0Rd "CRYPTO0 `DATA0RD`" = 49, 2;
            Crypto0Data1Wr "CRYPTO0 `DATA1WR`" = 49, 3;
            Crypto0Data1Rd "CRYPTO0 `DATA1RD`" = 49, 4;
            CsenData "CSEN `DATA`" = 50, 0;
            CsenBsln "CSEN `BSLN`" = 50, 1;
            LesenseBufDataAvl "LESENSE `BUFDATAV`" = 51, 0;
            Crypto1Data0Wr "CRYPTO1 `DATA0WR`" = 52, 0;
            Crypto1Data0XWr "CRYPTO1 `DATA0XWR`" = 52, 1;
            Crypto1Data0Rd "CRYPTO1 `DATA0RD`" = 52, 2;
            Crypto1Data1Wr "CRYPTO1 `DATA1WR`" = 52, 3;
            Crypto1Data1Rd "CRYPTO1 `DATA1RD`" = 52, 4;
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
            /// Analog to Digital Converter 0
            Adc0(signal: AdcSignal),
            /// Universal Synchronous/Asynchronous Receiver/Transmitter 0
            Usart0(signal: UsartIrdaSignal),
            /// Universal Synchronous/Asynchronous Receiver/Transmitter 1
            Usart1(signal: UsartSignal),
            /// Universal Synchronous/Asynchronous Receiver/Transmitter 2
            Usart2(signal: UsartIrdaSignal),
            /// Universal Synchronous/Asynchronous Receiver/Transmitter 3
            Usart3(signal: UsartSignal),
            /// Timer 0
            Timer0(signal: TimerSignal),
            /// Timer 1
            Timer1(signal: TimerSignal4),
            /// Wide Timer 0
            Wtimer0(signal: TimerSignal),
            /// Wide Timer 1
            Wtimer1(signal: TimerSignal4),
            /// Real-Time Counter and Calendar
            Rtcc(signal: rtcc::ChannelId),
            /// Low Energy Timer 0
            Letimer0(signal: timer_le::ChannelId),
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

impl_locations!(ChannelPin<Timer0, 0>, ChannelPin<Timer1, 0>, OutPin<LeTimer0, 0>, TxPin<Usart0>, TxPin<Usart1>, leuart::TxPin<LeUart0>, SdaPin<I2c0> => [
    0 PA0, 1 PA1, 2 PA2, 3 PA3, 4 PA4, 5 PA5, 6 PB11, 7 PB12, 8 PB13, 9 PB14, 10 PB15, 11 PC6,
    12 PC7, 13 PC8, 14 PC9, 15 PC10, 16 PC11, 17 PD9, 18 PD10, 19 PD11, 20 PD12, 21 PD13, 22 PD14,
    23 PD15, 24 PF0, 25 PF1, 26 PF2, 27 PF3, 28 PF4, 29 PF5, 30 PF6, 31 PF7,
]);
impl_locations!(ChannelPin<Timer0, 1>, ChannelPin<Timer1, 1>, OutPin<LeTimer0, 1>, RxPin<Usart0>, RxPin<Usart1>, leuart::RxPin<LeUart0>, SclPin<I2c0> => [
    0 PA1, 1 PA2, 2 PA3, 3 PA4, 4 PA5, 5 PB11, 6 PB12, 7 PB13, 8 PB14, 9 PB15, 10 PC6, 11 PC7,
    12 PC8, 13 PC9, 14 PC10, 15 PC11, 16 PD9, 17 PD10, 18 PD11, 19 PD12, 20 PD13, 21 PD14, 22 PD15,
    23 PF0, 24 PF1, 25 PF2, 26 PF3, 27 PF4, 28 PF5, 29 PF6, 30 PF7, 31 PA0,
]);
impl_locations!(ChannelPin<Timer0, 2>, ChannelPin<Timer1, 2>, ClkPin<Usart0>, ClkPin<Usart1> => [
    0 PA2, 1 PA3, 2 PA4, 3 PA5, 4 PB11, 5 PB12, 6 PB13, 7 PB14, 8 PB15, 9 PC6, 10 PC7, 11 PC8,
    12 PC9, 13 PC10, 14 PC11, 15 PD9, 16 PD10, 17 PD11, 18 PD12, 19 PD13, 20 PD14, 21 PD15, 22 PF0,
    23 PF1, 24 PF2, 25 PF3, 26 PF4, 27 PF5, 28 PF6, 29 PF7, 30 PA0, 31 PA1,
]);
impl_locations!(ChannelPin<Timer1, 3>, CsPin<Usart0>, CsPin<Usart1> => [
    0 PA3, 1 PA4, 2 PA5, 3 PB11, 4 PB12, 5 PB13, 6 PB14, 7 PB15, 8 PC6, 9 PC7, 10 PC8, 11 PC9,
    12 PC10, 13 PC11, 14 PD9, 15 PD10, 16 PD11, 17 PD12, 18 PD13, 19 PD14, 20 PD15, 21 PF0, 22 PF1,
    23 PF2, 24 PF3, 25 PF4, 26 PF5, 27 PF6, 28 PF7, 29 PA0, 30 PA1, 31 PA2,
]);
impl_locations!(ClkPin<Usart2> => [
    0 PA7, 1 PA8, 2 PA9, 3 PI0, 4 PI1, 5 PI2, 6 PI3, 7 PB6, 8 PB7, 9 PB8, 10 PB9, 11 PB10, 12 PF0,
    13 PF1, 14 PF3, 15 PF4, 16 PF5, 17 PF6, 18 PF7, 19 PF8, 20 PF9, 21 PF10, 22 PF11, 23 PF12,
    24 PF13, 25 PF14, 26 PF15, 27 PK0, 28 PK1, 29 PK2, 30 PA5, 31 PA6,
]);
impl_locations!(ClkPin<Usart3> => [
    0 PD10, 1 PD11, 2 PD12, 3 PD13, 4 PD14, 5 PD15, 6 PI2, 7 PI3, 8 PB6, 9 PB7, 10 PB8, 11 PB9,
    12 PB10, 13 PB11, 14 PJ14, 15 PJ15, 16 PC0, 17 PC1, 18 PC2, 19 PC3, 20 PC4, 21 PC5, 22 PF11,
    23 PF12, 24 PF13, 25 PF14, 26 PF15, 27 PK0, 28 PK1, 29 PK2, 30 PD8, 31 PD9,
]);
impl_locations!(TxPin<Usart2> => [
    0 PA5, 1 PA6, 2 PA7, 3 PA8, 4 PA9, 5 PI0, 6 PI1, 7 PI2, 8 PI3, 9 PB6, 10 PB7, 11 PB8, 12 PB9,
    13 PB10, 14 PF0, 15 PF1, 16 PF3, 17 PF4, 18 PF5, 19 PF6, 20 PF7, 21 PF8, 22 PF9, 23 PF10,
    24 PF11, 25 PF12, 26 PF13, 27 PF14, 28 PF15, 29 PK0, 30 PK1, 31 PK2,
]);
impl_locations!(TxPin<Usart3> => [
    0 PD8, 1 PD9, 2 PD10, 3 PD11, 4 PD12, 5 PD13, 6 PD14, 7 PD15, 8 PI2, 9 PI3, 10 PB6, 11 PB7,
    12 PB8, 13 PB9, 14 PB10, 15 PB11, 16 PJ14, 17 PJ15, 18 PC0, 19 PC1, 20 PC2, 21 PC3, 22 PC4,
    23 PC5, 24 PF11, 25 PF12, 26 PF13, 27 PF14, 28 PF15, 29 PK0, 30 PK1, 31 PK2,
]);
impl_locations!(RxPin<Usart2> => [
    0 PA6, 1 PA7, 2 PA8, 3 PA9, 4 PI0, 5 PI1, 6 PI2, 7 PI3, 8 PB6, 9 PB7, 10 PB8, 11 PB9, 12 PB10,
    13 PF0, 14 PF1, 15 PF3, 16 PF4, 17 PF5, 18 PF6, 19 PF7, 20 PF8, 21 PF9, 22 PF10, 23 PF11,
    24 PF12, 25 PF13, 26 PF14, 27 PF15, 28 PK0, 29 PK1, 30 PK2, 31 PA5,
]);
impl_locations!(RxPin<Usart3> => [
    0 PD9, 1 PD10, 2 PD11, 3 PD12, 4 PD13, 5 PD14, 6 PD15, 7 PI2, 8 PI3, 9 PB6, 10 PB7, 11 PB8,
    12 PB9, 13 PB10, 14 PB11, 15 PJ14, 16 PJ15, 17 PC0, 18 PC1, 19 PC2, 20 PC3, 21 PC4, 22 PC5,
    23 PF11, 24 PF12, 25 PF13, 26 PF14, 27 PF15, 28 PK0, 29 PK1, 30 PK2, 31 PD8,
]);
impl_locations!(CsPin<Usart2> => [
    0 PA8, 1 PA9, 2 PI0, 3 PI1, 4 PI2, 5 PI3, 6 PB6, 7 PB7, 8 PB8, 9 PB9, 10 PB10, 11 PF0, 12 PF1,
    13 PF3, 14 PF4, 15 PF5, 16 PF6, 17 PF7, 18 PF8, 19 PF9, 20 PF10, 21 PF11, 22 PF12, 23 PF13,
    24 PF14, 25 PF15, 26 PK0, 27 PK1, 28 PK2, 29 PA5, 30 PA6, 31 PA7,
]);
impl_locations!(CsPin<Usart3> => [
    0 PD11, 1 PD12, 2 PD13, 3 PD14, 4 PD15, 5 PI2, 6 PI3, 7 PB6, 8 PB7, 9 PB8, 10 PB9, 11 PB10,
    12 PB11, 13 PJ14, 14 PJ15, 15 PC0, 16 PC1, 17 PC2, 18 PC3, 19 PC4, 20 PC5, 21 PF11, 22 PF12,
    23 PF13, 24 PF14, 25 PF15, 26 PK0, 27 PK1, 28 PK2, 29 PD8, 30 PD9, 31 PD10,
]);
impl_locations!(CtsPin<Usart0>, CtsPin<Usart1> => [
    0 PA4, 1 PA5, 2 PB11, 3 PB12, 4 PB13, 5 PB14, 6 PB15, 7 PC6, 8 PC7, 9 PC8, 10 PC9, 11 PC10,
    12 PC11, 13 PD9, 14 PD10, 15 PD11, 16 PD12, 17 PD13, 18 PD14, 19 PD15, 20 PF0, 21 PF1, 22 PF2,
    23 PF3, 24 PF4, 25 PF5, 26 PF6, 27 PF7, 28 PA0, 29 PA1, 30 PA2, 31 PA3,
]);
impl_locations!(CtsPin<Usart2> => [
    0 PA9, 1 PI0, 2 PI1, 3 PI2, 4 PI3, 5 PB6, 6 PB7, 7 PB8, 8 PB9, 9 PB10, 10 PF0, 11 PF1, 12 PF3,
    13 PF4, 14 PF5, 15 PF6, 16 PF7, 17 PF8, 18 PF9, 19 PF10, 20 PF11, 21 PF12, 22 PF13, 23 PF14,
    24 PF15, 25 PK0, 26 PK1, 27 PK2, 28 PA5, 29 PA6, 30 PA7, 31 PA8,
]);
impl_locations!(CtsPin<Usart3> => [
    0 PD12, 1 PD13, 2 PD14, 3 PD15, 4 PI2, 5 PI3, 6 PB6, 7 PB7, 8 PB8, 9 PB9, 10 PB10, 11 PB11,
    12 PJ14, 13 PJ15, 14 PC0, 15 PC1, 16 PC2, 17 PC3, 18 PC4, 19 PC5, 20 PF11, 21 PF12, 22 PF13,
    23 PF14, 24 PF15, 25 PK0, 26 PK1, 27 PK2, 28 PD8, 29 PD9, 30 PD10, 31 PD11,
]);
impl_locations!(RtsPin<Usart0>, RtsPin<Usart1> => [
    0 PA5, 1 PB11, 2 PB12, 3 PB13, 4 PB14, 5 PB15, 6 PC6, 7 PC7, 8 PC8, 9 PC9, 10 PC10, 11 PC11,
    12 PD9, 13 PD10, 14 PD11, 15 PD12, 16 PD13, 17 PD14, 18 PD15, 19 PF0, 20 PF1, 21 PF2, 22 PF3,
    23 PF4, 24 PF5, 25 PF6, 26 PF7, 27 PA0, 28 PA1, 29 PA2, 30 PA3, 31 PA4,
]);
impl_locations!(RtsPin<Usart2> => [
    0 PI0, 1 PI1, 2 PI2, 3 PI3, 4 PB6, 5 PB7, 6 PB8, 7 PB9, 8 PB10, 9 PF0, 10 PF1, 11 PF3, 12 PF4,
    13 PF5, 14 PF6, 15 PF7, 16 PF8, 17 PF9, 18 PF10, 19 PF11, 20 PF12, 21 PF13, 22 PF14, 23 PF15,
    24 PK0, 25 PK1, 26 PK2, 27 PA5, 28 PA6, 29 PA7, 30 PA8, 31 PA9,
]);
impl_locations!(RtsPin<Usart3> => [
    0 PD13, 1 PD14, 2 PD15, 3 PI2, 4 PI3, 5 PB6, 6 PB7, 7 PB8, 8 PB9, 9 PB10, 10 PB11, 11 PJ14,
    12 PJ15, 13 PC0, 14 PC1, 15 PC2, 16 PC3, 17 PC4, 18 PC5, 19 PF11, 20 PF12, 21 PF13, 22 PF14,
    23 PF15, 24 PK0, 25 PK1, 26 PK2, 27 PD8, 28 PD9, 29 PD10, 30 PD11, 31 PD12,
]);
impl_locations!(SclPin<I2c1> => [
    0 PA7, 1 PA8, 2 PA9, 3 PI2, 4 PI3, 5 PB6, 6 PB7, 7 PB8, 8 PB9, 9 PB10, 10 PJ14, 11 PJ15,
    12 PC0, 13 PC1, 14 PC2, 15 PC3, 16 PC4, 17 PC5, 18 PC10, 19 PC11, 20 PF8, 21 PF9, 22 PF10,
    23 PF11, 24 PF12, 25 PF13, 26 PF14, 27 PF15, 28 PK0, 29 PK1, 30 PK2, 31 PA6,
]);
impl_locations!(SdaPin<I2c1> => [
    0 PA6, 1 PA7, 2 PA8, 3 PA9, 4 PI2, 5 PI3, 6 PB6, 7 PB7, 8 PB8, 9 PB9, 10 PB10, 11 PJ14,
    12 PJ15, 13 PC0, 14 PC1, 15 PC2, 16 PC3, 17 PC4, 18 PC5, 19 PC10, 20 PC11, 21 PF8, 22 PF9,
    23 PF10, 24 PF11, 25 PF12, 26 PF13, 27 PF14, 28 PF15, 29 PK0, 30 PK1, 31 PK2,
]);
impl_locations!(ClkOut0Pin => [
    0 PA1, 1 PB15, 2 PC6, 3 PC11, 4 PD9, 5 PD14, 6 PF2, 7 PF7,
]);
impl_locations!(ClkOut1Pin => [
    0 PA0, 1 PB14, 2 PC7, 3 PC10, 4 PD10, 5 PD15, 6 PF3, 7 PF6,
]);

// ==== Inputs of the capacitive sense module ("CSEN Bus and Pin Mapping" in the datasheet, table 6.8) ====

// The inputs 0 to 31 are the channels of APORT1, and the inputs 32 to 63 the ones of APORT3
#[rustfmt::skip]
csen::impl_inputs!(
    PC0 = 0, PC1 = 1, PC2 = 2, PC3 = 3, PC4 = 4, PC5 = 5, PC6 = 6, PC7 = 7, PC8 = 8, PC9 = 9,
    PC10 = 10, PC11 = 11, PF0 = 16, PF1 = 17, PF2 = 18, PF3 = 19, PF4 = 20, PF5 = 21, PF6 = 22,
    PF7 = 23, PF8 = 24, PF9 = 25, PF10 = 26, PF11 = 27, PF12 = 28, PF13 = 29, PF14 = 30, PF15 = 31,
    PD8 = 32, PD9 = 33, PD10 = 34, PD11 = 35, PD12 = 36, PD13 = 37, PD14 = 38, PD15 = 39, PA0 = 40,
    PA1 = 41, PA2 = 42, PA3 = 43, PA4 = 44, PA5 = 45, PA6 = 46, PA7 = 47, PB6 = 54, PB7 = 55,
    PB8 = 56, PB9 = 57, PB10 = 58, PB11 = 59, PB12 = 60, PB13 = 61, PB14 = 62, PB15 = 63,
);
