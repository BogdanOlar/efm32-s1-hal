//! Debug pins
//!
//! With the `use_debug_pins_as_gpio` feature flag, the debug (SWD/JTAG) pins can be used as GPIO pins: `PF0`, `PF1`,
//! `PF2`, and `PF3` (`PF5` on the EFM32GG11B and EFM32GG12B).
//!
//! They are not part of [`crate::Peripherals`]: release them from the debug function with [`release`], which takes
//! the `p.DebugPins` singleton.
//!
//! **WARNING**: releasing the debug pins disconnects the debugger, which can't reconnect until the pins are given back
//! to the debug function with [`reclaim`], or until the next reset (see the `use_debug_pins_as_gpio` feature).
//!
//! To give the pins back to the debug function later, lend them to the GPIO drivers with [`Peri::reborrow`] instead
//! of moving them, so that the [`Pins`] stay whole. [`reclaim`] can only be called once the drivers using
//! the pins are dropped:
//!
//! ```rust,no_run
//! use efm32_s1_hal::gpio::{Drive, Input, Level, Output, Pull, debug};
//!
//! let p = efm32_s1_hal::init(Default::default());
//!
//! // Fails if a debugger is attached, and gives the `DebugPins` singleton back
//! let mut pins = debug::release(p.DebugPins)?;
//!
//! {
//!     // The drivers borrow the pins, `pins` keeps owning them
//!     let mut led = Output::new(pins.PF2.reborrow(), Level::Low, Drive::Primary);
//!     let button = Input::new(pins.PF0.reborrow(), Pull::Up);
//!
//!     if button.is_low() {
//!         led.set_high();
//!     }
//! } // The drivers are dropped (and the pins disconnected), which ends the borrows
//!
//! // Give the pins back to the debug function: a debugger can attach again, without a reset
//! let debug_pins = debug::reclaim(pins);
//!
//! // The `DebugPins` singleton can be used to release the pins again
//! let pins = debug::release(debug_pins)?;
//! # Ok::<(), efm32_s1_hal::Peri<'static, efm32_s1_hal::peripherals::DebugPins>>(())
//! ```
//!
//! Pins **moved** into a driver (e.g. `Output::new(pins.PF2, ...)`) aren't given back by the driver, so the debug pins
//! can't be reclaimed after that.

use crate::{SingleCycleRMW, gpio::port::PortId, pac::gpio::vals::Mode, peripherals};
use embassy_hal_internal::Peri;

/// Define [`Pins`]. The `TDI` pin isn't the same on all the chips: its name, and its number in port F
macro_rules! define_debug_pins {
    ($tdi:ident $tdi_number:literal) => {
        /// The debug pins, released as GPIO pins
        #[allow(non_snake_case)]
        #[derive(Debug)]
        #[cfg_attr(feature = "defmt", derive(defmt::Format))]
        pub struct Pins {
            /// SWD clock / JTAG TCK pin (`DBG_SWCLKTCK`)
            pub PF0: Peri<'static, peripherals::PF0>,
            /// SWD data / JTAG TMS pin (`DBG_SWDIOTMS`)
            pub PF1: Peri<'static, peripherals::PF1>,
            /// JTAG TDO pin (`DBG_TDO`), also Serial Wire Output location 0 (`DBG_SWO #0`)
            pub PF2: Peri<'static, peripherals::PF2>,
            /// JTAG TDI pin (`DBG_TDI`)
            pub $tdi: Peri<'static, peripherals::$tdi>,
        }

        impl Pins {
            /// Numbers of the pins in port F
            const NUMBERS: [usize; 4] = [0, 1, 2, $tdi_number];

            /// Create the singletons of the pins
            ///
            /// # Safety
            ///
            /// The caller must have the `DebugPins` singleton, which stands for these pins
            unsafe fn steal() -> Self {
                unsafe {
                    Self {
                        PF0: peripherals::PF0::steal(),
                        PF1: peripherals::PF1::steal(),
                        PF2: peripherals::PF2::steal(),
                        $tdi: peripherals::$tdi::steal(),
                    }
                }
            }
        }
    };
}
crate::chip::gpio_debug_pins!(define_debug_pins);

/// Release the debug pins from the debug function, to use them as GPIO pins
///
/// The debug function can't be disabled while a debugger is attached (RM 26.3.4.2.3). In this case the `DebugPins`
/// singleton is returned as the error, so that the release can be tried again later.
pub fn release(
    pins: Peri<'static, peripherals::DebugPins>,
) -> Result<Pins, Peri<'static, peripherals::DebugPins>> {
    let gpio = crate::pac::GPIO;

    // Make sure Data In Disable is clear for port `F`, so that the released pins can be read
    gpio.port(PortId::F as usize)
        .ctrl()
        .modify(|w| w.set_din_dis(false));

    // Try to disable the debug pins function
    gpio.routepen().modify(|w| {
        w.set_swclktckpen(false);
        w.set_swdiotmspen(false);
        w.set_swvpen(false);
        w.set_tdipen(false);
        w.set_tdopen(false)
    });

    // If the debugger is still attached, then the write above has had no effect
    if debug_pins_enabled() {
        return Err(pins);
    }

    // SAFETY: the `DebugPins` singleton, consumed here, stands for these four pins
    Ok(unsafe { Pins::steal() })
}

/// Give the debug pins back to the debug function
///
/// This undoes [`release`]: the pins are returned to their reset configuration (disabled, `DOUT` cleared,
/// over-voltage tolerance enabled), then their debug connections are re-enabled in `GPIO_ROUTEPEN`. The inputs of
/// port F are turned on again, if [`Port::set_din_dis`](crate::gpio::port::Port::set_din_dis) has disabled them.
/// A debugger can then attach again (without a reset).
pub fn reclaim(pins: Pins) -> Peri<'static, peripherals::DebugPins> {
    let port = crate::pac::GPIO.port(PortId::F as usize);

    // They stood for the pins, and have no destructor
    let _ = pins;

    critical_section::with(|_| {
        // Reset configuration of the pins, so that they don't fight the debugger
        port.model().modify(|w| {
            for n in Pins::NUMBERS {
                w.set_mode(n, Mode::Disabled);
            }
        });
        for n in Pins::NUMBERS {
            port.dout().sc_clear(1 << n);
            port.ovtdis().sc_clear(1 << n);
        }

        // The debugger can't reach the chip without the inputs of its pins
        port.ctrl().modify(|w| w.set_din_dis(false));

        // Reset values of the debug connections (`SWVPEN` is disabled after reset)
        crate::pac::GPIO.routepen().modify(|w| {
            w.set_swclktckpen(true);
            w.set_swdiotmspen(true);
            w.set_swvpen(false);
            w.set_tdipen(true);
            w.set_tdopen(true)
        });
    });

    // SAFETY: the `Pins`, consumed above, stood for the `DebugPins` singleton
    unsafe { peripherals::DebugPins::steal() }
}

/// Check if debug pins are enabled
pub fn debug_pins_enabled() -> bool {
    let routepen = crate::pac::GPIO.routepen().read();

    routepen.swclktckpen()
        || routepen.swdiotmspen()
        || routepen.swvpen()
        || routepen.tdipen()
        || routepen.tdopen()
}
