//! Supply voltage of the digital part of the chip

#[cfg(dcdc)]
use crate::pac::emu::regs::{Dcdclncompctrl, Dcdcmiscctrl};
#[cfg(dcdc_low_power)]
use crate::pac::emu::vals::Lpcmpbiasem01;
use crate::{
    chip,
    pac::{EMU, emu::vals::Dcdcmode},
};
#[cfg(dcdc)]
use cortex_m::asm::delay;

/// How the board supplies the digital part of the chip: the CPU, the memories and most of the peripherals
///
/// This depends on what the pins `DVDD` and `VREGSW` are connected to. All the other pins for the supply are connected to the main
/// supply (RM 9.3.4). If a board connects `IOVDD` with `DVDD` instead, the pins of the chip have no supply before
/// [`init`](crate::init), so that not even a debugger can connect. Only the EFM32PG1B and EFM32JG1B supply `DVDD` from the start.
///
/// | Setting                    | `DVDD` comes from                     | `VREGSW` is connected to                                  |
/// |----------------------------|---------------------------------------|-----------------------------------------------------------|
/// | [`Unconfigured`]           | anything                              | anything                                                  |
/// | [`External`]               | the board, usually the main supply    | nothing                                                   |
/// | `Bypass`                   | the main supply, by a switch          | `DVDD`, by a coil of 4.7 µH, with a capacitor at `DVDD`   |
/// | `DcDcLowNoise`             | the DC-DC converter: 1.8 V            | the same                                                  |
/// | `DcDcLowPower`             | the DC-DC converter: 1.8 V            | the same                                                  |
///
/// The vendor's application note AN0948 describes the circuits.
///
/// **A setting which doesn't fit the board can lock the debugger out**: without a supply the chip resets again and again, or
/// [`init`](crate::init) never returns.
///
/// Typical currents of our kits at 3.3 V, with the CPU at 19 MHz:
///
/// | Setting          | EFM32PG1B: EM0 | EM1     | EM2     | EFM32GG11B: EM0 | EM1    | EM2    |
/// |------------------|----------------|---------|---------|-----------------|--------|--------|
/// | [`Unconfigured`] | 2.1 mA         | 0.87 mA | 10.4 µA | 2.9 mA          | 1.6 mA | 11 µA  |
/// | `Bypass`         | 2.1 mA         | 0.86 mA | 4.3 µA  | 2.9 mA          | 1.6 mA | 11 µA  |
/// | `DcDcLowNoise`   | 1.8 mA         | 1.0 mA  | 3.3 µA  | 2.3 mA          | 1.6 mA | 7.7 µA |
/// | `DcDcLowPower`   |                |         |         | 1.9 mA          | 1.1 mA | 7.5 µA |
///
/// The analog peripherals always run from the main supply.
///
/// Known problems of the DC-DC converter:
///
/// - Don't use it with revision B of the EFM32PG1B and EFM32JG1B, where it can stop when the chip enters EM2 (errata DCDC_E201).
/// - EFM32GG12B: when it starts, the output voltage of the 5 V regulator rises by up to 0.55 V for some milliseconds (errata
///   EMU_E219). This matters if the pin `VREGO` supplies other parts of the board.
///
/// [`Unconfigured`]: Supply::Unconfigured
/// [`External`]: Supply::External
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Supply {
    /// The state after a power-on, which works with every board
    ///
    /// The digital part can only use up to 20 mA. Choose the setting which fits the board if a program needs more, or if it should
    /// need less in deep sleep.
    #[default]
    Unconfigured,

    /// The board supplies `DVDD`, and doesn't use the DC-DC converter
    ///
    /// Never use it if nothing else supplies `DVDD`, such as on our kits: it may then be impossible to recover the chip (AN0948 4.2).
    /// So this wasn't tested on hardware.
    External,

    /// The circuit for the DC-DC converter, but with the converter off: `DVDD` has the voltage of the main supply
    ///
    /// For a main supply of less than 2.4 V, which is too little for the converter, or if its noise disturbs the analog part of the
    /// board.
    #[cfg(dcdc)]
    Bypass,

    /// The DC-DC converter, for up to 100 mA. It needs a main supply of at least 2.4 V
    ///
    /// This is the current of the digital part of the chip, and of everything else on the board which is connected to `DVDD`. In EM2
    /// and EM3, the converter always changes to its low power mode, which can only supply up to 0.5 mA here.
    ///
    /// The converter needs about 0.5 mA itself in EM0 and EM1. If the digital part needs less than about 1 mA there, for example in a
    /// program which mostly sleeps in EM1, then the chip needs less without the converter (AN0948 2.8).
    #[cfg(dcdc)]
    DcDcLowNoise(Capacitor),

    /// The DC-DC converter in its low power mode, for up to 10 mA. It needs a main supply of at least 2.4 V
    ///
    /// Like [`Supply::DcDcLowNoise`], but it also needs little current itself in EM0 and EM1, and the voltage has a larger ripple
    /// (about 0.1 V). If the load is higher than 10 mA, the voltage can drop, and the chip resets. An EFM32GG11B needs about 7 mA
    /// at 50 MHz, without its peripherals.
    #[cfg(dcdc_low_power)]
    DcDcLowPower(Capacitor),
}

/// Capacitor of the DC-DC converter: the one between `DVDD` and ground which is next to the coil
///
/// The converter has settings for these two values. With the wrong one, its voltage can become unstable.
#[cfg(dcdc)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Capacitor {
    /// 1 µF, as on the SLSTK3401A kit. The datasheets of the EFM32PG1B and EFM32JG1B only have this value
    Uf1,
    /// 4.7 µF, as on the SLSTK3701A kit. The vendor recommends it for all new boards (AN0948 6.1)
    Uf4_7,
}

/// Apply the setting, before the clocks get faster
///
/// The registers keep their values during most of the resets, so an earlier program may have configured them already. While the
/// converter runs, this must not interrupt the supply of the rest of the board.
pub(crate) fn init(supply: Supply) {
    match supply {
        Supply::Unconfigured => chip::reset_supply(),
        Supply::External => {
            chip::unlock_supply();
            chip::supply_from_dvdd(true);
            set_mode(Dcdcmode::Off);
        }
        #[cfg(dcdc)]
        Supply::Bypass => bypass(),
        #[cfg(dcdc)]
        Supply::DcDcLowNoise(capacitor) => start_dcdc(capacitor),
        #[cfg(dcdc_low_power)]
        Supply::DcDcLowPower(capacitor) => {
            // The converter has to start in its low noise mode (errata DCDC_E204)
            start_dcdc(capacitor);
            set_mode(Dcdcmode::Lowpower);
        }
    }
}

/// Set the mode of the converter for EM0 and EM1. It's in its low power mode in EM2 and EM3, unless it's off
pub(crate) fn set_mode(mode: Dcdcmode) {
    let wait = || while EMU.dcdcsync().read().dcdcctrlbusy() {};
    let is_on = mode != Dcdcmode::Off;

    wait();
    EMU.dcdcctrl().write(|w| {
        w.set_dcdcmode(mode);
        w.set_dcdcmodeem23(is_on);
        w.set_dcdcmodeem4(is_on);
    });
    wait();
}

/// Limit the current of the switch between the main supply and `DVDD` to 20 mA, for the time until both have the same voltage
///
/// The limiter needs about 6 µA itself.
pub(crate) fn limit_bypass_current(is_limited: bool) {
    EMU.dcdcclimctrl().modify(|w| w.set_byplimen(is_limited));
}

#[cfg(dcdc)]
fn bypass() {
    chip::unlock_supply();
    limit_bypass_current(true);
    chip::supply_from_dvdd(false);
    set_mode(Dcdcmode::Bypass);
    // 1 ms at 19 MHz, the clock after a reset: 4.7 µF need 0.8 ms until they have 3.3 V
    delay(19_000);
    limit_bypass_current(false);
}

/// Start the converter in its low noise mode
///
/// The settings are the ones of the vendor's `em_emu.c`, for the highest efficiency with a small load ("discontinuous conduction").
#[cfg(dcdc)]
fn start_dcdc(capacitor: Capacitor) {
    // Calibration values in the device information page, for an output of 1.8 V. The low power mode has three settings for its
    // comparator: BIAS1 is for up to 0.5 mA, and needs only 0.2 µA more than BIAS0, which is for 75 µA. BIAS3 is for up to 10 mA.
    let calibration = |register: usize, position: u32| {
        // SAFETY: this is read-only memory
        let value = unsafe { ((0x0FE0_81B0 + register) as *const u32).read_volatile() };
        (value >> position) as u8
    };
    let voltage_low_noise = calibration(0x168, 8);
    let voltage_bias1 = calibration(0x16C, 24);
    let hysteresis_bias1 = calibration(0x180, 8);

    chip::unlock_supply();
    // The fields have the same positions in all the chips, but not the same names:
    //  - LPCMPBIAS: BIAS1
    //  - LNCLIMILIMSEL and LPCLIMILIMSEL: limits of the current in the coil
    //  - NFETCNT and PFETCNT: 8 of the 16 parts of the switches, for up to 100 mA. The low power mode always needs 8, and the
    //    EFM32PG1B has only one setting for both modes
    //  - LPCMPHYSHI and LPCMPHYSDIS: always 1
    EMU.dcdcmiscctrl().write_value(Dcdcmiscctrl(
        1 << 28 | 7 << 24 | 1 << 20 | 7 << 12 | 7 << 8 | 0b110,
    ));
    EMU.dcdclpctrl().modify(|w| {
        w.set_lpvrefdutyen(true);
        w.0 = w.0 & !(0xF << 12) | u32::from(hysteresis_bias1 & 0xF) << 12;
    });
    // 3 MHz
    EMU.dcdclnfreqctrl().modify(|w| w.set_rcoband(0));
    EMU.dcdclncompctrl()
        .write_value(Dcdclncompctrl(match capacitor {
            Capacitor::Uf1 => 0x5720_4077,
            Capacitor::Uf4_7 => 0xB710_2137,
        }));

    EMU.dcdclnvctrl().modify(|w| {
        w.set_lnatt(false);
        w.set_lnvref(voltage_low_noise);
    });
    #[cfg(not(dcdc_low_power))]
    let voltage_low_power = voltage_bias1;
    // In EM0 and EM1, the low power mode uses BIAS3, but the same voltage as in EM2
    #[cfg(dcdc_low_power)]
    let voltage_low_power = {
        EMU.dcdclpem01cfg().write(|w| {
            w.set_lpcmpbiasem01(Lpcmpbiasem01::Bias3);
            w.set_lpcmphysselem01(calibration(0x180, 24));
        });
        voltage_bias1.max(calibration(0x170, 24))
    };
    EMU.dcdclpvctrl().modify(|w| {
        w.set_lpatt(false);
        // The register description has this limit
        w.set_lpvref(voltage_low_power.min(0xE7));
    });

    // The hardware waits with this until the voltage is right
    chip::supply_from_dvdd(false);

    if EMU.dcdcctrl().read().dcdcmode() != Dcdcmode::Lownoise {
        EMU.ifc().write(|w| w.set_dcdclnrunning(true));
        set_mode(Dcdcmode::Lownoise);
        // About 0.3 ms. The chip must not enter EM2 or EM3 before (errata DCDC_E203 and DCDC_E205)
        while !EMU.if_().read().dcdclnrunning() {}
    }
    // For the next time when the switch between the main supply and `DVDD` is on
    limit_bypass_current(true);
}
