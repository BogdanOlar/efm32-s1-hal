//! GPIO and external interrupt tests
//!
//! They need no buttons or jumpers: the tests drive the input pins through their own pull resistors (see
//! `pull_pin`), which creates real edges on the pins. `PD10` and `PD11` must be left unconnected.

#![no_std]
#![no_main]

#[cfg(test)]
use core::sync::atomic::{AtomicU32, Ordering};
#[cfg(test)]
use efm32_hal::{
    gpio::exti::{self, ExtiId},
    interrupt::typelevel::{Handler, GPIO_EVEN, GPIO_ODD},
};

/// Number of interrupts raised by each external interrupt
#[cfg(test)]
static COUNTS: [AtomicU32; 16] = [const { AtomicU32::new(0) }; 16];

/// Counts the raised external interrupts
///
/// It's listed before `exti::InterruptHandler`, which clears the external interrupt flags.
#[cfg(test)]
struct CountingHandler;

#[cfg(test)]
fn count(flags: impl Iterator<Item = ExtiId>) {
    for exti in flags {
        COUNTS[exti as usize].fetch_add(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
impl Handler<GPIO_EVEN> for CountingHandler {
    unsafe fn on_interrupt() {
        count(exti::mmio::exti_flags_even());
    }
}

#[cfg(test)]
impl Handler<GPIO_ODD> for CountingHandler {
    unsafe fn on_interrupt() {
        count(exti::mmio::exti_flags_odd());
    }
}

#[cfg(test)]
efm32_hal::bind_interrupts!(struct Irqs {
    GPIO_EVEN => CountingHandler, exti::InterruptHandler;
    GPIO_ODD => CountingHandler, exti::InterruptHandler;
});

#[embedded_test::tests]
mod tests {
    use crate::{Irqs, COUNTS};
    use core::sync::atomic::Ordering;
    use defmt::{assert, assert_eq};
    use defmt_rtt as _;
    use efm32_hal::{
        gpio::{
            exti::{ExtiEdge, ExtiId, ExtiInput},
            Drive, Flex, Input, Level, OutputOpenDrain, Pull,
        },
        pac, Peripherals,
    };

    /// Index of port D in the GPIO registers
    const PORT_D: usize = 3;

    /// Wait for the level of a pin to settle (~100 us), since the pull resistors are weak
    fn settle() {
        cortex_m::asm::delay(4_000);
    }

    /// Pull a port D pin to `level`: in the `INPUTPULL*` modes, `DOUT` selects the pull direction
    fn pull_pin(pin: u8, level: Level) {
        critical_section::with(|_| {
            pac::GPIO.port(PORT_D).dout().modify(|w| {
                let mask = 1 << pin;
                w.set_dout(match level {
                    Level::High => w.dout() | mask,
                    Level::Low => w.dout() & !mask,
                })
            });
        });
        settle();
    }

    /// `MODE` field of a port D pin (pins 8..=15)
    fn pin_mode(pin: u8) -> u32 {
        (pac::GPIO.port(PORT_D).modeh().read().0 >> ((pin - 8) * 4)) & 0xF
    }

    fn count(exti: ExtiId) -> u32 {
        COUNTS[exti as usize].load(Ordering::SeqCst)
    }

    #[init]
    fn init() -> Peripherals {
        efm32_hal::init(efm32_hal::Config {
            clocks: efm32_hal::cmu::ClockConfig::hfxo(40_000_000),
        })
    }

    #[test]
    fn input_pull(mut p: Peripherals) {
        for (pull, high) in [(Pull::Up, true), (Pull::Down, false), (Pull::Up, true)] {
            let pin = Input::new(p.PD10.reborrow(), pull);
            settle();
            assert_eq!(pin.is_high(), high);
            assert_eq!(pin.is_low(), !high);
            drop(pin);

            let pin = Input::new_with_filter(p.PD10.reborrow(), pull);
            settle();
            assert_eq!(pin.is_high(), high);
        }
    }

    /// The level of the line is read back from the pin
    #[test]
    fn output_push_pull(p: Peripherals) {
        let mut pin = Flex::new(p.PD10);
        for drive in [Drive::Primary, Drive::Alternate] {
            pin.set_low();
            pin.set_as_output(drive);
            settle();
            assert!(pin.is_low() && pin.is_set_low());
            pin.set_high();
            settle();
            assert!(pin.is_high() && pin.is_set_high());
            pin.toggle();
            settle();
            assert!(pin.is_low() && pin.is_set_low());
        }
    }

    #[test]
    fn output_open_drain(p: Peripherals) {
        let mut pin = OutputOpenDrain::new(p.PD10, Level::High, Drive::Primary, true);
        settle();
        assert!(pin.is_high());
        pin.set_low();
        settle();
        assert!(pin.is_low());
        pin.toggle();
        settle();
        assert!(pin.is_high());
    }

    #[test]
    fn drop_disconnects_pin(p: Peripherals) {
        let pin = Input::new(p.PD10, Pull::Up);
        assert!(pin_mode(10) != 0);
        drop(pin);
        assert_eq!(pin_mode(10), 0);
    }

    /// Each edge selection raises only its own edges, on an even and on an odd external interrupt
    #[test]
    fn exti_edges(p: Peripherals) {
        // The external interrupt number differs from the pin number, to check that the pin gets selected
        let mut even = ExtiInput::new(p.PD10, p.Exti8, Pull::Up, Irqs);
        let mut odd = ExtiInput::new_with_filter(p.PD11, p.Exti9, Pull::Up, Irqs);
        settle();

        for (exti, pin) in [(&mut even, 10), (&mut odd, 11)] {
            let id = exti.id();
            for (edge, on_fall, on_rise) in [
                (ExtiEdge::Falling, 1, 0),
                (ExtiEdge::Rising, 0, 1),
                (ExtiEdge::Both, 1, 1),
            ] {
                let start = count(id);
                // Selecting the edge must not raise the flag, whether the interrupt is enabled or not
                exti.set_edge(edge);
                settle();
                assert!(!exti.is_pending());
                exti.enable();
                exti.set_edge(edge);
                settle();
                assert_eq!(count(id), start);

                pull_pin(pin, Level::Low);
                assert!(exti.is_low());
                assert_eq!(count(id) - start, on_fall);

                pull_pin(pin, Level::High);
                assert!(exti.is_high());
                assert_eq!(count(id) - start, on_fall + on_rise);

                assert!(!exti.is_pending());
                exti.disable();
            }
        }

        // Each pin only triggered its own external interrupt
        assert_eq!(count(ExtiId::Exti8), 4);
        assert_eq!(count(ExtiId::Exti9), 4);
    }

    /// The flag of a disabled external interrupt can be polled, and doesn't reach the handler
    #[test]
    fn exti_poll_disabled(p: Peripherals) {
        let mut exti = ExtiInput::new(p.PD10, p.Exti10, Pull::Up, Irqs);
        settle();
        exti.set_edge(ExtiEdge::Falling);
        assert!(!exti.is_pending());

        pull_pin(10, Level::Low);
        assert!(exti.is_pending());
        assert_eq!(count(ExtiId::Exti10), 0);

        exti.clear();
        assert!(!exti.is_pending());
    }

    #[test]
    fn exti_drop_disables(p: Peripherals) {
        let mut exti = ExtiInput::new(p.PD10, p.Exti10, Pull::Up, Irqs);
        settle();
        exti.set_edge(ExtiEdge::Both);
        exti.enable();
        assert!(efm32_hal::gpio::exti::mmio::exti_is_enabled(ExtiId::Exti10));
        drop(exti);
        assert!(!efm32_hal::gpio::exti::mmio::exti_is_enabled(
            ExtiId::Exti10
        ));
        assert!(efm32_hal::gpio::exti::mmio::exti_edge_get(ExtiId::Exti10).is_none());
        assert_eq!(pin_mode(10), 0);
    }
}
