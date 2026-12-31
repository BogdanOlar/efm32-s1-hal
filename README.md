# efm32-s1-hal

[![crates.io](https://img.shields.io/crates/v/efm32-s1-hal.svg)](https://crates.io/crates/efm32-s1-hal)
[![docs.rs](https://docs.rs/efm32-s1-hal/badge.svg)](https://docs.rs/efm32-s1-hal)
[![license](https://img.shields.io/crates/l/efm32-s1-hal.svg)](#license)

Hardware abstraction layer (HAL) for the Series 1 of the Silicon Labs EFM32 Gecko microcontrollers, written in Rust, in the
style of the [Embassy](https://github.com/embassy-rs/embassy) HALs.

It implements the traits of [embedded-hal v1.0.0](https://github.com/rust-embedded/embedded-hal), and optionally the ones of
`embedded-hal-async`, with an Embassy time driver. It can also choose the sleep mode of the chip, as deep as the active drivers
allow, and use its DC-DC converter: a waiting program then needs 3 to 8 µA on the kits.

This crate is under development: its API still changes from one version to the next, see the [changelog](CHANGELOG.md).
[CLAUDE.md](CLAUDE.md) shows how to use it, with examples, and [docs.rs](https://docs.rs/efm32-s1-hal) has the API.

## Supported chips

Silicon Labs groups the Gecko microcontrollers into series, whose families have most of their peripherals in common. This
crate targets the EFM32 families of Series 1. These are supported so far:

| Family                               | Core       | Example of a part number feature | Tested on hardware |
|--------------------------------------|------------|----------------------------------|--------------------|
| [EFM32PG1B Pearl Gecko][EFM32PG1B]   | Cortex-M4F | `efm32pg1b200f256gm48`           | Yes                |
| [EFM32JG1B Jade Gecko][EFM32JG1B]    | Cortex-M3  | `efm32jg1b200f256gm48`           | No                 |
| [EFM32PG12B Pearl Gecko][EFM32PG12B] | Cortex-M4F | `efm32pg12b500f1024gl125`        | No                 |
| [EFM32JG12B Jade Gecko][EFM32JG12B]  | Cortex-M3  | `efm32jg12b500f1024gl125`        | No                 |
| [EFM32GG11B Giant Gecko][EFM32GG11B] | Cortex-M4F | `efm32gg11b820f2048gl192`        | Yes                |
| [EFM32GG12B Giant Gecko][EFM32GG12B] | Cortex-M4F | `efm32gg12b810f1024gl120`        | No                 |

[EFM32PG1B]: https://www.silabs.com/mcu/32-bit/efm32-pearl-gecko/device.EFM32PG1B200F256GM48
[EFM32JG1B]: https://www.silabs.com/mcu/32-bit-microcontrollers/efm32-jade-gecko
[EFM32PG12B]: https://www.silabs.com/mcu/32-bit/efm32-pearl-gecko
[EFM32JG12B]: https://www.silabs.com/mcu/32-bit-microcontrollers/efm32-jade-gecko
[EFM32GG11B]: https://www.silabs.com/mcu/32-bit-microcontrollers/efm32-giant-gecko-gg11/device.efm32gg11b820f2048gl192
[EFM32GG12B]: https://www.silabs.com/documents/public/data-sheets/efm32gg12-datasheet.pdf

Every part number of these families has a feature. Build for the target `thumbv7em-none-eabihf`, or for `thumbv7m-none-eabi`
if the core is a Cortex-M3. The crate needs Rust 1.89 or newer.

## Live view

[`tools/live`](tools/live/README.md) shows in the browser, in real time, how much current the chip needs, and what the Embassy
tasks and the interrupts of a program do at the same moment. It uses the current measurement of the Silicon Labs kits.

![The live view of a program with two LEDs and two buttons](tools/live/screenshot.png)

## Documentation

Vendor supplied documents:

### EFM32PG1B

- [Datasheet](https://www.silabs.com/documents/public/data-sheets/efm32pg1-datasheet.pdf)
- [Reference Manual](https://www.silabs.com/documents/public/reference-manuals/EFM32PG1-ReferenceManual.pdf)
- [Errata](https://www.silabs.com/documents/public/errata/efm32pg1-errata.pdf)
- [CMSIS Pack](https://www.keil.arm.com/devices/silicon-labs-efm32pg1b200f256gm48/processors/)

### EFM32JG1B

- [Datasheet](https://www.silabs.com/documents/public/data-sheets/efm32jg1-datasheet.pdf)
- [Reference Manual](https://www.silabs.com/documents/public/reference-manuals/efm32jg1-rm.pdf)
- [Errata](https://www.silabs.com/documents/public/errata/efm32jg1-errata.pdf)

### EFM32PG12B

- [Datasheet](https://www.silabs.com/documents/public/data-sheets/efm32pg12-datasheet.pdf)
- [Reference Manual](https://www.silabs.com/documents/public/reference-manuals/efm32pg12-rm.pdf)
- [Errata](https://www.silabs.com/documents/public/errata/efm32pg12-errata.pdf)

### EFM32JG12B

- [Datasheet](https://www.silabs.com/documents/public/data-sheets/efm32jg12-datasheet.pdf)
- [Reference Manual](https://www.silabs.com/documents/public/reference-manuals/efm32jg12-rm.pdf)
- [Errata](https://www.silabs.com/documents/public/errata/efm32jg12-errata.pdf)

### EFM32GG11

- [Datasheet](https://www.silabs.com/documents/public/data-sheets/efm32gg11-datasheet.pdf)
- [Reference Manual](https://www.silabs.com/documents/public/reference-manuals/efm32gg11-rm.pdf)
- [Errata](https://www.silabs.com/documents/public/errata/efm32gg11-errata.pdf)
- [CMSIS Pack](https://www.keil.arm.com/devices/silicon-labs-efm32gg11b820f2048gl192/features/)

### EFM32GG12B

- [Datasheet](https://www.silabs.com/documents/public/data-sheets/efm32gg12-datasheet.pdf)
- [Reference Manual](https://www.silabs.com/documents/public/reference-manuals/efm32gg12-rm.pdf)
- [Errata](https://www.silabs.com/documents/public/errata/efm32gg12-errata.pdf)

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or http://opensource.org/licenses/MIT)

at your option.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
