//! EFM32PG1B (Pearl Gecko) and EFM32JG1B (Jade Gecko)
//!
//! They only differ in the core: the EFM32JG1B has a Cortex-M3, without FPU.

use crate::{
    acmp,
    cmu::{ClkOut0Pin, ClkOut1Pin},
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
    Cryotimer,
    Emu,
    #[cfg(efm32pg1b)]
    Fpueh,
    Gpcrc,
    Gpio,
    I2c0,
    Idac0,
    Ldma,
    LeTimer0,
    LeUart0,
    Msc,
    Pcnt0,
    Prs,
    Rmu,
    Rtcc,
    Timer0,
    Timer1,
    Usart0,
    Usart1,
    Wdog0,
    // Every pin of the chip, even the ones which the package doesn't bond out, so that the pin tables of the drivers
    // don't depend on the package
    PA0,
    PA1,
    PA2,
    PA3,
    PA4,
    PA5,
    PB11,
    PB12,
    PB13,
    PB14,
    PB15,
    PC6,
    PC7,
    PC8,
    PC9,
    PC10,
    PC11,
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
    Cryotimer,
    Emu,
    #[cfg(efm32pg1b)]
    Fpueh,
    Gpcrc,
    Gpio,
    I2c0,
    Idac0,
    Ldma,
    // Only there if the embassy time driver doesn't use it
    #[cfg(not(feature = "_timdrv-letim0"))]
    LeTimer0,
    LeUart0,
    Msc,
    Pcnt0,
    Prs,
    Rmu,
    // Only there if the embassy time driver doesn't use it
    #[cfg(not(feature = "_timdrv-rtcc"))]
    Rtcc,
    Timer0,
    Timer1,
    Usart0,
    Usart1,
    Wdog0,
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
    PA0 PA1 PA2 PA3 PA4 PA5
    PB11 PB12 PB13 PB14 PB15
    PC6 PC7 PC8 PC9 PC10 PC11
    PD9 PD10 PD11 PD12 PD13 PD14 PD15
    PF4 PF5 PF6 PF7
);

// ==== Interrupts ====

/// Define the interrupts, with the ones which not every chip has as arguments
macro_rules! interrupts {
    ($($irq:ident),*) => {
        embassy_hal_internal::interrupt_mod!(
            ACMP0, ADC0, CMU, CRYOTIMER, CRYPTO0, EMU, GPIO_EVEN, GPIO_ODD, I2C0, IDAC0, LDMA,
            LETIMER0, LEUART0, MSC, PCNT0, RTCC, TIMER0, TIMER1, USART0_RX, USART0_TX, USART1_RX,
            USART1_TX, WDOG0, $($irq),*
        );
    };
}
#[cfg(efm32pg1b)]
interrupts!(FPUEH);
#[cfg(efm32jg1b)]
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

// ==== Energy modes ====

/// Workaround for the errata EMU_E210 and EMU_E215: entering or leaving EM2 or EM3 can reset the chip otherwise
///
/// This is `EMU_SetBiasMode(emuBiasMode_1KHz)` of the vendor's `em_emu.c`, which is meant for up to 65 °C. The registers aren't in the
/// reference manual.
pub(crate) fn init_emu() {
    const BIASCONF: usize = 0x164;
    const TESTLOCK: usize = 0x190;
    const BIASTESTCTRL: usize = 0x19C;
    const ULFRCOCTRL: usize = 0x03C;
    const UNLOCK: u32 = 0xADE8;

    let emu = |offset| {
        crate::pac::EMU
            .as_ptr()
            .wrapping_byte_add(offset)
            .cast::<u32>()
    };
    let cmu = |offset| {
        crate::pac::CMU
            .as_ptr()
            .wrapping_byte_add(offset)
            .cast::<u32>()
    };
    let modify = |register: *mut u32, clear: u32, set: u32| {
        // SAFETY: these registers exist, and nothing else in the HAL uses them
        unsafe { register.write_volatile(register.read_volatile() & !clear | set) }
    };
    // SAFETY: see above
    unsafe { emu(TESTLOCK).write_volatile(UNLOCK) };
    modify(emu(BIASCONF), 0, 0x74);
    modify(emu(BIASTESTCTRL), 0, 0x8);
    modify(cmu(ULFRCOCTRL), 0xC00, 0);
    modify(emu(BIASTESTCTRL), 0x8, 0);
    // SAFETY: see above
    unsafe { emu(TESTLOCK).write_volatile(0) };
}

// ==== Supply voltage ====

/// Unlock the registers of the supply, until the next power-on (RM 9.5.14)
pub(crate) fn unlock_supply() {
    crate::pac::EMU
        .pwrcfg()
        .write(|w| w.set_pwrcfg(Pwrcfg::Dcdctodvdd));
}

/// The digital part of the chip always gets its supply from `DVDD`
pub(crate) fn supply_from_dvdd(_immediately: bool) {}

/// Go back to the state after a power-on, where a switch connects `DVDD` with the main supply (RM 9.3.4.1)
///
/// If the registers are still locked, the chip is already in this state, and the writes have no effect.
pub(crate) fn reset_supply() {
    supply::limit_bypass_current(true);
    supply::set_mode(Dcdcmode::Bypass);
}

// ==== Peripheral instances ====

// ACMP0 and ACMP1 share an interrupt
acmp::impl_instances!(
    Acmp0: ACMP0, 0, ACMP0;
    Acmp1: ACMP1, 1, ACMP0;
);

i2c::impl_instances!(
    I2c0: I2C0, 0, I2C0, I2c0TxBl, I2c0RxDataAvl;
);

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
);
usart::spi::impl_instances!(Usart0 Usart1);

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
    (PB11, B, 11, Group2),
    (PB12, B, 12, Group3),
    (PB13, B, 13, Group3),
    (PB14, B, 14, Group3),
    (PB15, B, 15, Group3),
    (PC6, C, 6, Group1),
    (PC7, C, 7, Group1),
    (PC8, C, 8, Group2),
    (PC9, C, 9, Group2),
    (PC10, C, 10, Group2),
    (PC11, C, 11, Group2),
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
            Usart0RxDataAvl "USART0 `RXDATAV`" = 12, 0;
            Usart0TxBl "USART0 `TXBL`" = 12, 1;
            Usart0TxEmpty "USART0 `TXEMPTY`" = 12, 2;
            Usart1RxDataAvl "USART1 `RXDATAV`" = 13, 0;
            Usart1TxBl "USART1 `TXBL`" = 13, 1;
            Usart1TxEmpty "USART1 `TXEMPTY`" = 13, 2;
            Usart1RxDataAvlRight "USART1 `RXDATAVRIGHT`" = 13, 3;
            Usart1TxBlRight "USART1 `TXBLRIGHT`" = 13, 4;
            LeUart0RxDataAvl "LEUART0 `RXDATAV`" = 16, 0;
            LeUart0TxBl "LEUART0 `TXBL`" = 16, 1;
            LeUart0TxEmpty "LEUART0 `TXEMPTY`" = 16, 2;
            I2c0RxDataAvl "I2C0 `RXDATAV`" = 20, 0;
            I2c0TxBl "I2C0 `TXBL`" = 20, 1;
            Timer0UfOf "TIMER0 `UFOF`" = 24, 0;
            Timer0Cc0 "TIMER0 `CC0`" = 24, 1;
            Timer0Cc1 "TIMER0 `CC1`" = 24, 2;
            Timer0Cc2 "TIMER0 `CC2`" = 24, 3;
            Timer1UfOf "TIMER1 `UFOF`" = 25, 0;
            Timer1Cc0 "TIMER1 `CC0`" = 25, 1;
            Timer1Cc1 "TIMER1 `CC1`" = 25, 2;
            Timer1Cc2 "TIMER1 `CC2`" = 25, 3;
            Timer1Cc3 "TIMER1 `CC3`" = 25, 4;
            MscWData "MSC `WDATA`" = 48, 0;
            Crypto0Data0Wr "CRYPTO0 `DATA0WR`" = 49, 0;
            Crypto0Data0XWr "CRYPTO0 `DATA0XWR`" = 49, 1;
            Crypto0Data0Rd "CRYPTO0 `DATA0RD`" = 49, 2;
            Crypto0Data1Wr "CRYPTO0 `DATA1WR`" = 49, 3;
            Crypto0Data1Rd "CRYPTO0 `DATA1RD`" = 49, 4;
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
            /// Timer 0
            Timer0(signal: TimerSignal),
            /// Timer 1
            Timer1(signal: TimerSignal4),
            /// Real-Time Counter and Calendar
            Rtcc(signal: rtcc::ChannelId),
            /// Low Energy Timer 0
            Letimer0(signal: timer_le::ChannelId),
            /// Pulse Counter 0
            Pcnt0(signal: PcntSignal),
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
impl_locations!(CtsPin<Usart0>, CtsPin<Usart1> => [
    0 PA4, 1 PA5, 2 PB11, 3 PB12, 4 PB13, 5 PB14, 6 PB15, 7 PC6, 8 PC7, 9 PC8, 10 PC9, 11 PC10,
    12 PC11, 13 PD9, 14 PD10, 15 PD11, 16 PD12, 17 PD13, 18 PD14, 19 PD15, 20 PF0, 21 PF1, 22 PF2,
    23 PF3, 24 PF4, 25 PF5, 26 PF6, 27 PF7, 28 PA0, 29 PA1, 30 PA2, 31 PA3,
]);
impl_locations!(RtsPin<Usart0>, RtsPin<Usart1> => [
    0 PA5, 1 PB11, 2 PB12, 3 PB13, 4 PB14, 5 PB15, 6 PC6, 7 PC7, 8 PC8, 9 PC9, 10 PC10, 11 PC11,
    12 PD9, 13 PD10, 14 PD11, 15 PD12, 16 PD13, 17 PD14, 18 PD15, 19 PF0, 20 PF1, 21 PF2, 22 PF3,
    23 PF4, 24 PF5, 25 PF6, 26 PF7, 27 PA0, 28 PA1, 29 PA2, 30 PA3, 31 PA4,
]);
impl_locations!(ClkOut0Pin => [
    0 PA1, 1 PB15, 2 PC6, 3 PC11, 4 PD9, 5 PD14, 6 PF2, 7 PF7,
]);
impl_locations!(ClkOut1Pin => [
    0 PA0, 1 PB14, 2 PC7, 3 PC10, 4 PD10, 5 PD15, 6 PF3, 7 PF6,
]);
