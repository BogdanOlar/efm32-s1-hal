#![no_main]
#![no_std]

use core::cell::RefCell;
use cortex_m::{asm::nop, peripheral::NVIC};
use cortex_m_rt::entry;
use critical_section::Mutex;
use defmt::info;
use defmt_rtt as _;
use efm32_hal::{
    gpio::exti::{self, ExtiEdge, ExtiId, ExtiInput},
    pac::Interrupt,
    prelude::*,
};
// required for defmt timestamps to work
use embassy_time as _;
use panic_probe as _;

static LED0: Mutex<RefCell<Option<Output<'static>>>> = Mutex::new(RefCell::new(None));
static LED1: Mutex<RefCell<Option<Output<'static>>>> = Mutex::new(RefCell::new(None));

#[entry]
fn main() -> ! {
    let _core_p = cortex_m::Peripherals::take().unwrap();
    // Also starts the embassy time driver (for defmt timestamps)
    let p = efm32_hal::init();

    // ---- NVIC ----
    unsafe {
        NVIC::unmask(Interrupt::GPIO_EVEN);
        NVIC::unmask(Interrupt::GPIO_ODD);
    }

    let mut gpio = Gpio::new(p.Gpio);

    gpio.port_f.set_drive_strength(DriveStrength::Strong);
    gpio.port_f.set_drive_strength_alt(DriveStrength::Strong);
    gpio.port_f.set_din_dis_alt(DataInCtrl::Disabled);

    // ---- Led 0 ----
    critical_section::with(|cs| {
        LED0.borrow(cs)
            .borrow_mut()
            .replace(Output::new(p.PF4, Level::Low, Drive::Primary));
    });

    // ---- Btn 0 ----
    // PF6 and Exti4 are both in group 1 (pins and external interrupts 4..7)
    let mut btn0 = ExtiInput::new(p.PF6, p.Exti4, Pull::None);
    btn0.set_handler(|exti| {
        critical_section::with(|cs| {
            let mut led = LED0.borrow(cs).borrow_mut();
            if let Some(led) = led.as_mut() {
                exti_toggle(exti, led);
            }
        });
    });
    btn0.set_edge(ExtiEdge::Falling);
    btn0.enable();

    // ---- Led 1 ----
    critical_section::with(|cs| {
        LED1.borrow(cs)
            .borrow_mut()
            .replace(Output::new(p.PF5, Level::Low, Drive::Alternate));
    });

    // ---- Btn 1 ----
    let mut btn1 = ExtiInput::new_with_filter(p.PF7, p.Exti5, Pull::None);
    btn1.set_handler(|exti| {
        critical_section::with(|cs| {
            let mut led = LED1.borrow(cs).borrow_mut();
            if let Some(led) = led.as_mut() {
                exti_toggle(exti, led);
            }
        });
    });
    btn1.set_edge(ExtiEdge::Falling);
    btn1.enable();

    // ---- Print EXTI ----
    info!("External interrupts:");
    for exti in ExtiId::Exti0 as u8..=ExtiId::Exti15 as u8 {
        let exti = exti.try_into().unwrap();
        let en = exti::mmio::exti_is_enabled(exti);
        info!(
            "\t {} {} bound to {}",
            if en { "enabled" } else { "-------" },
            exti,
            exti::mmio::exti_bind_get(exti)
        );
    }

    loop {
        nop();
    }
}

fn exti_toggle(exti: ExtiId, led: &mut Output<'static>) {
    if let Some(edge) = exti::mmio::exti_edge_get(exti) {
        let new_edge = match edge {
            ExtiEdge::Rising => {
                info!("{} Released", exti);
                led.set_low();
                ExtiEdge::Falling
            }
            ExtiEdge::Falling => {
                info!("{} Pressed", exti);
                led.set_high();
                ExtiEdge::Rising
            }
            ExtiEdge::Both => {
                info!("{} Both", exti);
                edge
            }
        };

        exti::mmio::exti_edge_select(exti, new_edge);
    }
}
