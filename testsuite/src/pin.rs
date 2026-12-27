//! Checks for the pins of all the drivers

use defmt::assert_eq;
use efm32_s1_hal::{
    gpio::{Drive, Level, Output, Pin},
    pac, Peri,
};

/// Reads the level of a pin, even while a driver owns it
pub fn is_high(pin: &Peri<'_, impl Pin>) -> impl Fn() -> bool {
    let (port, pin) = (pin.port() as usize, pin.pin());
    move || pac::GPIO.port(port).din().read().din() & (1 << pin) != 0
}

/// Check that no peripheral drives the pin any more: a GPIO output controls it
pub fn check_released(pin: Peri<'_, impl Pin>) {
    let is_high = is_high(&pin);
    let mut output = Output::new(pin, Level::Low, Drive::Primary);
    for level in [Level::Low, Level::High, Level::Low] {
        output.set_level(level);
        cortex_m::asm::delay(100);
        assert_eq!(Level::from(is_high()), level);
    }
}
