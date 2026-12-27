//! Build with `cargo build --example gpio --features="defmt"`

#![no_main]
#![no_std]

use cortex_m_rt::entry;
use defmt_rtt as _;
use efm32_hal::prelude::*;
use panic_probe as _;

#[entry]
fn main() -> ! {
    let _core_p = cortex_m::Peripherals::take().unwrap();
    let p = efm32_hal::init(Default::default());

    let mut gpio = Gpio::new(p.Gpio);

    gpio.port_f.set_drive_strength(DriveStrength::Strong);
    gpio.port_f.set_drive_strength_alt(DriveStrength::Strong);

    // Calling this is fine since the debug pins use the `Primary` not the `Alternate` port `F` ctrl configs
    gpio.port_f.set_din_dis_alt(DataInCtrl::Disabled);

    // LED 0, BTN 0
    let mut led0 = Output::new(p.PF4, Level::Low, Drive::Primary);
    let btn0 = Input::new(p.PF6, Pull::None);

    // LED 1, BTN 1 (LED 1 uses port F's alternate drive settings)
    let mut led1 = Output::new(p.PF5, Level::Low, Drive::Alternate);
    let btn1 = Input::new_with_filter(p.PF7, Pull::None);

    // button states
    let mut btn0_prev = true;
    let mut btn1_prev = true;

    loop {
        // Button 0 and LED 0
        let btn0_cur = btn0.is_high();
        if btn0_cur != btn0_prev {
            defmt::info!("btn0 {}: {}", &btn0, !btn0_cur);
            led0.toggle();
            defmt::info!("led0 {}: {}", &led0, led0.is_set_high());
            btn0_prev = btn0_cur;
        }

        // Button 1 and LED 1
        let btn1_cur = btn1.is_high();
        if btn1_cur != btn1_prev {
            defmt::info!("btn1 {}: {}", &btn1, !btn1_cur);
            led1.toggle();
            defmt::info!("led1 {}: {}", &led1, led1.is_set_high());
            btn1_prev = btn1_cur;
        }
    }
}
