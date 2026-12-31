//! Takes the part number apart, which is the feature of the selected part, and:
//!   - sets `cfg(efm32pg1b)`, etc. for its family
//!   - sets `cfg(line = "8")` for its device line, the digit after the family, which some peripherals depend on
//!   - sets `cfg(csen)` if it has a capacitive sense module
//!   - sets `cfg(dcdc)` if it has a DC-DC converter, and `cfg(dcdc_low_power)` if this has a low power mode for EM0 and EM1
//!   - sets `cfg(PA0)`, etc. for the pins of its package
//!   - writes its `memory.x`, with the feature `memory-x`
//!
//! It also tells if the features don't fit each other, where the errors of the compiler wouldn't name the cause.

use std::{collections::BTreeSet, env, fs, path::PathBuf};

/// GPIO pins of each device line and package of the families, from the pinouts in the datasheets
///
/// The package is the end of the part number: `m` is a QFN, `q` a QFP, and `l` a BGA.
///
/// Table 2.1 in the datasheet of the EFM32GG11B counts other numbers of pins for six of them (lines 5 and 8 in `m64`, `q64` and
/// `q100`). The pinouts are right: the EFM32GG12B has the same ones, and there the numbers agree.
#[rustfmt::skip]
const PINOUTS: [(&str, &str, &str, &str); 26] = [
    // families               line package pins
    ("efm32pg1b efm32jg1b",   "1", "m32",  "PA0-1 PB11-15 PC7-11 PD9-15 PF0-4"),
    ("efm32pg1b efm32jg1b",   "2", "m32",  "PA0-1 PB11-15 PC10-11 PD9-15 PF0-3"),
    ("efm32pg1b efm32jg1b",   "2", "m48",  "PA0-5 PB11-15 PC6-11 PD9-15 PF0-7"),
    ("efm32pg12b efm32jg12b", "5", "l125", "PA0-9 PB6-15 PC0-11 PD8-15 PF0-15 PI0-3 PJ14-15 PK0-2"),
    ("efm32pg12b efm32jg12b", "5", "m48",  "PA0-5 PB11-15 PC6-11 PD8-15 PF0-7"),
    ("efm32gg11b efm32gg12b", "1", "m64",  "PA0-6 PA8-10 PA15 PB7-8 PB11-14 PC0-15 PD0-8 PE8-15 PF0-5"),
    ("efm32gg11b efm32gg12b", "1", "q64",  "PA0-5 PA8-10 PB7-8 PB11 PB13-14 PC0-15 PD0-8 PE8-15 PF0-5"),
    ("efm32gg11b efm32gg12b", "3", "l112", "PA0-15 PB0-15 PC0-15 PD0-15 PE0-15 PF0-9"),
    ("efm32gg11b efm32gg12b", "3", "q100", "PA0-15 PB0-14 PC0-15 PD0-12 PE0-15 PF0-9"),
    ("efm32gg11b efm32gg12b", "4", "l112", "PA0-15 PB0-15 PC0-11 PD0-15 PE0-15 PF0-2 PF5-12"),
    ("efm32gg11b efm32gg12b", "4", "l120", "PA0-15 PB0-15 PC0-15 PD0-15 PE0-15 PF0-12"),
    ("efm32gg11b efm32gg12b", "4", "m64",  "PA0-6 PA12-15 PB3-8 PB11-14 PC4-7 PD0-8 PE4-15 PF0-2 PF5 PF10-12"),
    ("efm32gg11b efm32gg12b", "4", "q100", "PA0-15 PB0-14 PC0-11 PD0-12 PE0-15 PF0-2 PF5-12"),
    ("efm32gg11b efm32gg12b", "4", "q64",  "PA0-5 PA12-14 PB3-8 PB11 PB13-14 PC4-7 PD0-8 PE4-15 PF0-2 PF5 PF10-12"),
    ("efm32gg12b",            "5", "l112", "PA0-15 PB0-15 PC0-15 PD0-15 PE0-15 PF0-11"),
    ("efm32gg11b efm32gg12b", "5", "l120", "PA0-15 PB0-15 PC0-15 PD0-15 PE0-15 PF0-14"),
    ("efm32gg11b efm32gg12b", "5", "m64",  "PA0-6 PA8 PA12-15 PB3-8 PB11-14 PC4-5 PC7 PC12-13 PD0-8 PE4-15 PF0-5"),
    ("efm32gg11b efm32gg12b", "5", "q100", "PA0-15 PB0-14 PC0-5 PC7-11 PD0-12 PE1-15 PF0-2 PF5-12"),
    ("efm32gg11b efm32gg12b", "5", "q64",  "PA0-5 PA8 PA12 PA14 PB3-8 PB11-14 PC4-5 PC7 PC12-13 PD0-8 PE4-15 PF0-5"),
    ("efm32gg12b",            "8", "l112", "PA0-15 PB0-15 PC0-12 PD0-12 PD14-15 PE0-15 PF0-12"),
    ("efm32gg11b efm32gg12b", "8", "l120", "PA0-15 PB0-15 PC0-15 PD0-15 PE0-15 PF0-14"),
    ("efm32gg11b",            "8", "l152", "PA0-15 PB0-15 PC0-15 PD0-15 PE0-15 PF0-15 PG0-15 PI0-8"),
    ("efm32gg11b",            "8", "l192", "PA0-15 PB0-15 PC0-15 PD0-15 PE0-15 PF0-15 PG0-15 PH0-15 PI0-15"),
    ("efm32gg11b efm32gg12b", "8", "m64",  "PA0-6 PA8 PA12-15 PB3-8 PB11-14 PC4-5 PD0-6 PD8 PE4-15 PF0-2 PF5 PF10-12"),
    ("efm32gg11b efm32gg12b", "8", "q100", "PA0-15 PB0-14 PC0-5 PC7-11 PD0-12 PE1-15 PF0-2 PF5-12"),
    ("efm32gg11b efm32gg12b", "8", "q64",  "PA0-5 PA8 PA12 PA14 PB3-8 PB11-14 PC4-5 PD0-6 PD8 PE4-15 PF0-2 PF5 PF10-12"),
];

/// Size of the RAM in KB. `number` is the three digits after the family.
fn ram_size(family: &str, number: &str) -> u32 {
    match (family, number) {
        ("efm32pg1b" | "efm32jg1b", _) => 32,
        ("efm32pg12b" | "efm32jg12b", _) => 256,
        ("efm32gg11b", "110" | "310" | "510") => 384,
        ("efm32gg11b", _) => 512,
        ("efm32gg12b", _) => 192,
        _ => panic!("no RAM size for the {family}"),
    }
}

fn main() {
    println!("cargo::rerun-if-changed=build.rs");

    let families: BTreeSet<_> = PINOUTS
        .iter()
        .flat_map(|pinout| pinout.0.split(' '))
        .collect();
    let all_pins: BTreeSet<_> = PINOUTS.iter().flat_map(|pinout| pins(pinout.3)).collect();
    for cfg in families
        .into_iter()
        .chain(all_pins.iter().map(String::as_str))
    {
        println!("cargo::rustc-check-cfg=cfg({cfg})");
    }
    println!("cargo::rustc-check-cfg=cfg(line, values(any()))");
    println!("cargo::rustc-check-cfg=cfg(dcdc)");
    println!("cargo::rustc-check-cfg=cfg(dcdc_low_power)");
    println!("cargo::rustc-check-cfg=cfg(csen)");

    // The names of the enabled features, with `_` in place of `-`
    let features: Vec<_> = env::vars_os()
        .filter_map(|(name, _)| {
            Some(
                name.to_str()?
                    .strip_prefix("CARGO_FEATURE_")?
                    .to_lowercase(),
            )
        })
        .collect();

    // Wrong sets of features whose compiler errors don't name the cause: with two tick rates of a timer, only
    // `embassy-time-driver` fails, since it defines `TICK_HZ` twice, and the profiler alone fails with mismatched types
    let time_drivers: Vec<_> = features
        .iter()
        .filter(|feature| feature.starts_with("efemb_timdrv_"))
        .map(|feature| {
            feature
                .replace("efemb_timdrv_", "efemb-timdrv-")
                .replace("_hz_", "-hz-")
        })
        .collect();
    let mut is_wrong = false;
    if time_drivers.len() > 1 {
        println!(
            "cargo::error=Select at most one Embassy time driver, with one of the `efemb-timdrv-*` features. Selected: {}",
            time_drivers.join(", ")
        );
        is_wrong = true;
    }
    if time_drivers.is_empty() && features.iter().any(|feature| feature == "profile") {
        println!(
            "cargo::error=The feature `profile` needs an Embassy time driver: also enable one of the `efemb-timdrv-*` \
             features, for example `efemb-timdrv-rtcc-hz-32_768`"
        );
        is_wrong = true;
    }

    let parts: Vec<_> = features
        .iter()
        .filter(|feature| feature.starts_with("efm32"))
        .collect();
    let [part] = parts.as_slice() else {
        println!(
            "cargo::error=Select exactly one microcontroller, with the feature named after its part number without the \
             revision, for example `efm32pg1b200f256gm48`. Selected: {}",
            if parts.is_empty() {
                "none".into()
            } else {
                parts
                    .iter()
                    .map(|part| part.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        );
        return;
    };
    if is_wrong {
        return;
    }

    let (family, line, pinout) = PINOUTS
        .into_iter()
        .filter(|(_, _, package, _)| part.ends_with(package))
        .find_map(|(families, line, _, pinout)| {
            families
                .split(' ')
                .find(|family| part.starts_with(&format!("{family}{line}")))
                .map(|family| (family, line, pinout))
        })
        .unwrap_or_else(|| panic!("no pinout for the {part}"));

    // Code for a Cortex-M4F would start with a fault: the startup code of `cortex-m-rt` enables the FPU
    if family.starts_with("efm32jg") && env::var("TARGET").unwrap().starts_with("thumbv7em") {
        println!(
            "cargo::error=The {} has a Cortex-M3: build for the target `thumbv7m-none-eabi`",
            part.to_uppercase()
        );
        return;
    }

    println!("cargo::rustc-cfg={family}");
    println!("cargo::rustc-cfg=line=\"{line}\"");
    // From the ordering tables in the datasheets
    if matches!(line, "2" | "5" | "8") {
        println!("cargo::rustc-cfg=dcdc");
        if !matches!(family, "efm32pg1b" | "efm32jg1b") {
            println!("cargo::rustc-cfg=dcdc_low_power");
        }
    }
    // The first families of the series don't have the capacitive sense module
    if !matches!(family, "efm32pg1b" | "efm32jg1b") {
        println!("cargo::rustc-cfg=csen");
    }
    for pin in pins(pinout) {
        println!("cargo::rustc-cfg={pin}");
    }

    if env::var_os("CARGO_FEATURE_MEMORY_X").is_some() {
        // Such as "200" and "256gm48"
        let (number, rest) = part[family.len()..].split_once('f').unwrap();
        let flash = rest.split(['g', 'i']).next().unwrap();
        let ram = ram_size(family, number);

        let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
        let memory_x = format!(
            "/* {} */\n\
             MEMORY\n\
             {{\n  \
               FLASH : ORIGIN = 0x00000000, LENGTH = {flash}K\n  \
               RAM : ORIGIN = 0x20000000, LENGTH = {ram}K\n\
             }}\n",
            part.to_uppercase()
        );
        fs::write(out.join("memory.x"), memory_x).unwrap();
        println!("cargo::rustc-link-search={}", out.display());
    }
}

/// Names of the pins in a list with ranges, such as `PA0-5 PB11`
fn pins(list: &str) -> impl Iterator<Item = String> {
    list.split(' ').flat_map(|range| {
        let (port, numbers) = range.split_at(2);
        let (first, last) = numbers.split_once('-').unwrap_or((numbers, numbers));
        let numbers = first.parse::<u8>().unwrap()..=last.parse().unwrap();
        numbers.map(move |number| format!("{port}{number}"))
    })
}
