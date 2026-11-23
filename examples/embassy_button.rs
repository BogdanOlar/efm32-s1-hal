#![no_std]
#![no_main]

use cortex_m::peripheral::NVIC;
use defmt_rtt as _;
use efm32_hal::{gpio::exti::ExtiInput, pac::Interrupt, prelude::*};
use embassy_executor::Spawner;
// required for defmt timestamps to work
use embassy_time as _;
use panic_halt as _;

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    // Also initializes the embassy time driver, which provides the logging timestamps
    let p = efm32_hal::init();

    // ---- NVIC ----
    unsafe {
        NVIC::unmask(Interrupt::GPIO_EVEN);
        NVIC::unmask(Interrupt::GPIO_ODD);
    }

    // ---- Button 0 ----
    let led0 = Output::new(p.PF4, Level::Low, Drive::Primary);
    let btn0 = ExtiInput::new(p.PF6, p.Exti4, Pull::None);
    // start BTN0 task
    spawner.spawn(button_task(btn0, led0).expect("Could not spawn Task"));

    // ---- Button 1 ----
    let led1 = Output::new(p.PF5, Level::Low, Drive::Alternate);
    let btn1 = ExtiInput::new_with_filter(p.PF7, p.Exti5, Pull::None);
    // start BTN1 task
    spawner.spawn(button_task(btn1, led1).expect("Could not spawn Task"));

    defmt::info!("press BTN0 (PF6) or BTN1 (PF7)");
}

#[embassy_executor::task(pool_size = 2)]
async fn button_task(mut btn: ExtiInput<'static>, mut led: Output<'static>) {
    loop {
        // Wait for button press (active low)
        btn.wait_for_low().await;
        led.set_high();
        defmt::info!("{} pressed", &btn);

        // Wait for button release
        btn.wait_for_high().await;
        led.set_low();
        defmt::info!("{} released", &btn);
    }
}
