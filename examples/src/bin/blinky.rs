//! The button BTN0 turns LED1 on and off, and BTN1 the blinking of LED0. Both are off at first. The chip sleeps in EM2 whenever
//! there is nothing to do.
//!
//! To see the current consumption, the tasks and the interrupts in the browser, build it for the connected kit, `slstk3401a` or
//! `slstk3701a`, then flash and start it with `tools/live/live.py`:
//!
//! ```sh
//! cargo build -p examples --features slstk3401a --bin blinky
//! tools/live/live.py --flash target/thumbv7em-none-eabihf/debug/blinky
//! ```

#![no_std]
#![no_main]

use defmt::{info, unwrap};
use defmt_rtt as _;
use efm32_s1_hal::{
    bind_interrupts,
    gpio::{
        Drive, Level, Output, Pull,
        exti::{self, ExtiInput},
    },
    profile,
};
use embassy_executor::Spawner;
use embassy_futures::select::select;
use embassy_time::{Duration, Ticker, Timer};
use panic_probe as _;

bind_interrupts!(struct Irqs {
    GPIO_EVEN => exti::InterruptHandler;
    GPIO_ODD => exti::InterruptHandler;
});

/// The events for `tools/live/live.py`
static TRACE: profile::TraceBuffer<512> = profile::TraceBuffer::new();

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = efm32_s1_hal::init(Default::default());
    profile::start_trace(&TRACE);

    // The executor sleeps in EM2 instead of EM1 from now on. The HAL has no setting for this yet
    unwrap!(cortex_m::Peripherals::take()).SCB.set_sleepdeep();

    #[cfg(feature = "slstk3401a")]
    let (led0, led1, off) = (p.PF4, p.PF5, Level::Low);
    #[cfg(feature = "slstk3401a")]
    let (btn0, exti0, btn1, exti1) = (p.PF6, p.Exti4, p.PF7, p.Exti5);
    // The green parts of the RGB LEDs, which are on while the pins are low
    #[cfg(feature = "slstk3701a")]
    let (led0, led1, off) = (p.PH11, p.PH14, Level::High);
    #[cfg(feature = "slstk3701a")]
    let (btn0, exti0, btn1, exti1) = (p.PC8, p.Exti8, p.PC9, p.Exti9);

    let led0 = Output::new(led0, off, Drive::Primary);
    let led1 = Output::new(led1, off, Drive::Primary);
    let btn0 = ExtiInput::new(btn0, exti0, Pull::Up, Irqs);
    let btn1 = ExtiInput::new(btn1, exti1, Pull::Up, Irqs);
    spawner.spawn(unwrap!(blink(led0, off, btn1)));
    spawner.spawn(unwrap!(switch(led1, btn0)));
}

/// Turns the blinking of the LED on and off with the button
#[embassy_executor::task]
async fn blink(mut led: Output<'static>, off: Level, mut button: ExtiInput<'static>) {
    loop {
        wait_for_press(&mut button).await;
        info!("blinking on");
        let blinking = async {
            let mut ticker = Ticker::every(Duration::from_millis(500));
            loop {
                led.toggle();
                ticker.next().await;
            }
        };
        // `blinking` never ends by itself
        select(blinking, wait_for_press(&mut button)).await;
        led.set_level(off);
        info!("blinking off");
    }
}

/// Turns the LED on and off with the button
#[embassy_executor::task]
async fn switch(mut led: Output<'static>, mut button: ExtiInput<'static>) {
    loop {
        wait_for_press(&mut button).await;
        led.toggle();
        info!("LED1 switched");
    }
}

/// Waits until the button is released, if it still is pressed, and then until it's pressed
async fn wait_for_press(button: &mut ExtiInput<'static>) {
    // Longer than the button bounces, after the last press and after its release
    let bounce = Duration::from_millis(20);
    Timer::after(bounce).await;
    button.wait_for_high().await;
    Timer::after(bounce).await;
    button.wait_for_low().await;
}
