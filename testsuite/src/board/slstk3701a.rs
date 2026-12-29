//! Silicon Labs SLSTK3701A, the EFM32GG11 starter kit

use efm32_s1_hal::{
    emu::{Capacitor, Supply},
    pac::msc::vals::Mode,
    peripherals,
};

#[path = "si7021.rs"]
pub mod si7021;

/// Frequency of the high frequency crystal
pub const HFXO: u32 = 50_000_000;
/// Wait states of the flash at this frequency
pub const HFXO_WAIT_STATES: Mode = Mode::Ws2;
/// Frequency of the low frequency crystal
pub const LFXO: u32 = 32_768;
/// The board has the circuit for the DC-DC converter. Never use `Supply::External`, which would leave `DVDD` without a supply.
pub const SUPPLY: Supply = Supply::DcDcLowNoise(CAPACITOR);
/// Capacitor of the converter (measured: 3.2 µF at this voltage)
pub const CAPACITOR: Capacitor = Capacitor::Uf4_7;

/// The I2C bus of the Si7021 sensor: `sensor!(p, SCL)` is `p.PI5`
#[rustfmt::skip]
#[macro_export]
macro_rules! sensor {
    ($p:ident, I2C) => { $p.I2c2 };
    ($p:ident, SCL) => { $p.PI5 };
    ($p:ident, SDA) => { $p.PI4 };
    // The sensor and the pull-up resistors of the bus are powered while this pin is high
    ($p:ident, ENABLE) => { $p.PB3 };
}

/// Type of `sensor!(p, I2C)`
pub type SensorI2c = peripherals::I2c2;

/// The pads of the touch slider, from left to right: `slider!(p, PAD0)` is `p.PB6`
#[rustfmt::skip]
#[macro_export]
macro_rules! slider {
    ($p:ident, PAD0) => { $p.PB6 };
    ($p:ident, PAD1) => { $p.PB15 };
    ($p:ident, PAD2) => { $p.PB4 };
    ($p:ident, PAD3) => { $p.PA7 };
}
