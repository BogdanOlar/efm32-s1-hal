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

/// Wait for the level of a pin to settle (at least 100 us), since the pull resistors are weak
pub fn settle() {
    cortex_m::asm::delay(4_000);
}

/// Access to the registers of a pin which is owned by a driver
#[derive(Clone, Copy)]
pub struct PinId {
    port: usize,
    pin: u8,
}

impl PinId {
    /// The given pin
    pub fn of(pin: &Peri<'_, impl Pin>) -> Self {
        Self {
            port: pin.port() as usize,
            pin: pin.pin(),
        }
    }

    /// Pull the pin to `level`: in the `INPUTPULL*` modes, `DOUT` selects the pull direction
    pub fn pull(self, level: Level) {
        critical_section::with(|_| {
            pac::GPIO.port(self.port).dout().modify(|w| {
                let mask = 1 << self.pin;
                w.set_dout(match level {
                    Level::High => w.dout() | mask,
                    Level::Low => w.dout() & !mask,
                })
            });
        });
    }

    /// `MODE` field of the pin, 0 if it's disconnected
    pub fn mode(self) -> u32 {
        let port = pac::GPIO.port(self.port);
        let modes = match self.pin {
            ..8 => port.model().read().0,
            8.. => port.modeh().read().0,
        };
        (modes >> ((self.pin % 8) * 4)) & 0xF
    }
}
