//! Release the debug pins, then give them back to the debug function at runtime
//!
//! Build with `cargo build --example debug_reclaim --features="use_debug_pins_as_gpio,qfn48"`
//!
//! The progress is stored in the `STAGE` and `COUNTER` statics, to be read by the debugger once the debug pins are
//! reclaimed (e.g. with `probe-rs read`). LED 0 (`PF4`) blinks fast while the debug pins are released.
//!
//! **WARNING**: if the reclaim doesn't work, the debugger can only connect again with the Debug Recovery procedure
//! (RM §5.3.7). The 5 s delay at start gives the debugger time to halt the core after a reset.

#![no_main]
#![no_std]

use core::sync::atomic::{AtomicU32, Ordering};
use cortex_m::asm::delay;
use cortex_m_rt::entry;
// Needed if the HAL logs with `defmt` (the logs are lost while the debug pins are released)
#[cfg(feature = "defmt")]
use defmt_rtt as _;
use efm32_hal::{gpio::debug, prelude::*};
use panic_halt as _;

/// Approximate core cycles per second (HFRCO default)
const CYCLES_PER_S: u32 = 19_000_000;

/// Starting
const STAGE_START: u32 = 0xA0;
/// Debug pins released
const STAGE_RELEASED: u32 = 0xA1;
/// Debug pins reclaimed
const STAGE_RECLAIMED: u32 = 0xA2;

#[unsafe(no_mangle)]
static STAGE: AtomicU32 = AtomicU32::new(0);
/// Number of release attempts (the release fails while a debugger is connected)
#[unsafe(no_mangle)]
static ATTEMPTS: AtomicU32 = AtomicU32::new(0);
/// Incremented forever once the debug pins are reclaimed
#[unsafe(no_mangle)]
static COUNTER: AtomicU32 = AtomicU32::new(0);

#[entry]
fn main() -> ! {
    let p = efm32_hal::init(Default::default());
    STAGE.store(STAGE_START, Ordering::SeqCst);

    let mut led0 = Output::new(p.PF4, Level::Low, Drive::Primary);

    // Time for the debugger to halt the core after a reset
    delay(5 * CYCLES_PER_S);

    // Retry until the debugger has disconnected
    let mut debug_pins = p.DebugPins;
    let pins = loop {
        ATTEMPTS.fetch_add(1, Ordering::SeqCst);
        match debug::release(debug_pins) {
            Ok(pins) => break pins,
            Err(dp) => {
                debug_pins = dp;
                delay(CYCLES_PER_S);
            }
        }
    };
    STAGE.store(STAGE_RELEASED, Ordering::SeqCst);

    // Keep the debug pins released for ~10 s
    for _ in 0..100 {
        led0.toggle();
        delay(CYCLES_PER_S / 10);
    }

    let _debug_pins = debug::reclaim(pins);
    STAGE.store(STAGE_RECLAIMED, Ordering::SeqCst);
    led0.set_high();

    loop {
        COUNTER.fetch_add(1, Ordering::SeqCst);
        delay(CYCLES_PER_S / 100);
    }
}
