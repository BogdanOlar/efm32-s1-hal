//! Async external interrupt tests
//!
//! They need no buttons or jumpers: the tests drive the input pins through their own pull resistors (see
//! `pull_pin`), which creates real edges on the pins. `PD10` and `PD11` must be left unconnected.

#![no_std]
#![no_main]

defmt::timestamp!("{=u64:us}", { embassy_time::Instant::now().as_micros() });

#[cfg(test)]
efm32_hal::bind_interrupts!(struct Irqs {
    GPIO_EVEN => efm32_hal::gpio::exti::InterruptHandler;
    GPIO_ODD => efm32_hal::gpio::exti::InterruptHandler;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use defmt::{assert, unwrap};
    use defmt_rtt as _;
    use efm32_hal::{
        gpio::{exti::ExtiInput, Level, Pull},
        pac, Peripherals,
    };
    use embassy_futures::join::join;
    use embassy_time::{with_timeout, Duration, Instant, Timer};

    /// Index of port D in the GPIO registers
    const PORT_D: usize = 3;
    /// Delay before an edge, during which the executor sleeps
    const EDGE_DELAY: Duration = Duration::from_millis(5);
    /// Longest time to wait for an edge
    const TIMEOUT: Duration = Duration::from_millis(100);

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
    }

    /// Await `wait` while the pin is pulled to `level` after [`EDGE_DELAY`], and check that `wait` doesn't return
    /// before that
    async fn expect_edge(pin: u8, level: Level, wait: impl core::future::Future<Output = ()>) {
        let start = Instant::now();
        let edge = async {
            Timer::after(EDGE_DELAY).await;
            pull_pin(pin, level);
        };
        let wait = async {
            unwrap!(with_timeout(TIMEOUT, wait).await.ok(), "no edge detected");
            assert!(start.elapsed() >= EDGE_DELAY, "returned before the edge");
        };
        join(wait, edge).await;
    }

    #[init]
    fn init() -> Peripherals {
        efm32_hal::init(efm32_hal::Config {
            clocks: efm32_hal::cmu::ClockConfig::hfxo(40_000_000),
        })
    }

    /// Press and release sequence, as with an active low button
    #[test]
    async fn wait_for_levels(p: Peripherals) {
        let mut pin = ExtiInput::new(p.PD10, p.Exti8, Pull::Up, Irqs);
        Timer::after_millis(1).await;

        for _ in 0..3 {
            // Returns immediately if the pin is already at that level
            unwrap!(with_timeout(TIMEOUT, pin.wait_for_high()).await.ok());
            expect_edge(10, Level::Low, pin.wait_for_low()).await;
            assert!(pin.is_low());

            unwrap!(with_timeout(TIMEOUT, pin.wait_for_low()).await.ok());
            expect_edge(10, Level::High, pin.wait_for_high()).await;
            assert!(pin.is_high());
        }
    }

    #[test]
    async fn wait_for_edges(p: Peripherals) {
        let mut pin = ExtiInput::new_with_filter(p.PD11, p.Exti9, Pull::Up, Irqs);
        Timer::after_millis(1).await;

        expect_edge(11, Level::Low, pin.wait_for_falling_edge()).await;
        expect_edge(11, Level::High, pin.wait_for_rising_edge()).await;
        expect_edge(11, Level::Low, pin.wait_for_any_edge()).await;
        expect_edge(11, Level::High, pin.wait_for_any_edge()).await;

        // The opposite edge doesn't wake the task
        let rising = with_timeout(EDGE_DELAY * 4, pin.wait_for_rising_edge());
        let (result, ()) = join(rising, async {
            Timer::after(EDGE_DELAY).await;
            pull_pin(11, Level::Low);
        })
        .await;
        assert!(result.is_err());
    }

    /// Two pins awaited at the same time, on an even and on an odd external interrupt
    #[test]
    async fn wait_concurrently(p: Peripherals) {
        let mut even = ExtiInput::new(p.PD10, p.Exti8, Pull::Up, Irqs);
        let mut odd = ExtiInput::new(p.PD11, p.Exti9, Pull::Up, Irqs);
        Timer::after_millis(1).await;

        for level in [Level::Low, Level::High, Level::Low] {
            join(
                expect_edge(10, level, even.wait_for_any_edge()),
                expect_edge(11, level, odd.wait_for_any_edge()),
            )
            .await;
        }
    }

    /// Starting to wait for an edge isn't detected as an edge, whatever the level of the pin and the edge selected
    /// before
    #[test]
    async fn no_edge_when_idle(mut p: Peripherals) {
        const IDLE: Duration = Duration::from_millis(2);

        for pull in [Pull::Up, Pull::Down] {
            let mut pin = ExtiInput::new(p.PD10.reborrow(), p.Exti8.reborrow(), pull, Irqs);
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
}
