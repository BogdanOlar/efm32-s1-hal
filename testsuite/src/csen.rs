//! Checks for the capacitive sense drivers

use crate::pin::PinId;
use efm32_s1_hal::{
    cmu::{ClockConfig, Clocks, Cmu, LfBClockSource},
    gpio::Level,
    pac,
};

/// Clock of the timer of the module, which keeps running in EM2
#[cfg(feature = "_board")]
pub const CLOCK_SOURCE: LfBClockSource = LfBClockSource::LfXO(crate::board::LFXO);
#[cfg(not(feature = "_board"))]
pub const CLOCK_SOURCE: LfBClockSource = LfBClockSource::LfRco;

/// Same as [`crate::init`], with [`CLOCK_SOURCE`]
pub fn init() -> Clocks {
    crate::enable_cycle_counter();
    let p = efm32_s1_hal::init(efm32_s1_hal::Config {
        clocks: ClockConfig {
            lfb: Some(CLOCK_SOURCE),
            ..crate::clock_config()
        },
        deep_sleep: true,
        supply: crate::SUPPLY,
    });
    Cmu::new(p.Cmu).freeze()
}

/// The four inputs of the tests, and their pins: `let (mut inputs, pins) = csen_inputs!(p);`
#[macro_export]
macro_rules! csen_inputs {
    ($p:ident) => {{
        let pins = (
            $crate::peri!($p, CSEN_INPUT0),
            $crate::peri!($p, CSEN_INPUT1),
            $crate::peri!($p, CSEN_INPUT2),
            $crate::peri!($p, CSEN_INPUT3),
        );
        let ids = [
            $crate::pin::PinId::of(&pins.0),
            $crate::pin::PinId::of(&pins.1),
            $crate::pin::PinId::of(&pins.2),
            $crate::pin::PinId::of(&pins.3),
        ];
        let inputs = [
            efm32_s1_hal::csen::Input::new(pins.0),
            efm32_s1_hal::csen::Input::new(pins.1),
            efm32_s1_hal::csen::Input::new(pins.2),
            efm32_s1_hal::csen::Input::new(pins.3),
        ];
        (inputs, ids)
    }};
}

/// How much the value of an input rises at least when it's [touched](touch), with any gain. Measured: 11000 to 15000
pub const TOUCH: u16 = 5_000;
/// How much two values of the same input differ at most. Measured, in 20 000 single samples of 12 bits: up to 100 for the inputs
/// of `APORT1`, and up to 200 for the ones of `APORT3`. With an average of 16 samples it's 35
pub const NOISE: u16 = 400;

/// Stands in for a finger on the pad of an input: the pull-down resistor of the pin takes a part of the current which
/// charges it, as more capacitance would
pub fn touch(pin: PinId, is_touched: bool) {
    // `INPUTPULL`, or `DISABLED`
    let mode = if is_touched { 2 } else { 0 };
    let shift = (pin.number() % 8) * 4;
    let port = pac::GPIO.port(pin.port());
    pin.pull(Level::Low);
    critical_section::with(|_| match pin.number() {
        ..8 => port
            .model()
            .modify(|w| w.0 = w.0 & !(0xF << shift) | mode << shift),
        8.. => port
            .modeh()
            .modify(|w| w.0 = w.0 & !(0xF << shift) | mode << shift),
    });
}

/// Whether two values of an input are the same, except for the noise
pub fn is_same(a: u16, b: u16) -> bool {
    a.abs_diff(b) <= NOISE
}

/// Whether the second value is the one of a touched input, if the first one is the one without
pub fn is_touched(untouched: u16, value: u16) -> bool {
    value >= untouched.saturating_add(TOUCH)
}
