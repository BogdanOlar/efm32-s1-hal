//! Tests of the supply voltage
//!
//! The voltage monitor of the chip checks the voltage at `DVDD`, which comes from the DC-DC converter. The registers of the supply
//! keep their values during the reset between two tests, so these also check that each setting can replace the one before.
//!
//! `Supply::External` can't be tested, since `DVDD` has no other supply than the converter and its switch.

#![no_std]
#![no_main]

efm32_s1_hal::bind_interrupts!(struct Irqs {
    RTCC => efm32_s1_hal::rtcc::InterruptHandler;
});

#[embedded_test::tests]
mod tests {
    use crate::Irqs;
    use cortex_m::{asm, peripheral::SCB};
    use defmt::{assert, info, unwrap};
    use efm32_s1_hal::{
        cmu::{ClockConfig, Cmu, LfClockSource},
        emu::{Supply, WakeGuard},
        pac::EMU,
        rtcc::{self, ChannelId, ChannelMode, RtTimer},
        Config,
    };
    use testsuite::board::CAPACITOR;

    /// Range of the converter's voltage in its low power mode, in mV (datasheet). It's always in this mode in EM2.
    const LOW_POWER: (u32, u32) = (1_630, 2_200);
    /// Range of the voltage while a switch connects `DVDD` with the main supply of the board, which has 3.3 V
    const BYPASS: (u32, u32) = (3_000, 3_400);
    /// Range of the voltage monitor, in mV
    const MONITOR: (u32, u32) = (1_620, 3_400);

    fn init(supply: Supply) -> RtTimer<'static> {
        let p = efm32_s1_hal::init(Config {
            clocks: ClockConfig {
                lfe: Some(LfClockSource::LfRco),
                ..testsuite::clock_config()
            },
            deep_sleep: true,
            supply,
        });
        let mut config = rtcc::Config {
            interrupts: rtcc::Interrupts::new(rtcc::Interrupt::Cc0),
            ..Default::default()
        };
        config.channels[0].mode = ChannelMode::Compare;
        let clocks = Cmu::new(p.Cmu).freeze();
        let mut rtc = RtTimer::new(p.Rtcc, Irqs, unwrap!(clocks.lfe_clk()), &config);
        rtc.start();
        rtc
    }

    /// Sleep for a number of ticks of the RTCC
    fn sleep(rtc: &mut RtTimer, ticks: u32) {
        let end = rtc.count() + ticks;
        rtc.set_compare(ChannelId::Ch0, end);
        while rtc.count() < end {
            // The interrupt still wakes up the CPU during the critical section, but only runs after it
            critical_section::with(|_| {
                if rtc.count() < end {
                    asm::wfi();
                }
            });
        }
    }

    /// Let the voltage monitor compare `DVDD` with a voltage in mV. Returns whether it's higher
    fn is_dvdd_above(voltage: u32) -> bool {
        // SAFETY: this is read-only memory: `VMONCAL1`, with the thresholds for 1.86 and 2.98 V (RM 9.3.9)
        let calibration = unsafe { (0x0FE0_82F4 as *const u32).read_volatile() };
        let threshold = |position: u32| {
            (calibration >> position & 0xF) + (calibration >> (position + 4) & 0xF) * 10
        };
        let (low, high) = (threshold(0), threshold(8));
        let value = (low * 1_120 + voltage * (high - low) - 1_860 * (high - low) + 560) / 1_120;

        EMU.vmondvddctrl().write(|w| {
            w.set_thresfine((value % 10) as u8);
            w.set_threscoarse((value / 10) as u8);
            w.set_en(true);
        });
        while !EMU.status().read().vmonrdy() {}
        // The monitor needs up to 0.5 ms after it was turned on, and up to 0.2 ms after a change of the threshold (measured)
        asm::delay(testsuite::CORE_CLOCK_MAX / 1_000);
        EMU.status().read().vmondvdd()
    }

    /// Measure the voltage at `DVDD` in mV, with a resolution of 20 mV
    fn dvdd() -> u32 {
        let mut voltage = MONITOR.0;
        while voltage < MONITOR.1 && is_dvdd_above(voltage) {
            voltage += 20;
        }
        voltage
    }

    /// Check that `DVDD` always stays in a range, in mV, while the current changes between a few uA and all that the CPU needs
    fn check_range(rtc: &mut RtTimer, (min, max): (u32, u32)) {
        for (limit, is_above) in [(min, true), (max, false)] {
            assert!(is_dvdd_above(limit) == is_above, "{} mV", limit);
            // The flags also show changes in EM2, but the ripple of the converter is too short for them
            EMU.ifc().write(|w| {
                w.set_vmondvddfall(true);
                w.set_vmondvddrise(true);
            });
            for i in 0..40 {
                // SAFETY: reading the register has no side effects
                assert!(unsafe { (*SCB::PTR).scr.read() } & 1 << 2 != 0);
                sleep(rtc, 1 + i * 8);
                asm::delay(10 << (i % 12));
                let guard = WakeGuard::new();
                sleep(rtc, 3);
                drop(guard);
                asm::delay(10 << (i % 7));
            }
            let flags = EMU.if_().read();
            assert!(
                !flags.vmondvddfall() && !flags.vmondvddrise(),
                "DVDD crossed {} mV",
                limit
            );
        }
    }

    #[test]
    #[timeout(5)]
    fn low_noise() {
        let mut rtc = init(Supply::DcDcLowNoise(CAPACITOR));
        let voltage = dvdd();
        info!("{} mV", voltage);
        assert!((1_700..=1_900).contains(&voltage));
        check_range(&mut rtc, LOW_POWER);
    }

    #[cfg(feature = "efm32gg11b")]
    #[test]
    #[timeout(5)]
    fn low_power() {
        let mut rtc = init(Supply::DcDcLowPower(CAPACITOR));
        info!("{} mV", dvdd());
        check_range(&mut rtc, LOW_POWER);
    }

    #[test]
    #[timeout(5)]
    fn bypass() {
        let mut rtc = init(Supply::Bypass);
        info!("{} mV", dvdd());
        check_range(&mut rtc, BYPASS);
    }

    /// The state after a power-on, which differs between the chips
    #[test]
    #[timeout(5)]
    fn unconfigured() {
        let mut rtc = init(Supply::Unconfigured);
        info!("{} mV", dvdd());
        #[cfg(feature = "efm32pg1b")]
        check_range(&mut rtc, BYPASS);

        // The chip doesn't use `DVDD`, which nothing supplies
        #[cfg(feature = "efm32gg11b")]
        {
            assert!(!EMU.pwrctrl().read().regpwrsel());
            sleep(&mut rtc, 100);
        }
    }
}
