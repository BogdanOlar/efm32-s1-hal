//! HAL for the Series 1 of the Silicon Labs EFM32 Gecko microcontrollers
//!
//! Only the EFM32PG1B (Pearl Gecko) is supported so far.
//!
//! ## Feature flags
#![doc = document_features::document_features!()]
//!
#![no_std]
#![warn(missing_docs)]
#![warn(clippy::missing_safety_doc)]
#![cfg_attr(docsrs, feature(doc_cfg))]
// #![warn(clippy::undocumented_unsafe_blocks)]

pub use efm32_s1_pac as pac;

// Must come before the other modules, so that its macros are visible in them
mod fmt;

pub mod acmp;
pub mod cmu;
pub mod crc;
pub mod dma;
pub mod gpio;
pub mod prs;
pub mod rtcc;
pub mod timer;
pub mod timer_le;
pub mod usart;

/// Same as `embassy_hal_internal::peripherals_definition!`, except for the `defmt::Format` implementation
///
/// `Peri` formats its peripheral by calling `Format::format()`, which panics if the implementation is derived (as
/// `embassy_hal_internal` does), since derived implementations only support being formatted by the `defmt` macros.
macro_rules! peripherals_definition {
    ($($(#[$cfg:meta])? $name:ident),* $(,)?) => {
        /// Types for the peripheral singletons.
        pub mod peripherals {
            $(
                $(#[$cfg])?
                #[allow(non_camel_case_types)]
                #[doc = concat!(stringify!($name), " peripheral")]
                #[derive(Debug)]
                pub struct $name { _private: () }

                $(#[$cfg])?
                impl $name {
                    /// Unsafely create an instance of this peripheral out of thin air.
                    ///
                    /// # Safety
                    ///
                    /// You must ensure that you're only using one instance of this type at a time.
                    #[inline]
                    pub const unsafe fn steal() -> embassy_hal_internal::Peri<'static, Self> {
                        unsafe { embassy_hal_internal::Peri::new_unchecked(Self { _private: () }) }
                    }
                }

                #[cfg(feature = "defmt")]
                $(#[$cfg])?
                impl defmt::Format for $name {
                    fn format(&self, f: defmt::Formatter) {
                        defmt::write!(f, "{=str}", stringify!($name))
                    }
                }

                $(#[$cfg])?
                embassy_hal_internal::impl_peripheral!($name);
            )*
        }
    };
}

// Generate the HAL peripheral types. Every pin of the chip has a type, even the pins that the package doesn't bond
// out, so that the pin tables of the drivers don't depend on the package.
peripherals_definition!(
    Acmp0, Adc, Idac, Gpio, I2c, Usart0, Usart1, Timer0, Timer1, Gpcrc, Cryotimer, Rtcc, LeTimer0,
    LeUart0, Pcnt, Wdog0, Msc, Fpueh, Ldma, Emu, Cmu, Rmu, Prs, Crypto,
    // GPIO pins
    PA0, PA1, PA2, PA3, PA4, PA5, PB11, PB12, PB13, PB14, PB15, PC6, PC7, PC8, PC9, PC10, PC11,
    PD9, PD10, PD11, PD12, PD13, PD14, PD15, PF0, PF1, PF2, PF3, PF4, PF5, PF6, PF7,
    // GPIO external interrupts
    Exti0, Exti1, Exti2, Exti3, Exti4, Exti5, Exti6, Exti7, Exti8, Exti9, Exti10, Exti11, Exti12,
    Exti13, Exti14, Exti15,
    // The debug pins PF0..PF3, released as GPIO pins with `gpio::debug::release`
    #[cfg(feature = "use_debug_pins_as_gpio")]
    DebugPins,
);

// Generate the HAL peripheral singletons. Corresponding drivers can use these to create driver instances.
embassy_hal_internal::peripherals_struct!(
    Acmp0,
    Adc,
    Idac,
    Gpio,
    I2c,
    Usart0,
    Usart1,
    Timer0,
    Timer1,
    Gpcrc,
    Cryotimer,
    // Only hand out the Rtcc HAL peripheral if it is **not** used for the embassy timer driver
    #[cfg(not(feature = "_timdrv-rtcc"))]
    Rtcc,
    // Only hand out the LeTimer0 HAL peripheral if it is **not** used for the embassy timer driver
    #[cfg(not(feature = "_timdrv-letim0"))]
    LeTimer0,
    LeUart0,
    Pcnt,
    Wdog0,
    Msc,
    Fpueh,
    Ldma,
    Emu,
    Cmu,
    Rmu,
    Prs,
    Crypto,
    // GPIO pins bonded out by the package. The debug pins PF0..PF3 are released with `gpio::debug::release`.
    PA0,
    PA1,
    #[cfg(feature = "qfn48")]
    PA2,
    #[cfg(feature = "qfn48")]
    PA3,
    #[cfg(feature = "qfn48")]
    PA4,
    #[cfg(feature = "qfn48")]
    PA5,
    PB11,
    PB12,
    PB13,
    PB14,
    PB15,
    #[cfg(feature = "qfn48")]
    PC6,
    #[cfg(any(feature = "qfn32", feature = "qfn48"))]
    PC7,
    #[cfg(any(feature = "qfn32", feature = "qfn48"))]
    PC8,
    #[cfg(any(feature = "qfn32", feature = "qfn48"))]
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
    #[cfg(any(feature = "qfn32", feature = "qfn48"))]
    PF4,
    #[cfg(feature = "qfn48")]
    PF5,
    #[cfg(feature = "qfn48")]
    PF6,
    #[cfg(feature = "qfn48")]
    PF7,
    // GPIO external interrupts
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
    DebugPins,
);

pub use embassy_hal_internal::{Peri, PeripheralType};

// Generate the `interrupt` module, with one type per interrupt in `interrupt::typelevel` (used by `bind_interrupts!`).
// The macro also re-exports `cortex_m_rt::interrupt` behind an `rt` feature, which this crate doesn't have (the PAC's
// `rt` feature is always enabled), see `[lints.rust]` in `Cargo.toml`
embassy_hal_internal::interrupt_mod!(
    EMU, WDOG0, LDMA, GPIO_EVEN, TIMER0, USART0_RX, USART0_TX, ACMP0, ADC0, IDAC0, I2C0, GPIO_ODD,
    TIMER1, USART1_RX, USART1_TX, LEUART0, PCNT0, CMU, MSC, CRYPTO, LETIMER0, RTCC, CRYOTIMER,
    FPUEH,
);

/// Bind interrupt handlers to interrupts
///
/// This defines the interrupt vectors, each calling the listed handlers in order, and a `Copy` struct which proves the
/// bindings to the drivers' constructors (which then check at compile time that their interrupt is bound to their
/// `InterruptHandler`).
///
/// ```rust,ignore
/// use efm32_s1_hal::{bind_interrupts, dma, gpio::exti};
///
/// bind_interrupts!(struct Irqs {
///     LDMA => dma::InterruptHandler;
///     GPIO_EVEN => exti::InterruptHandler;
///     GPIO_ODD => exti::InterruptHandler;
/// });
///
/// let dma = dma::Dma::init(p.Ldma, Irqs);
/// ```
///
/// Your own handlers (types implementing [`interrupt::typelevel::Handler`]) can be listed too. The HAL's handlers
/// clear the interrupt flags they handle, so list your handler **before** the HAL's handler if it needs to see them:
///
/// ```rust,ignore
/// bind_interrupts!(struct Irqs {
///     TIMER0 => MyHandler, timer::InterruptHandler<peripherals::Timer0>;
/// });
/// ```
#[macro_export]
macro_rules! bind_interrupts {
    ($(#[$outer:meta])* $vis:vis struct $name:ident {
        $(
            $(#[doc = $doc:literal])*
            $(#[cfg($cond_irq:meta)])?
            $irq:ident => $(
                $(#[cfg($cond_handler:meta)])?
                $handler:ty
            ),*;
        )*
    }) => {
        #[derive(Copy, Clone)]
        $(#[$outer])*
        $vis struct $name;

        $(
            #[allow(non_snake_case)]
            #[unsafe(no_mangle)]
            $(#[cfg($cond_irq)])?
            $(#[doc = $doc])*
            unsafe extern "C" fn $irq() {
                unsafe {
                    $(
                        $(#[cfg($cond_handler)])?
                        <$handler as $crate::interrupt::typelevel::Handler<$crate::interrupt::typelevel::$irq>>::on_interrupt();
                    )*
                }
            }

            $(#[cfg($cond_irq)])?
            $crate::bind_interrupts!(@inner
                $(
                    $(#[cfg($cond_handler)])?
                    unsafe impl $crate::interrupt::typelevel::Binding<$crate::interrupt::typelevel::$irq, $handler> for $name {}
                )*
            );
        )*
    };
    (@inner $($t:tt)*) => {
        $($t)*
    }
}

/// HAL configuration, see [`init`]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Config {
    /// Clock tree configuration
    pub clocks: cmu::ClockConfig,
}

/// Initialize the HAL with the given configuration, and return the (HAL) peripheral singletons.
///
/// ```rust,ignore
/// // Default clocks: 19 MHz from the internal HFRCO
/// let p = efm32_s1_hal::init(Default::default());
///
/// // 40 MHz crystal
/// let p = efm32_s1_hal::init(efm32_s1_hal::Config {
///     clocks: ClockConfig::hfxo(40_000_000),
/// });
/// ```
///
/// If embassy support feature is enabled, the embassy time driver will also be initialized. Its low frequency clock
/// (`lfa` for the `efemb-timdrv-letim0-*` features, `lfe` for the `efemb-timdrv-rtcc-*` features) doesn't have to be
/// configured: it defaults to the internal oscillator which matches the tick rate. A 32.768 kHz crystal can be selected
/// for a more accurate time.
///
/// # Panics
///
/// This may be called only once; a second call panics. It also panics if the frequency of the clock configured for the
/// embassy time driver is not equal to the tick rate.
pub fn init(config: Config) -> Peripherals {
    // Return the HAL peripherals
    let peripherals = Peripherals::take();

    gpio::init();

    #[cfg_attr(not(feature = "_timdrv"), allow(unused_mut))]
    let mut clocks = config.clocks;
    #[cfg(feature = "_timdrv-letim0")]
    {
        clocks.lfa = Some(time_driver_clock(clocks.lfa));
    }
    #[cfg(feature = "_timdrv-rtcc")]
    {
        clocks.lfe = Some(time_driver_clock(clocks.lfe));
    }

    cmu::Cmu::new(unsafe { peripherals.Cmu.clone_unchecked() })
        .with_config(&clocks)
        .freeze();

    // If embassy feature is enabled, initialize the timer driver for it
    #[cfg(feature = "_timdrv-letim0")]
    timer_le::efemb::time_driver::Ticker::<peripherals::LeTimer0>::init();
    #[cfg(feature = "_timdrv-rtcc")]
    rtcc::efemb::time_driver::Ticker::init();

    peripherals
}

/// Clock source of the embassy time driver: the `configured` one, or else the internal oscillator matching the tick rate
#[cfg(feature = "_timdrv")]
fn time_driver_clock(configured: Option<cmu::LfClockSource>) -> cmu::LfClockSource {
    use cmu::LfClockSource;
    use embassy_time_driver::TICK_HZ;

    let source = configured.unwrap_or(if TICK_HZ == LfClockSource::UlfRco.frequency() as u64 {
        LfClockSource::UlfRco
    } else {
        LfClockSource::LfRco
    });
    assert!(
        source.frequency() as u64 == TICK_HZ,
        "The clock of the embassy time driver doesn't match its tick rate"
    );
    source
}

// Compile-time error unless exactly one embassy time driver is selected
#[cfg(feature = "_efemb")]
const _: () = {
    const TIMDRV_COUNT: usize =
        cfg!(feature = "_timdrv-letim0") as usize + cfg!(feature = "_timdrv-rtcc") as usize;

    ::core::assert!(
        TIMDRV_COUNT == 1,
        "Embassy feature needs exactly one timer driver specified with one of the `efemb-timdrv-*` features"
    );
};

/// Convenience module which exports the most used types for each module
pub mod prelude {
    pub use crate::{
        cmu::{ClockConfig, Cmu, HfClockPrescaler, HfClockSource, LfClockSource},
        gpio::{
            DataInCtrl, Drive, DriveStrength, Flex, Gpio, GpioError, Input, Level, Output,
            OutputOpenDrain, Pull,
        },
        usart::spi::{BitOrder, Config, SpiError, SpiParts, dma::Spi},
    };
    pub use efm32_s1_pac as pac;
    pub use embedded_hal::{
        delay::DelayNs,
        digital::{InputPin, OutputPin, PinState, StatefulOutputPin},
        pwm::SetDutyCycle,
        spi::{self, SpiBus},
    };
}

/// Peripheral single-cycle read-modify-write
///
/// The EFM32 Gecko supports bit set and bit clear access to all peripherals except those listed in
/// Table 4.1 Peripherals that Do Not Support Bit Set and Bit Clear on page 38. The bit set and bit clear functionality
/// (also called Bit Access) enables modification of bit fields (single bit or multiple bit wide) without the need to
/// perform a read-modify-write (though it is functionally equivalent). Also, the operation is contained within a single
/// bus access (for HF peripherals), unlike the Bit-banding operation described in section 4.2.2 Bit-banding which
/// consumes two bus accesses per operation. All AHB masters can utilize this feature.
///
/// See [Documentation](../../doc/efm32pg1-rm.pdf#page919)
trait SingleCycleRMW {
    const BIT_CLEAR_BASE_ADDR: usize = 0x44000000;
    const BIT_SET_BASE_ADDR: usize = 0x46000000;
    const PERIPHERALS_BASE_ADDR: usize = 0x40000000;

    /// Single cycle bit(s) set
    ///
    /// **WARNING**: don't use this for **EMU**, **RMU**, and **CRYOTIMER** peripheral registers, nor for the ones of the
    /// low energy peripherals (**WDOG**, **PCNT**, **LEUART**, **LETIMER** and **RTCC**, see the errata EFR_E201)!
    fn sc_set(&self, mask: u32);

    /// Single cycle bit(s) clear
    ///
    /// **WARNING**: don't use this for **EMU**, **RMU**, and **CRYOTIMER** peripheral registers, nor for the ones of the
    /// low energy peripherals (**WDOG**, **PCNT**, **LEUART**, **LETIMER** and **RTCC**, see the errata EFR_E201)!
    fn sc_clear(&self, mask: u32);
}

impl<T: Copy, A: crate::pac::common::Access> SingleCycleRMW for crate::pac::common::Reg<T, A> {
    fn sc_set(&self, mask: u32) {
        let addr = Self::BIT_SET_BASE_ADDR + (self.as_ptr().addr() - Self::PERIPHERALS_BASE_ADDR);
        unsafe { (addr as *mut u32).write_volatile(mask) };
    }

    fn sc_clear(&self, mask: u32) {
        let addr = Self::BIT_CLEAR_BASE_ADDR + (self.as_ptr().addr() - Self::PERIPHERALS_BASE_ADDR);
        unsafe { (addr as *mut u32).write_volatile(mask) };
    }
}

mod sealed {
    /// Sealed (typestate) marker trait for singleton types.
    /// Used to ensure that certain types may not be instantiated outside this crate.
    pub trait Sealed {}
}

pub(crate) use sealed::Sealed;
