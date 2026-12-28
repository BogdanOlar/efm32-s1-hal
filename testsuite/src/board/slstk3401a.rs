//! Silicon Labs SLSTK3401A, the EFM32PG1 starter kit

use efm32_s1_hal::{
    emu::{Capacitor, Supply},
    pac::msc::vals::Mode,
    peripherals,
};

#[path = "si7021.rs"]
pub mod si7021;

/// Frequency of the high frequency crystal
pub const HFXO: u32 = 40_000_000;
/// Wait states of the flash at this frequency
pub const HFXO_WAIT_STATES: Mode = Mode::Ws1;
/// Frequency of the low frequency crystal
pub const LFXO: u32 = 32_768;
/// The board has the circuit for the DC-DC converter. Never use `Supply::External`, which would leave `DVDD` without a supply.
pub const SUPPLY: Supply = Supply::DcDcLowNoise(CAPACITOR);
/// Capacitor of the converter (measured: 0.6 µF at this voltage)
pub const CAPACITOR: Capacitor = Capacitor::Uf1;

/// The I2C bus of the Si7021 sensor: `sensor!(p, SCL)` is `p.PC11`
#[rustfmt::skip]
#[macro_export]
macro_rules! sensor {
    ($p:ident, I2C) => { $p.I2c0 };
    ($p:ident, SCL) => { $p.PC11 };
    ($p:ident, SDA) => { $p.PC10 };
    // The sensor and the pull-up resistors of the bus are powered while this pin is high
    ($p:ident, ENABLE) => { $p.PD9 };
}

/// Type of `sensor!(p, I2C)`
pub type SensorI2c = peripherals::I2c0;
