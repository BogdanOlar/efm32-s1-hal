//! HAL for the Series 1 of the Silicon Labs EFM32 Gecko microcontrollers
//!
//! The part number is selected with a feature, such as `efm32pg1b200f256gm48`. These families are supported so far:
//!
//! | Family                   | Core       | Target                  | Tested on hardware |
//! |--------------------------|------------|-------------------------|--------------------|
//! | EFM32PG1B (Pearl Gecko)  | Cortex-M4F | `thumbv7em-none-eabihf` | Yes                |
//! | EFM32JG1B (Jade Gecko)   | Cortex-M3  | `thumbv7m-none-eabi`    | No                 |
//! | EFM32PG12B (Pearl Gecko) | Cortex-M4F | `thumbv7em-none-eabihf` | No                 |
//! | EFM32JG12B (Jade Gecko)  | Cortex-M3  | `thumbv7m-none-eabi`    | No                 |
//! | EFM32GG11B (Giant Gecko) | Cortex-M4F | `thumbv7em-none-eabihf` | Yes                |
//! | EFM32GG12B (Giant Gecko) | Cortex-M4F | `thumbv7em-none-eabihf` | No                 |
//!
//! ## Feature flags
#![doc = document_features::document_features!()]
//!
// The tests run on the computer, see `CLAUDE.md`
#![cfg_attr(not(test), no_std)]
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
#[cfg(csen)]
pub mod csen;
pub mod dma;
pub mod emu;
pub mod gpio;
pub mod i2c;
pub mod leuart;
#[cfg(feature = "_profile")]
pub mod profile;
pub mod prs;
pub mod rtcc;
mod serial;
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

/// Define [`Peripherals`], with the peripherals before the `;`, and those of the pins after it which the part has
///
/// `build.rs` sets the `cfg` of a pin, which has the same name.
macro_rules! peripherals_struct {
    ($($(#[$cfg:meta])? $name:ident),* $(,)?; $($pin:ident)*) => {
        embassy_hal_internal::peripherals_struct!(
            $($(#[$cfg])? $name,)*
            $(#[cfg($pin)] $pin,)*
        );
    };
}

/// Implement the pin traits of the drivers, such as `ChannelPin<Timer0, 0>`, for pins with their routing locations
macro_rules! impl_locations {
    (@trait $trait:path => [$($loc:literal $pin:ident),* $(,)?]) => {
        $(
            impl $trait for peripherals::$pin {
                fn loc(&self) -> u8 {
                    $loc
                }
            }
        )*
    };
    ($($trait:path),+ => $pins:tt) => {
        $(impl_locations!(@trait $trait => $pins);)+
    };
}

// What differs between the chips: peripherals, interrupts, pins, and the lists which the drivers turn into types.
//
// `interrupt_mod!`, which it uses, also re-exports `cortex_m_rt::interrupt` behind an `rt` feature, which this crate
// doesn't have (the PAC's `rt` feature is enabled in every build for the chip), see `[lints.rust]` in `Cargo.toml`
#[cfg_attr(any(efm32pg1b, efm32jg1b), path = "chip/efm32pg1b.rs")]
#[cfg_attr(any(efm32pg12b, efm32jg12b), path = "chip/efm32pg12b.rs")]
#[cfg_attr(efm32gg11b, path = "chip/efm32gg11b.rs")]
#[cfg_attr(efm32gg12b, path = "chip/efm32gg12b.rs")]
// The unsafe traits of `interrupt_mod!` come without a `# Safety` section
#[allow(clippy::missing_safety_doc)]
mod chip;

pub use chip::{Peripherals, interrupt, peripherals};
pub use embassy_hal_internal::{Peri, PeripheralType};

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
/// let dma = dma::Dma::new(p.Ldma, Irqs);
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
                $crate::handle_interrupt($crate::interrupt::Interrupt::$irq, || unsafe {
                    $(
                        $(#[cfg($cond_handler)])?
                        <$handler as $crate::interrupt::typelevel::Handler<$crate::interrupt::typelevel::$irq>>::on_interrupt();
                    )*
                });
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

/// Runs the handlers of an interrupt, for [`bind_interrupts!`]. The profiler has to know when they run
#[doc(hidden)]
#[inline(always)]
pub fn handle_interrupt(_interrupt: interrupt::Interrupt, handlers: impl FnOnce()) {
    // Only the parts of the profiler which know when the CPU sleeps have a use for it
    #[cfg(all(feature = "profile-interrupts", feature = "_profile-cpu"))]
    let start = profile::interrupt_start();

    handlers();

    #[cfg(all(feature = "profile-interrupts", feature = "_profile-cpu"))]
    profile::interrupt_end(_interrupt as u16, start);
}

/// HAL configuration, see [`init`]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct Config {
    /// Clock tree configuration
    pub clocks: cmu::ClockConfig,
    /// Sleep in EM2 or EM3 instead of EM1 whenever nothing needs the high frequency clocks, see [`emu`]. Off by default
    pub deep_sleep: bool,
    /// How the board supplies the digital part of the chip, for example with the DC-DC converter
    pub supply: emu::Supply,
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
///     ..Default::default()
/// });
/// ```
///
/// The LFXO is turned off if the configuration doesn't use it: it keeps running during a reset, and an earlier program may have
/// started it.
///
/// If embassy support feature is enabled, the embassy time driver will also be initialized. Its low frequency clock
/// (`lfa` for the `efemb-timdrv-letim0-*` features, `lfe` for the `efemb-timdrv-rtcc-*` features) doesn't have to be
/// configured: it defaults to the internal oscillator which matches the tick rate. A 32.768 kHz crystal can be selected
/// for a more accurate time. This clock can't be changed afterwards: [`cmu::Cmu`] leaves it alone.
///
/// # Panics
///
/// This may be called only once; a second call panics. It also panics if the frequency of the clock configured for the
/// embassy time driver is not equal to the tick rate.
pub fn init(config: Config) -> Peripherals {
    // Return the HAL peripherals
    let peripherals = Peripherals::take();

    gpio::init();
    chip::init_emu();
    emu::supply::init(config.supply);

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
        .with_init_config(&clocks)
        .without_unused_lf_oscillators()
        .freeze();

    // If embassy feature is enabled, initialize the timer driver for it
    #[cfg(feature = "_timdrv-letim0")]
    timer_le::efemb::time_driver::Ticker::<peripherals::LeTimer0>::init();
    #[cfg(feature = "_timdrv-rtcc")]
    rtcc::efemb::time_driver::Ticker::init();

    // The time and the frequency of the core clock are only known from now on
    #[cfg(feature = "_profile")]
    profile::reset();

    if config.deep_sleep {
        emu::enable_deep_sleep();
    }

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

/// Peripheral single-cycle read-modify-write
///
/// The EFM32 Gecko supports bit set and bit clear access to all peripherals except those listed in
/// Table 4.1 Peripherals that Do Not Support Bit Set and Bit Clear on page 38. The bit set and bit clear functionality
/// (also called Bit Access) enables modification of bit fields (single bit or multiple bit wide) without the need to
/// perform a read-modify-write (though it is functionally equivalent). Also, the operation is contained within a single
/// bus access (for HF peripherals), unlike the Bit-banding operation described in section 4.2.2 Bit-banding which
/// consumes two bus accesses per operation. All AHB masters can utilize this feature.
///
/// See the [reference manual](https://www.silabs.com/documents/public/reference-manuals/EFM32PG1-ReferenceManual.pdf#page=38) of the EFM32PG1, section 4.2.3.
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

/// Registers of a peripheral, through its singleton
///
/// A driver only uses the registers of the peripheral which it was given, with [`Self::regs`]. [`Self::REGS`] is for the
/// code which has no driver, such as the interrupt handlers.
pub(crate) trait Registers: embassy_hal_internal::PeripheralType + 'static {
    /// Type of the register block in the PAC
    type Block: Copy;
    const REGS: Self::Block;

    #[inline(always)]
    fn regs(&self) -> Self::Block {
        Self::REGS
    }
}

/// Implement [`Registers`] for a singleton: its name, and the type and name of its register block in the PAC
macro_rules! impl_registers {
    ($peri:ident: $block:path = $regs:ident) => {
        impl $crate::Registers for $crate::peripherals::$peri {
            type Block = $block;
            const REGS: $block = $crate::pac::$regs;
        }
    };
}
pub(crate) use impl_registers;

mod sealed {
    /// Sealed (typestate) marker trait for singleton types.
    /// Used to ensure that certain types may not be instantiated outside this crate.
    pub trait Sealed {}
}

pub(crate) use sealed::Sealed;
