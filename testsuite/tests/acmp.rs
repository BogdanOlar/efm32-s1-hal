//! Analog comparator tests
//!
//! The comparators compare two internal voltages, so no pin is used: the divided supply voltage, and the divided 1.25 V
//! reference.

#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU32, Ordering};
use efm32_s1_hal::{acmp, interrupt, pac, peripherals};

/// Edges seen by [`CountEdges`], for each of the two comparators
static EDGES: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];

/// Counts the edges of both comparators. It has to come before the handlers of the HAL, which clear the flags.
struct CountEdges;

impl interrupt::typelevel::Handler<interrupt::typelevel::ACMP0> for CountEdges {
    unsafe fn on_interrupt() {
        for (n, acmp) in [pac::ACMP0, pac::ACMP1].iter().enumerate() {
            // Without a clock, the registers can't be read
            if pac::CMU.hfperclken0().read().acmp(n) && acmp.if_().read().edge() {
                EDGES[n].fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

efm32_s1_hal::bind_interrupts!(struct Irqs {
    ACMP0 => CountEdges,
        acmp::InterruptHandler<peripherals::Acmp0>,
        acmp::InterruptHandler<peripherals::Acmp1>;
});

#[embedded_test::tests]
mod tests {
    use crate::{Irqs, EDGES};
    use core::sync::atomic::Ordering;
    use defmt::{assert, assert_eq, unwrap};
    use efm32_s1_hal::{
        acmp::{
            self, Acmp, BiasProg, DivV, EdgeSelect, Hysteresis, InputSelect, InputSelection,
            Instance, InterruptsConfig,
        },
        Peripherals,
    };
    use testsuite::pin::settle;

    #[init]
    fn init() -> Peripherals {
        testsuite::init()
    }

    /// About half of the 1.25 V reference on the negative input, and the supply voltage on the positive one, divided so
    /// that the output is high or low
    fn inputs(high: bool) -> Hysteresis {
        Hysteresis {
            div_va: match high {
                true => DivV::MAX,
                false => unwrap!(DivV::try_from_u8(0)),
            },
            div_vb: unwrap!(DivV::try_from_u8(31)),
            ..Default::default()
        }
    }

    /// Change the output of the comparator
    fn set_output<T: Instance>(acmp: &mut Acmp<'_, T>, high: bool) {
        // Each of them is used for one of the levels of the output
        acmp.set_hysteresis_0(inputs(high));
        acmp.set_hysteresis_1(inputs(high));
        settle();
    }

    fn config() -> acmp::Config {
        acmp::Config {
            bias_prog: unwrap!(BiasProg::try_from_u8(7)),
            hist_0: inputs(false),
            hist_1: inputs(false),
            input_sel: InputSelection {
                pos_sel: InputSelect::VaDiv,
                neg_sel: InputSelect::VbDiv,
                ..Default::default()
            },
            interrupts: InterruptsConfig {
                edge: Some(EdgeSelect::Rising),
                ..Default::default()
            },
            enabled: true,
            ..Default::default()
        }
    }

    /// Two comparators share an interrupt, and each of them only sees its own edges
    #[test]
    #[timeout(5)]
    fn shared_interrupt(p: Peripherals) {
        let mut first = Acmp::new(p.Acmp0, Irqs, &config());
        // It wouldn't work in EM2 if the chip entered it during the warm-up
        assert!(efm32_s1_hal::pac::ACMP0.status().read().acmpact());
        settle();
        set_output(&mut first, true);
        assert_eq!(EDGES.each_ref().map(|e| e.load(Ordering::Relaxed)), [1, 0]);

        // The first one still works after the second one is created
        let mut second = Acmp::new(p.Acmp1, Irqs, &config());
        settle();
        for (first_high, second_high, expected) in [
            (true, true, [1, 1]),
            (false, false, [1, 1]),
            (true, false, [2, 1]),
            (true, true, [2, 2]),
            (false, true, [2, 2]),
            (true, true, [3, 2]),
        ] {
            set_output(&mut first, first_high);
            set_output(&mut second, second_high);
            assert_eq!(
                EDGES.each_ref().map(|e| e.load(Ordering::Relaxed)),
                expected
            );
        }
    }

    /// Turning the comparator on and off isn't an edge, and a dropped one is off
    #[test]
    #[timeout(5)]
    fn enable_and_drop(mut p: Peripherals) {
        let cmu = efm32_s1_hal::pac::CMU;
        let edges = || EDGES[0].load(Ordering::Relaxed);
        for high in [false, true] {
            let config = acmp::Config {
                hist_0: inputs(high),
                hist_1: inputs(high),
                interrupts: InterruptsConfig {
                    edge: Some(EdgeSelect::Both),
                    ..Default::default()
                },
                ..config()
            };
            let before = edges();
            let mut acmp = Acmp::new(p.Acmp0.reborrow(), Irqs, &config);
            settle();
            assert_eq!(acmp.output(), high);
            for enabled in [false, true, true, false, true] {
                acmp.set_enabled(enabled);
                settle();
                assert_eq!(acmp.output(), high && enabled);
            }
            assert_eq!(edges(), before);

            // The edges still arrive
            set_output(&mut acmp, !high);
            assert_eq!(acmp.output(), !high);
            assert_eq!(edges(), before + 1);

            drop(acmp);
            assert!(!cmu.hfperclken0().read().acmp(0));
            cmu.hfperclken0().modify(|w| w.set_acmp(0, true));
            assert!(!efm32_s1_hal::pac::ACMP0.ctrl().read().en());
            assert_eq!(efm32_s1_hal::pac::ACMP0.ien().read().0, 0);
            cmu.hfperclken0().modify(|w| w.set_acmp(0, false));
        }
    }

    /// A comparator whose inputs are in conflict isn't active, and the driver doesn't wait for it forever
    #[test]
    #[timeout(5)]
    fn conflicts(mut p: Peripherals) {
        use efm32_s1_hal::acmp::Interrupt;

        // The default has both inputs on the same channel
        let default = acmp::Config {
            enabled: true,
            ..Default::default()
        };
        let mut acmp = Acmp::new(p.Acmp0.reborrow(), Irqs, &default);
        assert!(!acmp.is_active());
        assert!(!acmp.output());
        assert!(acmp.get_interrupt(Interrupt::Conflict));
        for enabled in [false, true] {
            acmp.set_enabled(enabled);
            assert!(!acmp.is_active());
        }

        // It works as soon as the conflict is gone
        acmp.set_input_neg(InputSelect::VbDiv);
        settle();
        assert!(acmp.is_active());
        acmp.set_input_neg(InputSelect::Aport0XCh0);
        settle();
        assert!(!acmp.is_active());
        drop(acmp);

        // Two X buses are a conflict, an X and a Y bus aren't. Nothing drives the pins, so the output can be anything
        for (negative, active) in [
            (InputSelect::Aport3XCh2, false),
            (InputSelect::Aport1YCh1, true),
        ] {
            let config = acmp::Config {
                input_sel: InputSelection {
                    pos_sel: InputSelect::Aport1XCh0,
                    neg_sel: negative,
                    ..Default::default()
                },
                enabled: true,
                ..Default::default()
            };
            let acmp = Acmp::new(p.Acmp0.reborrow(), Irqs, &config);
            assert_eq!(acmp.is_active(), active);
        }

        // Two comparators on the same bus take it away from each other
        let on_bus = acmp::Config {
            input_sel: InputSelection {
                pos_sel: InputSelect::Aport1XCh0,
                neg_sel: InputSelect::VbDiv,
                ..Default::default()
            },
            enabled: true,
            ..Default::default()
        };
        let first = Acmp::new(p.Acmp0.reborrow(), Irqs, &on_bus);
        assert!(first.is_active());
        let second = Acmp::new(p.Acmp1.reborrow(), Irqs, &on_bus);
        assert!(!first.is_active() && !second.is_active());
        drop(second);
        settle();
        assert!(first.is_active());
    }

    /// An edge which nobody has waited for is forgotten when the flags are cleared, and by the next driver
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn no_old_interrupts(mut p: Peripherals) {
        use efm32_s1_hal::acmp::{Interrupt, Interrupts};
        use embassy_futures::poll_once;

        let mut acmp = Acmp::new(p.Acmp0.reborrow(), Irqs, &config());
        settle();
        set_output(&mut acmp, true);
        assert_eq!(EDGES[0].load(Ordering::Relaxed), 1);
        acmp.clear_interrupts(Interrupts::ALL);
        assert!(poll_once(acmp.interrupt()).is_pending());

        set_output(&mut acmp, false);
        set_output(&mut acmp, true);
        assert_eq!(EDGES[0].load(Ordering::Relaxed), 2);
        drop(acmp);
        let mut acmp = Acmp::new(p.Acmp0.reborrow(), Irqs, &config());
        settle();
        assert!(poll_once(acmp.interrupt()).is_pending());

        set_output(&mut acmp, true);
        assert!(acmp.interrupt().await.is_set(Interrupt::Edge));
    }

    /// Each of the two tasks gets the interrupt of its own comparator
    #[cfg(feature = "efemb")]
    #[test]
    #[timeout(5)]
    async fn await_edges(p: Peripherals) {
        use efm32_s1_hal::acmp::Interrupt;
        use embassy_futures::{
            poll_once,
            select::{select, Either},
        };

        // The interrupt also runs the handler of the second comparator, whose clock is still off
        let mut first = Acmp::new(p.Acmp0, Irqs, &config());
        settle();
        set_output(&mut first, true);
        assert!(first.interrupt().await.is_set(Interrupt::Edge));
        set_output(&mut first, false);

        let mut second = Acmp::new(p.Acmp1, Irqs, &config());
        settle();
        assert!(poll_once(second.interrupt()).is_pending());

        for _ in 0..3 {
            set_output(&mut first, true);
            let edge = select(first.interrupt(), second.interrupt()).await;
            assert!(matches!(edge, Either::First(i) if i.is_set(Interrupt::Edge)));
            set_output(&mut second, true);
            let edge = select(first.interrupt(), second.interrupt()).await;
            assert!(matches!(edge, Either::Second(i) if i.is_set(Interrupt::Edge)));
            set_output(&mut first, false);
            set_output(&mut second, false);
        }
    }
}
