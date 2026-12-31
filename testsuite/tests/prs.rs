//! PRS tests: the level of a pin and the signals of a timer reach the timers through a PRS channel
//!
//! The pin is unconnected, and driven through its own pull resistor, like in `gpio.rs`.

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    GPIO_EVEN => efm32_s1_hal::gpio::exti::InterruptHandler;
    RTCC => efm32_s1_hal::rtcc::InterruptHandler;
    TIMER0 => efm32_s1_hal::timer::InterruptHandler<efm32_s1_hal::peripherals::Timer0>;
    TIMER1 => efm32_s1_hal::timer::InterruptHandler<efm32_s1_hal::peripherals::Timer1>;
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

    /// The signals of the timers: a PRS channel only has a pulse when the event of its signal happens, which the other
    /// timer captures
    #[test]
    #[timeout(5)]
    fn timer_signals(mut p: Peripherals) {
        use prs::{TimerSignal, TimerSignal4};
        use timer::{ChannelConfig, ChannelInput, ChannelMode, Config, Interrupt, Mode};

        const TOP: u16 = 999;
        let mut channels = Prs::new(p.Prs).split();

        // One period of `$source`, up and down, with a compare match of one of its channels at a time. Each time,
        // `$capture` watches one of the signals
        macro_rules! check {
            ($source:ident: $variant:ident, $capture:ident, $signals:ident, $($channel:ident $signal:ident),+) => {{
                let mut capture = Timer::new(peri!(p, $capture).reborrow(), Irqs, &Config::default());
                capture.channels.ch1.set_config(&ChannelConfig {
                    mode: ChannelMode::Capture,
                    input: ChannelInput::Prs(channels.ch5.id()),
                    ..Default::default()
                });
                capture.start();

                let signals = [$signals::Overflow, $signals::Underflow, $($signals::$signal),+];
                for (mode, count, end) in [
                    (Mode::Up, 0, $signals::Overflow),
                    (Mode::Down, TOP, $signals::Underflow),
                ] {
                    $({
                        let config = Config {
                            mode,
                            one_shot: true,
                            count,
                            top: TOP,
                            ..Default::default()
                        };
                        let mut source = Timer::new(peri!(p, $source).reborrow(), Irqs, &config);
                        source.channels.$channel.set_config(&ChannelConfig {
                            mode: ChannelMode::Compare,
                            ..Default::default()
                        });
                        source.channels.$channel.set_compare(TOP / 2);
                        for signal in signals {
                            channels.ch5.set_source(ChSource::$variant(signal));
                            capture.clear_interrupt(Interrupt::Cc1);
                            source.start();
                            while source.is_running() {}
                            // The pulse of the last event is still on its way to the other timer
                            cortex_m::asm::delay(32);
                            assert_eq!(
                                capture.get_interrupt(Interrupt::Cc1),
                                signal == end || signal == $signals::$signal,
                                "{}, {}: {}",
                                mode,
                                stringify!($channel),
                                signal
                            );
                        }
                    })+
                }
            }};
        }

        check!(TIMER_3CH: Timer0, TIMER_4CH, TimerSignal, ch0 Cc0, ch1 Cc1, ch2 Cc2);
        check!(TIMER_4CH: Timer1, TIMER_3CH, TimerSignal4, ch0 Cc0, ch1 Cc1, ch2 Cc2, ch3 Cc3);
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

        let lfe = unwrap!(clocks.lfe_clk());
        let mut timer = RtTimer::new(p.Rtcc, Irqs, lfe, &rtcc::Config::default());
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
