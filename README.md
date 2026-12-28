# efm32-s1-hal

Hardware abstraction layer (HAL) for the Series 1 of the Silicon Labs EFM32 Gecko microcontrollers, written in Rust, in the
style of the [Embassy](https://github.com/embassy-rs/embassy) HALs.

It implements the traits of [embedded-hal v1.0.0](https://github.com/rust-embedded/embedded-hal), and optionally the ones of
`embedded-hal-async`, with an Embassy time driver.

This crate is under development, and not published on crates.io yet. [CLAUDE.md](CLAUDE.md) shows how to use it, with
examples.

## Supported chips

Silicon Labs groups the Gecko microcontrollers into series, whose families have most of their peripherals in common. This
crate targets the EFM32 families of Series 1. These are supported so far:

| Family | Core | Example of a part number feature | Tested on hardware |
|---|---|---|---|
| [EFM32PG1B Pearl Gecko](https://www.silabs.com/mcu/32-bit/efm32-pearl-gecko/device.EFM32PG1B200F256GM48) | Cortex-M4F | `efm32pg1b200f256gm48` | Yes |
| [EFM32JG1B Jade Gecko](https://www.silabs.com/mcu/32-bit-microcontrollers/efm32-jade-gecko) | Cortex-M3 | `efm32jg1b200f256gm48` | No |
| [EFM32PG12B Pearl Gecko](https://www.silabs.com/mcu/32-bit/efm32-pearl-gecko) | Cortex-M4F | `efm32pg12b500f1024gl125` | No |
| [EFM32JG12B Jade Gecko](https://www.silabs.com/mcu/32-bit-microcontrollers/efm32-jade-gecko) | Cortex-M3 | `efm32jg12b500f1024gl125` | No |
| [EFM32GG11B Giant Gecko](https://www.silabs.com/mcu/32-bit-microcontrollers/efm32-giant-gecko-gg11/device.efm32gg11b820f2048gl192) | Cortex-M4F | `efm32gg11b820f2048gl192` | Yes |
| [EFM32GG12B Giant Gecko](https://www.silabs.com/documents/public/data-sheets/efm32gg12-datasheet.pdf) | Cortex-M4F | `efm32gg12b810f1024gl120` | No |

Every part number of these families has a feature. Build for the target `thumbv7em-none-eabihf`, or for `thumbv7m-none-eabi`
if the core is a Cortex-M3.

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
