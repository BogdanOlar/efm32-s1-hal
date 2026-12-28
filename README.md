# efm32-s1-hal

Hardware abstraction layer (HAL) for the Series 1 of the Silicon Labs EFM32 Gecko microcontrollers, written in Rust, in the
style of the [Embassy](https://github.com/embassy-rs/embassy) HALs.

It implements the traits of [embedded-hal v1.0.0](https://github.com/rust-embedded/embedded-hal), and optionally the ones of
`embedded-hal-async`, with an Embassy time driver.

This crate is under development, and not published on crates.io yet. [CLAUDE.md](CLAUDE.md) shows how to use it, with
examples.

## Supported chips

Silicon Labs groups the Gecko microcontrollers into series, whose families have most of their peripherals in common. This
crate targets the EFM32 families of Series 1. These are the first two:

| Family | Example of a part number feature | State |
|---|---|---|
| [EFM32PG1B Pearl Gecko](https://www.silabs.com/mcu/32-bit/efm32-pearl-gecko/device.EFM32PG1B200F256GM48) | `efm32pg1b200f256gm48` | Supported, tested on hardware |
| [EFM32GG11B Giant Gecko](https://www.silabs.com/mcu/32-bit-microcontrollers/efm32-giant-gecko-gg11/device.efm32gg11b820f2048gl192) | `efm32gg11b820f2048gl192` | Supported, tested on hardware |

Every part number of these families has a feature.

## Documentation

Vendor supplied documents:

### EFM32PG1B

- [Datasheet](https://www.silabs.com/documents/public/data-sheets/efm32pg1-datasheet.pdf)
- [Reference Manual](https://www.silabs.com/documents/public/reference-manuals/EFM32PG1-ReferenceManual.pdf)
- [Errata](https://www.silabs.com/documents/public/errata/efm32pg1-errata.pdf)
- [CMSIS Pack](https://www.keil.arm.com/devices/silicon-labs-efm32pg1b200f256gm48/processors/)

### EFM32GG11

- [Datasheet](https://www.silabs.com/documents/public/data-sheets/efm32gg11-datasheet.pdf)
- [Reference Manual](https://www.silabs.com/documents/public/reference-manuals/efm32gg11-rm.pdf)
- [Errata](https://www.silabs.com/documents/public/errata/efm32gg11-errata.pdf)
- [CMSIS Pack](https://www.keil.arm.com/devices/silicon-labs-efm32gg11b820f2048gl192/features/)


## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or http://opensource.org/licenses/MIT)

at your option.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
