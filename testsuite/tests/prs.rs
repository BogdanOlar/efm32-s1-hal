//! PRS tests: the level of a pin reaches the timers through a PRS channel
//!
//! The pin is unconnected, and driven through its own pull resistor, like in `gpio.rs`.

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    GPIO_EVEN => efm32_s1_hal::gpio::exti::InterruptHandler;
    RTCC => efm32_s1_hal::rtcc::InterruptHandler;
    TIMER0 => efm32_s1_hal::timer::InterruptHandler<efm32_s1_hal::peripherals::Timer0>;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use defmt::{assert, assert_eq, unwrap};
    use efm32_s1_hal::{
        cmu::{Cmu, LfClockSource},
        gpio::{exti::ExtiInput, Level, Pull},
        prs::{self, ChSource, Prs},
        rtcc::{self, RtTimer},
        timer::{self, Timer},
        Peripherals,
    };
    use testsuite::{
        peri,
        pin::{settle, PinId},
    };

    #[init]
    fn init() -> Peripherals {
        testsuite::init()
    }

    /// The edge detection of the PRS channel selects the edges which a timer captures
    #[test]
    #[timeout(5)]
    fn edges_to_timer(p: Peripherals) {
        let line = PinId::of(&peri!(p, PIN_EVEN));
        let exti = ExtiInput::new(peri!(p, PIN_EVEN), peri!(p, EXTI_EVEN), Pull::Down, Irqs);
        settle();
        // The channels are in groups of 8, which are different sources for the channels which use them
        let mut channels = Prs::new(p.Prs).split();
        channels.ch2.set_source(ChSource::Gpio(exti.id()));
        channels.ch9.set_source(ChSource::Prs(channels.ch2.id()));
        peri!(channels, PRS_LAST).set_source(ChSource::Prs(channels.ch9.id()));
        channels
            .ch4
            .set_source(ChSource::Prs(peri!(channels, PRS_LAST).id()));

        let mut timer = Timer::new(peri!(p, TIMER_3CH), Irqs, &timer::Config::default());
        timer.start();
        let inputs = [
            channels.ch2.id(),
            channels.ch9.id(),
            peri!(channels, PRS_LAST).id(),
            channels.ch4.id(),
        ];
        for (edge, rising, falling) in [
            (prs::Edge::None, true, false),
            (prs::Edge::Rising, true, false),
            (prs::Edge::Falling, false, true),
            (prs::Edge::Both, true, true),
        ] {
            channels.ch4.set_edge(edge);
            for input in inputs {
                timer.channels.ch1.set_config(&timer::ChannelConfig {
                    mode: timer::ChannelMode::Capture,
                    input: timer::ChannelInput::Prs(input),
                    capture_edge: timer::CaptureEdge::Rising,
                    ..Default::default()
                });
                // The other channels have no edge detection
                let (rising, falling) = if input == channels.ch4.id() {
                    (rising, falling)
                } else {
                    (true, false)
                };
                for (level, expected) in [(Level::High, rising), (Level::Low, falling)] {
                    timer.clear_interrupt(timer::Interrupt::Cc1);
                    line.pull(level);
                    settle();
                    assert_eq!(
                        timer.get_interrupt(timer::Interrupt::Cc1),
                        expected,
                        "{} through {}: {}",
                        edge,
                        input,
                        level
                    );
                }
            }
        }
    }

    /// The RTCC captures its counter on the selected edges
    #[test]
    #[timeout(5)]
    fn capture_with_rtcc(p: Peripherals) {
        let clocks = Cmu::new(p.Cmu).with_lfe_clk(LfClockSource::LfRco).freeze();
        let line = PinId::of(&peri!(p, PIN_EVEN));
        let exti = ExtiInput::new(peri!(p, PIN_EVEN), peri!(p, EXTI_EVEN), Pull::Down, Irqs);
        let mut channels = Prs::new(p.Prs).split();
        peri!(channels, PRS_LAST).set_source(ChSource::Gpio(exti.id()));

        let mut timer = unwrap!(RtTimer::new(
            p.Rtcc,
            Irqs,
            &clocks,
            &rtcc::Config::default()
        ));
        timer.start();
        // At least 32 ticks
        let wait = || (0..10).for_each(|_| settle());
        wait();

        for (capture_edge, rising, falling) in [
            (rtcc::CaptureEdge::Rising, true, false),
            (rtcc::CaptureEdge::Falling, false, true),
            (rtcc::CaptureEdge::Both, true, true),
        ] {
            timer.set_channel_config(
                rtcc::ChannelId::Ch2,
                &rtcc::ChannelConfig {
                    mode: rtcc::ChannelMode::Capture,
                    capture_edge,
                    capture_prs: peri!(channels, PRS_LAST).id(),
                    ..Default::default()
                },
            );
            wait();
            for (level, expected) in [(Level::High, rising), (Level::Low, falling)] {
                timer.clear_interrupt(rtcc::Interrupt::Cc2);
                let before = timer.count();
                line.pull(level);
                wait();
                let after = timer.count();
                assert_eq!(
                    timer.get_interrupt(rtcc::Interrupt::Cc2),
                    expected,
                    "{}: {}",
                    capture_edge,
                    level
                );
                let captured = timer.capture(rtcc::ChannelId::Ch2);
                assert_eq!(
                    (before..=after).contains(&captured),
                    expected,
                    "{}: {}, captured {} between {} and {}",
                    capture_edge,
                    level,
                    captured,
                    before,
                    after
                );
            }
        }
        assert!(timer.is_running());
    }
}
