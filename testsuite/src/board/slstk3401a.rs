//! Silicon Labs SLSTK3401A, the EFM32PG1 starter kit

use efm32_s1_hal::pac::msc::vals::Mode;

/// Frequency of the high frequency crystal
pub const HFXO: u32 = 40_000_000;
/// Wait states of the flash at this frequency
pub const HFXO_WAIT_STATES: Mode = Mode::Ws1;
/// Frequency of the low frequency crystal
pub const LFXO: u32 = 32_768;
