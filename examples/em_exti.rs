#![no_main]
#![no_std]

use core::cell::RefCell;
use cortex_m::asm;
use cortex_m_rt::entry;
use critical_section::Mutex;
use defmt::info;
use defmt_rtt as _;
use efm32_hal::{
    bind_interrupts,
    gpio::exti::{self, ExtiEdge, ExtiId, ExtiInput},
    interrupt::typelevel::{GPIO_EVEN, Handler},
    prelude::*,
};
use panic_probe as _;
// required for defmt timestamps to work
use embassy_time as _;

static BTN0_CHANNEL: Mutex<RefCell<Option<bool>>> = Mutex::new(RefCell::new(None));

/// Handles button 0 (`Exti4`, an even external interrupt)
///
/// It's listed before `exti::InterruptHandler`, which clears the external interrupt flags.
struct Btn0Handler;

impl Handler<GPIO_EVEN> for Btn0Handler {
    unsafe fn on_interrupt() {
        for exti in exti::mmio::exti_flags_even() {
            btn0_exti_handler(exti);
        }
    }
}

bind_interrupts!(struct Irqs {
    GPIO_EVEN => Btn0Handler, exti::InterruptHandler;
});

#[entry]
fn main() -> ! {
    let mut core_p = cortex_m::Peripherals::take().unwrap();
    let p = efm32_hal::init(Default::default());

    let mut gpio = Gpio::new(p.Gpio);

    gpio.port_f.set_drive_strength(DriveStrength::Strong);
    gpio.port_f.set_drive_strength_alt(DriveStrength::Strong);
    gpio.port_f.set_din_dis_alt(DataInCtrl::Disabled);

    // ---- Btn 0 ----
    let mut btn0 = ExtiInput::new(p.PF6, p.Exti4, Pull::None, Irqs);
    btn0.set_edge(ExtiEdge::Falling);
    btn0.enable();

    loop {
        info!("Thread WAKE");

        // ---- Btn 0 ----
        if let Some(btn_transitioned_pressed) =
            critical_section::with(|cs| BTN0_CHANNEL.borrow(cs).borrow_mut().take())
        {
            match btn_transitioned_pressed {
                true => {
                    // Button was pressed
                    core_p.SCB.set_sleepdeep();
                    core_p.SCB.set_sleeponexit();

                    info!("deepsleep ON, sleeponexit ON");
                }
                false => {
                    // Button was released
                    core_p.SCB.clear_sleepdeep();
                    core_p.SCB.clear_sleeponexit();

                    info!("deepsleep OFF, sleeponexit OFF");
                }
            }
        } else {
            info!("Thread no event");
        }

        info!("Thread SLEEP");
        asm::dsb();
        asm::wfe();
    }
}

fn btn0_exti_handler(exti: ExtiId) {
    if let Some(cur_edge) = exti::mmio::exti_edge_get(exti) {
        let mut event = None;

        let new_edge = match cur_edge {
            ExtiEdge::Falling => {
                info!("{} Pressed", exti);
                event = Some(true);
                ExtiEdge::Rising
            }
            ExtiEdge::Rising => {
                info!("{} Released", exti);
                event = Some(false);
                ExtiEdge::Falling
            }
            ExtiEdge::Both => {
                info!("{} Both", exti);
                cur_edge
            }
        };

        critical_section::with(|cs| {
            // create an event for the button channel
            BTN0_CHANNEL.borrow(cs).replace(event);

            // make sure the main thread will run
            //
            // If the SLEEPONEXIT bit of the SCR is set to 1, when the processor completes the execution of all exception
            // handlers it returns to Thread mode and immediately enters sleep mode. Use this mechanism in applications that
            // only require the processor to run when an exception occurs.
            unsafe { cortex_m::Peripherals::steal().SCB.clear_sleeponexit() };
            info!("sleeponexit OFF");

            // set next edge
            exti::mmio::exti_edge_select(exti, new_edge);
        })
    }
}
