//! GPIO and external interrupt tests, blocking and async
//!
//! They need no buttons or jumpers: the tests drive two unconnected input pins through their own pull resistors (see
//! `PinId::pull`), which creates real edges on the pins.

#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, Ordering};
use efm32_s1_hal::{
    gpio::exti,
    interrupt::typelevel::{Handler, GPIO_EVEN, GPIO_ODD},
};

/// Number of interrupts raised by each external interrupt
static COUNTS: [AtomicU32; 16] = [const { AtomicU32::new(0) }; 16];

/// Counts the raised external interrupts
///
/// It's listed before `exti::InterruptHandler`, which clears the external interrupt flags.
struct CountingHandler;

fn count(flags: impl Iterator<Item = exti::Id>) {
    for exti in flags {
        COUNTS[exti as usize].fetch_add(1, Ordering::SeqCst);
    }
}

impl Handler<GPIO_EVEN> for CountingHandler {
    unsafe fn on_interrupt() {
        count(exti::raised_even());
    }
}

impl Handler<GPIO_ODD> for CountingHandler {
    unsafe fn on_interrupt() {
        count(exti::raised_odd());
    }
}

efm32_s1_hal::bind_interrupts!(struct Irqs {
    GPIO_EVEN => CountingHandler, exti::InterruptHandler;
    GPIO_ODD => CountingHandler, exti::InterruptHandler;
});

#[embedded_test::tests]
mod tests {
    use crate::{Irqs, COUNTS};
    use core::sync::atomic::Ordering;
    use defmt::{assert, assert_eq};
    use efm32_s1_hal::{
        gpio::{
            exti::{self, ExtiInput},
            Drive, Flex, Input, Level, OutputOpenDrain, Pull,
        },
        pac::GPIO,
        Peripherals,
    };
    use testsuite::{
        peri,
        pin::{settle, PinId},
        race::check_no_lost_change,
    };
    #[cfg(feature = "efemb")]
    use {
        defmt::unwrap,
        embassy_futures::join::join,
        embassy_time::{with_timeout, Duration, Instant, Timer},
    };

    /// Number of interrupts raised by an external interrupt
    fn count(exti: exti::Id) -> u32 {
        COUNTS[exti as usize].load(Ordering::SeqCst)
    }

    #[init]
    fn init() -> Peripherals {
        testsuite::init()
    }

    #[test]
    fn input_pull(mut p: Peripherals) {
        for (pull, high) in [(Pull::Up, true), (Pull::Down, false), (Pull::Up, true)] {
            let pin = Input::new(peri!(p, PIN_EVEN).reborrow(), pull);
            settle();
            assert_eq!(pin.is_high(), high);
            assert_eq!(pin.is_low(), !high);
            drop(pin);

            let pin = Input::new_with_filter(peri!(p, PIN_EVEN).reborrow(), pull);
            settle();
            assert_eq!(pin.is_high(), high);
        }
    }

    /// The level of the line is read back from the pin
    #[test]
    fn output_push_pull(p: Peripherals) {
        let mut pin = Flex::new(peri!(p, PIN_EVEN));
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
        let mut pin = OutputOpenDrain::new(peri!(p, PIN_EVEN), Level::High, Drive::Primary, true);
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
        let id = PinId::of(&peri!(p, PIN_EVEN));
        let pin = Input::new(peri!(p, PIN_EVEN), Pull::Up);
        assert!(id.mode() != 0);
        drop(pin);
        assert_eq!(id.mode(), 0);
    }

    /// Each edge selection raises only its own edges, on an even and on an odd external interrupt
    #[test]
    fn exti_edges(p: Peripherals) {
        let even_pin = PinId::of(&peri!(p, PIN_EVEN));
        let odd_pin = PinId::of(&peri!(p, PIN_ODD));
        let mut even = ExtiInput::new(peri!(p, PIN_EVEN), peri!(p, EXTI_EVEN), Pull::Up, Irqs);
        let mut odd =
            ExtiInput::new_with_filter(peri!(p, PIN_ODD), peri!(p, EXTI_ODD), Pull::Up, Irqs);
        settle();

        for (exti, pin) in [(&mut even, even_pin), (&mut odd, odd_pin)] {
            let id = exti.id();
            for (edge, on_fall, on_rise) in [
                (exti::Edge::Falling, 1, 0),
                (exti::Edge::Rising, 0, 1),
                (exti::Edge::Both, 1, 1),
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

                pin.pull(Level::Low);
                settle();
                assert!(exti.is_low());
                assert_eq!(count(id) - start, on_fall);

                pin.pull(Level::High);
                settle();
                assert!(exti.is_high());
                assert_eq!(count(id) - start, on_fall + on_rise);

                assert!(!exti.is_pending());
                exti.disable();
            }
        }

        // Each pin only triggered its own external interrupt
        assert_eq!(count(even.id()), 4);
        assert_eq!(count(odd.id()), 4);
    }

    /// The flag of a disabled external interrupt can be polled, and doesn't reach the handler
    #[test]
    fn exti_poll_disabled(p: Peripherals) {
        let pin = PinId::of(&peri!(p, PIN_EVEN));
        let mut exti = ExtiInput::new(peri!(p, PIN_EVEN), peri!(p, EXTI_EVEN), Pull::Up, Irqs);
        settle();
        exti.set_edge(exti::Edge::Falling);
        assert!(!exti.is_pending());

        pin.pull(Level::Low);
        settle();
        assert!(exti.is_pending());
        assert_eq!(count(exti.id()), 0);

        exti.clear();
        assert!(!exti.is_pending());
    }

    #[test]
    fn exti_drop_disables(p: Peripherals) {
        let pin = PinId::of(&peri!(p, PIN_EVEN));
        let mut exti = ExtiInput::new(peri!(p, PIN_EVEN), peri!(p, EXTI_EVEN), Pull::Up, Irqs);
        settle();
        exti.set_edge(exti::Edge::Both);
        exti.enable();
        let id = exti.id();
        assert!(exti.is_enabled());
        drop(exti);
        let mask = 1 << id as u8;
        assert!(GPIO.ien().read().ext() & mask == 0);
        assert!(GPIO.extirise().read().extirise() & mask == 0);
        assert!(GPIO.extifall().read().extifall() & mask == 0);
        assert_eq!(pin.mode(), 0);
    }

    /// Enabling and disabling an external interrupt doesn't affect the others, even if an interrupt handler changes them at
    /// the same time
    #[test]
    #[timeout(5)]
    fn exti_enable_is_atomic(p: Peripherals) {
        let mut exti = ExtiInput::new(peri!(p, PIN_EVEN), peri!(p, EXTI_EVEN), Pull::Up, Irqs);
        let mut switched = ExtiInput::new(peri!(p, PIN_ODD), peri!(p, EXTI_ODD), Pull::Up, Irqs);
        let mask = 1 << switched.id() as u8;
        check_no_lost_change(
            |on| match on {
                true => switched.enable(),
                false => switched.disable(),
            },
            || GPIO.ien().read().ext() & mask != 0,
            || {
                exti.enable();
                exti.disable();
            },
        );
    }

    /// Delay before an edge, during which the executor sleeps
    #[cfg(feature = "efemb")]
    const EDGE_DELAY: Duration = Duration::from_millis(5);
    /// Longest time to wait for an edge
    #[cfg(feature = "efemb")]
    const TIMEOUT: Duration = Duration::from_millis(100);

    /// Await `wait` while the pin is pulled to `level` after [`EDGE_DELAY`], and check that `wait` doesn't return
    /// before that
    #[cfg(feature = "efemb")]
    async fn expect_edge(pin: PinId, level: Level, wait: impl core::future::Future<Output = ()>) {
        let start = Instant::now();
        let edge = async {
            Timer::after(EDGE_DELAY).await;
            pin.pull(level);
        };
        let wait = async {
            unwrap!(with_timeout(TIMEOUT, wait).await.ok(), "no edge detected");
            assert!(start.elapsed() >= EDGE_DELAY, "returned before the edge");
        };
        join(wait, edge).await;
    }

    /// Press and release sequence, as with an active low button
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn wait_for_levels(p: Peripherals) {
        let id = PinId::of(&peri!(p, PIN_EVEN));
        let mut pin = ExtiInput::new(peri!(p, PIN_EVEN), peri!(p, EXTI_EVEN), Pull::Up, Irqs);
        Timer::after_millis(1).await;

        for _ in 0..3 {
            // Returns immediately if the pin is already at that level
            unwrap!(with_timeout(TIMEOUT, pin.wait_for_high()).await.ok());
            expect_edge(id, Level::Low, pin.wait_for_low()).await;
            assert!(pin.is_low());

            unwrap!(with_timeout(TIMEOUT, pin.wait_for_low()).await.ok());
            expect_edge(id, Level::High, pin.wait_for_high()).await;
            assert!(pin.is_high());
        }
    }

    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn wait_for_edges(p: Peripherals) {
        let id = PinId::of(&peri!(p, PIN_ODD));
        let mut pin =
            ExtiInput::new_with_filter(peri!(p, PIN_ODD), peri!(p, EXTI_ODD), Pull::Up, Irqs);
        Timer::after_millis(1).await;

        expect_edge(id, Level::Low, pin.wait_for_falling_edge()).await;
        expect_edge(id, Level::High, pin.wait_for_rising_edge()).await;
        expect_edge(id, Level::Low, pin.wait_for_any_edge()).await;
        expect_edge(id, Level::High, pin.wait_for_any_edge()).await;

        // The opposite edge doesn't wake the task
        let rising = with_timeout(EDGE_DELAY * 4, pin.wait_for_rising_edge());
        let (result, ()) = join(rising, async {
            Timer::after(EDGE_DELAY).await;
            id.pull(Level::Low);
        })
        .await;
        assert!(result.is_err());
    }

    /// Two pins awaited at the same time, on an even and on an odd external interrupt
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn wait_concurrently(p: Peripherals) {
        let even_pin = PinId::of(&peri!(p, PIN_EVEN));
        let odd_pin = PinId::of(&peri!(p, PIN_ODD));
        let mut even = ExtiInput::new(peri!(p, PIN_EVEN), peri!(p, EXTI_EVEN), Pull::Up, Irqs);
        let mut odd = ExtiInput::new(peri!(p, PIN_ODD), peri!(p, EXTI_ODD), Pull::Up, Irqs);
        Timer::after_millis(1).await;

        for level in [Level::Low, Level::High, Level::Low] {
            join(
                expect_edge(even_pin, level, even.wait_for_any_edge()),
                expect_edge(odd_pin, level, odd.wait_for_any_edge()),
            )
            .await;
        }
    }

    /// Starting to wait for an edge isn't detected as an edge, whatever the level of the pin and the edge selected
    /// before
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn no_edge_when_idle(mut p: Peripherals) {
        const IDLE: Duration = Duration::from_millis(2);

        for pull in [Pull::Up, Pull::Down] {
            let mut pin = ExtiInput::new(
                peri!(p, PIN_EVEN).reborrow(),
                peri!(p, EXTI_EVEN).reborrow(),
                pull,
                Irqs,
            );
            Timer::after_millis(1).await;

            for _ in 0..3 {
                assert!(with_timeout(IDLE, pin.wait_for_rising_edge())
                    .await
                    .is_err());
                assert!(with_timeout(IDLE, pin.wait_for_falling_edge())
                    .await
                    .is_err());
                assert!(with_timeout(IDLE, pin.wait_for_any_edge()).await.is_err());
            }
        }
    }

    /// The settings of a port can be read back, and the ones of its alternate modes are separate
    #[test]
    #[timeout(5)]
    fn port_settings(p: Peripherals) {
        use efm32_s1_hal::gpio::port::{DataInCtrl, DriveSlewRate, DriveStrength, Gpio};

        let mut ports = Gpio::new(p.Gpio);
        let port = &mut ports.port_a;
        // The reset values
        assert!(matches!(port.drive_strength(), DriveStrength::Strong));
        assert!(matches!(port.drive_strength_alt(), DriveStrength::Strong));
        assert_eq!(port.slew_rate(), DriveSlewRate::SlewRate5);
        assert_eq!(port.slew_rate_alt(), DriveSlewRate::SlewRate5);
        assert!(!port.din_dis() && !port.din_dis_alt());

        port.set_drive_strength(DriveStrength::Weak);
        assert!(matches!(port.drive_strength(), DriveStrength::Weak));
        assert!(matches!(port.drive_strength_alt(), DriveStrength::Strong));
        port.set_drive_strength_alt(DriveStrength::Weak);
        port.set_drive_strength(DriveStrength::Strong);
        assert!(matches!(port.drive_strength(), DriveStrength::Strong));
        assert!(matches!(port.drive_strength_alt(), DriveStrength::Weak));

        for (slew_rate, alt) in [
            (DriveSlewRate::SlewRate0, DriveSlewRate::SlewRate7),
            (DriveSlewRate::SlewRate7, DriveSlewRate::SlewRate2),
        ] {
            port.set_slew_rate(slew_rate);
            port.set_slew_rate_alt(alt);
            assert_eq!(port.slew_rate(), slew_rate);
            assert_eq!(port.slew_rate_alt(), alt);
        }

        port.set_din_dis_alt(DataInCtrl::Disabled);
        assert!(!port.din_dis() && port.din_dis_alt());
        port.set_din_dis(DataInCtrl::Disabled);
        port.set_din_dis_alt(DataInCtrl::Enabled);
        assert!(port.din_dis() && !port.din_dis_alt());
        port.set_din_dis(DataInCtrl::Enabled);
        assert!(!port.din_dis());

        // The inputs of the debug pins stay on while the debugger which runs the tests uses them
        #[cfg(feature = "use_debug_pins_as_gpio")]
        {
            assert!(ports.port_f.set_din_dis(DataInCtrl::Disabled).is_err());
            assert!(!ports.port_f.din_dis());
        }
    }

    /// `reclaim` turns the inputs of port F on again, which the debugger needs. Without that, this test locks the debugger out
    /// until the next reset by the pin
    #[cfg(feature = "use_debug_pins_as_gpio")]
    #[test]
    fn reclaim_debug_pins(p: Peripherals) {
        use efm32_s1_hal::{gpio::debug, peripherals};

        // The debugger which runs the tests keeps its pins
        let Err(debug_pins) = debug::release(p.DebugPins) else {
            defmt::panic!("released with a debugger attached");
        };
        assert!(debug::debug_pins_enabled());

        let port = GPIO.port(5);
        // SAFETY: `debug_pins` stands for these pins, and isn't used again
        let pins = unsafe {
            debug::Pins {
                PF0: peripherals::PF0::steal(),
                PF1: peripherals::PF1::steal(),
                PF2: peripherals::PF2::steal(),
                #[cfg(feature = "efm32pg1b")]
                PF3: peripherals::PF3::steal(),
                #[cfg(feature = "efm32gg11b")]
                PF5: peripherals::PF5::steal(),
            }
        };
        let _ = debug_pins;
        // As short as possible: the debugger gets no answer meanwhile
        let din_dis = critical_section::with(|_| {
            port.ctrl().modify(|w| w.set_din_dis(true));
            let _ = debug::reclaim(pins);
            port.ctrl().read().din_dis()
        });
        assert!(!din_dis);
        assert!(debug::debug_pins_enabled());
    }
}
