//! LED1 blinks every 1.4 s until the button BTN0 turns it on, and again after BTN0 turned it off. BTN1 turns the blinking of LED0
//! on and off, which is off at first. The chip sleeps in EM2 whenever there is nothing to do.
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
    emu::{Capacitor, Supply},
    gpio::{
        Drive, Level, Output, Pull,
        exti::{self, ExtiInput},
    },
    profile,
};
use embassy_executor::Spawner;
use embassy_futures::select::select;
use embassy_sync::{blocking_mutex::raw::ThreadModeRawMutex, signal::Signal};
use embassy_time::{Duration, Ticker, Timer};
use panic_probe as _;

bind_interrupts!(struct Irqs {
    GPIO_EVEN => exti::InterruptHandler;
    GPIO_ODD => exti::InterruptHandler;
});

/// Both kits have the circuit for the DC-DC converter, but not the same capacitor
#[cfg(feature = "slstk3401a")]
const CAPACITOR: Capacitor = Capacitor::Uf1;
#[cfg(feature = "slstk3701a")]
const CAPACITOR: Capacitor = Capacitor::Uf4_7;

/// The events for `tools/live/live.py`
static TRACE: profile::TraceBuffer<512> = profile::TraceBuffer::new();

/// Whether BTN0 turned LED1 on, or off
static IS_LED1_ON: Signal<ThreadModeRawMutex, bool> = Signal::new();

#[embassy_executor::main]
async fn main(spawner: Spawner) {
    let p = efm32_s1_hal::init(efm32_s1_hal::Config {
        deep_sleep: true,
        supply: Supply::DcDcLowNoise(CAPACITOR),
        ..Default::default()
    });
    profile::start_trace(&TRACE);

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
    spawner.spawn(unwrap!(heartbeat(led1, off)));
    spawner.spawn(unwrap!(switch(btn0)));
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

/// Blinks with the LED: off for 1.2 s, then on for 0.2 s, unless the button turned it on
#[embassy_executor::task]
async fn heartbeat(mut led: Output<'static>, off: Level) {
    loop {
        let blinking = async {
            loop {
                led.set_level(off);
                Timer::after(Duration::from_millis(1200)).await;
                led.toggle();
                Timer::after(Duration::from_millis(200)).await;
            }
        };
        select(blinking, wait_for_led1(true)).await;
        led.set_level(off);
        led.toggle();
        wait_for_led1(false).await;
    }
}

/// Turns the LED of `heartbeat` on and off with the button
#[embassy_executor::task]
async fn switch(mut button: ExtiInput<'static>) {
    let mut is_on = false;
    loop {
        wait_for_press(&mut button).await;
        is_on = !is_on;
        IS_LED1_ON.signal(is_on);
        info!("LED1 on: {}", is_on);
    }
}

async fn wait_for_led1(is_on: bool) {
    while IS_LED1_ON.wait().await != is_on {}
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
