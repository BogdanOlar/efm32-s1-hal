# efm32-s1-hal

`no_std` Rust HAL for the Series 1 of the Silicon Labs EFM32 Gecko microcontrollers, in the style of the Embassy HALs. It
implements the `embedded-hal` 1.0 traits, and optionally `embedded-hal-async` with an Embassy time driver.

This file is for people and agents who use the crate or work on it. The API docs (`cargo doc`) have the details.

**Status:** under development: the API still changes from one version to the next, see `CHANGELOG.md`. These families are
implemented. The other ones of Series 1 aren't supported yet, and other series are out of scope.

| Family                       | Core       | Flash        | RAM    | Tests                         |
|------------------------------|------------|--------------|--------|-------------------------------|
| **EFM32PG1B** (Pearl Gecko)  | Cortex-M4F | up to 256 KB | 32 KB  | on the SLSTK3401A kit         |
| **EFM32JG1B** (Jade Gecko)   | Cortex-M3  | up to 256 KB | 32 KB  | never on this chip, see below |
| **EFM32PG12B** (Pearl Gecko) | Cortex-M4F | 1 MB         | 256 KB | none                          |
| **EFM32JG12B** (Jade Gecko)  | Cortex-M3  | 1 MB         | 256 KB | none                          |
| **EFM32GG11B** (Giant Gecko) | Cortex-M4F | up to 2 MB   | 512 KB | on the SLSTK3701A kit         |
| **EFM32GG12B** (Giant Gecko) | Cortex-M4F | up to 1 MB   | 192 KB | none                          |

The EFM32JG1B is an EFM32PG1B without FPU. Its build passed the tests on an EFM32PG1B, which can also run the code of a
Cortex-M3. The families without tests have never run on hardware: their pins, DMA requests and PRS signals were only compared
with the documents of the vendor.

`examples/` only has a blinky so far, on purpose: until the API settles, use this file and the tests in `testsuite/tests/`,
which are always up to date, as further examples.

## Using the crate

### Setup

The register access crate, [`efm32-s1-pac`](https://github.com/BogdanOlar/efm32-s1-pac), comes with the HAL:

```toml
[dependencies]
efm32-s1-hal = { version = "0.1", features = ["efm32pg1b200f256gm48", "memory-x", "defmt"] }
cortex-m = { version = "0.7", features = ["critical-section-single-core"] }
cortex-m-rt = "0.7"
defmt = "1.2"
defmt-rtt = { version = "1.3", features = ["disable-blocking-mode"] }
embedded-hal = "1.0"
panic-probe = { version = "1.0", features = ["print-defmt"] }
```

The application has to choose the implementation of `critical-section`, as with most of the Embassy HALs. The feature of
`cortex-m` above is the right one, unless something else provides it, such as an RTOS. Without any, linking fails with
`undefined symbol: _critical_section_1_0_acquire`.

The first feature is the part number, as it's printed on the chip, in lower case and without the revision (`-C0`).

Build for `thumbv7em-none-eabihf`, or for `thumbv7m-none-eabi` if the core is a Cortex-M3, with Rust 1.89 or newer. The
binary crate has to pass the linker arguments itself: `-Tlink.x`, `--nmagic`, and `-Tdefmt.x` with the `defmt` feature, see
`testsuite/build.rs`. The feature `memory-x` provides the `memory.x`. Leave it out if the application needs its own one, for
example because of a bootloader.

The feature `disable-blocking-mode` lets new logs overwrite the oldest ones when their buffer is full. Without it, the program stops
at a log as soon as the debug probe doesn't read them any more, since `probe-rs` turns the blocking mode on. A burst of logs can lose
some: the `DEFMT_RTT_BUFFER_SIZE` environment variable makes the buffer larger (default: 1024). `defmt::flush` still blocks.

`defmt` only shows errors by default: set the `DEFMT_LOG=info` environment variable when building to see the other logs
(for example under `[env]` in `.cargo/config.toml`).

### Minimal program

```rust
#![no_std]
#![no_main]

use defmt_rtt as _;
use efm32_s1_hal::{cmu::Cmu, gpio::{Drive, Level, Output}, timer::delay::Delay};
use embedded_hal::delay::DelayNs;
use panic_probe as _;

#[cortex_m_rt::entry]
fn main() -> ! {
    // Default clocks: 19 MHz internal oscillator
    let p = efm32_s1_hal::init(Default::default());
    let clocks = Cmu::new(p.Cmu).freeze();

    let mut led = Output::new(p.PF4, Level::Low, Drive::Primary);
    let mut delay = Delay::new(p.Timer0, &clocks);

    loop {
        led.toggle();
        defmt::info!("led on: {}", led.is_set_high());
        delay.delay_ms(500);
    }
}
```

### Async program

Needs one of the `efemb-timdrv-*` features, plus `embassy-executor` (features `platform-cortex-m`, `executor-thread`) and
`embassy-time`. `init()` starts the time driver.

```rust
#![no_std]
#![no_main]

use defmt_rtt as _;
use efm32_s1_hal::{cmu::ClockConfig, gpio::{Drive, Level, Output, Pull, exti::{self, ExtiInput}}};
use embassy_time::{Duration, with_timeout};
use panic_probe as _;

efm32_s1_hal::bind_interrupts!(struct Irqs {
    GPIO_EVEN => exti::InterruptHandler;
});

#[embassy_executor::main]
async fn main(_spawner: embassy_executor::Spawner) {
    // 40 MHz crystal. The board must have it, otherwise `init()` hangs
    let p = efm32_s1_hal::init(efm32_s1_hal::Config {
        clocks: ClockConfig::hfxo(40_000_000),
        ..Default::default()
    });

    let mut led = Output::new(p.PF4, Level::Low, Drive::Primary);
    let mut button = ExtiInput::new(p.PF6, p.Exti4, Pull::Up, Irqs);

    loop {
        match with_timeout(Duration::from_secs(1), button.wait_for_falling_edge()).await {
            Ok(()) => led.toggle(),
            Err(_) => defmt::info!("no button press"),
        }
    }
}
```

### Features

| Feature                                                         | Effect                                                                                                                                                 |
|-----------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------|
| Part number, such as `efm32pg1b200f256gm48`                     | Selects the peripherals and pins which the part has. **Required**: enable exactly one. There is one for every part of these families, see `Cargo.toml` |
| `memory-x`                                                      | Provides the `memory.x`, with the memory sizes of the part                                                                                             |
| `efemb-timdrv-letim0-hz-32_768`, `efemb-timdrv-letim0-hz-1_000` | Embassy support, with LETIMER0 as the time driver                                                                                                      |
| `efemb-timdrv-rtcc-hz-32_768`, `efemb-timdrv-rtcc-hz-1_000`     | Embassy support, with the RTCC as the time driver                                                                                                      |
| `profile-stats`                                                 | Measures how long the CPU is active, asleep and in deep sleep. Each `profile-*` needs one of the `efemb-timdrv-*` features                             |
| `profile-tasks`                                                 | Measures how long each Embassy task runs                                                                                                               |
| `profile-trace`                                                 | Records when the tasks run and the CPU sleeps, and what keeps the chip in EM1, for the live view                                                       |
| `profile-interrupts`                                            | Tells `profile-stats` and `profile-trace` when the interrupt handlers run, which costs each 3 to 5 µs                                                  |
| `profile`                                                       | All four of them                                                                                                                                       |
| `defmt` or `log`                                                | Logging, and `defmt::Format` for the HAL types. Enable at most one                                                                                     |
| `crc-lib-compat`                                                | Conversions from the algorithms of the `crc` crate                                                                                                     |
| `use_debug_pins_as_gpio`                                        | Lets `gpio::debug` release PF0..PF3 (EFM32GG11B and EFM32GG12B: PF0..PF2 and PF5). **Can lock the debugger out**, read its docs first                  |
| `debug-spi-dma-info`                                            | Extra logs from the SPI DMA transfers                                                                                                                  |

Enable at most one `efemb-timdrv-*` feature. The timer it uses is then missing from `Peripherals`, and its interrupt can't
be bound. Features which start with `_` are private.

### Concepts

- **Ownership:** `init()` returns the `Peripherals` singletons (`Peri<'static, T>`), once. Drivers take theirs by value.
  Pass `p.PF4.reborrow()` instead of `p.PF4` to get it back when the driver is dropped. Dropping a driver
  disconnects its pins. The DMA channels work the same way: `dma.ch0.reborrow()`.
- **Interrupts:** drivers which use an interrupt take a proof that it is bound, made with `bind_interrupts!`. A missing
  binding is a compile error. Your own `Handler` can be bound to the same interrupt, but list it **before** the HAL's
  handler, which clears the flags of the enabled interrupts. Flags of disabled interrupts are left alone, for polling.
  Two comparators share an interrupt (`Acmp0` and `Acmp1` have `ACMP0`): bind the handler of each one which is used.
- **Clocks:** set them in `Config::clocks`, or later with the `Cmu` builder. `Cmu::new(p.Cmu).freeze()` returns `Clocks`,
  with the current frequencies. The low frequency clocks are off by default: configure `lfa` before using the drivers
  of `timer_le`, `lfb` before using the LEUART or `Csen::wait`, and `lfe` before using `RtTimer`. The embassy time driver configures its own:
  `lfa` with LETIMER0, `lfe` with the RTCC. That one can only be selected in `Config::clocks`, and its `with_*` is missing from the `Cmu` builder.
  These drivers take their clock, which only exists if it's on: `clocks.lfa_clk()`, `lfb_clk()` and `lfe_clk()` return an `Option`.
- **Sleep modes:** the CPU sleeps in EM1 while it waits. With `Config::deep_sleep`, it's EM2 instead (3 to 11 µA on the kits)
  whenever nothing needs the high frequency clocks, or EM3 if the LFXO and the LFRCO are off too. The drivers take care of that:
  a running `Timer` or `Pwm`, a transfer (SPI, I2C, DMA), and a UART receiver keep the chip in EM1. Hold an `emu::WakeGuard` for
  anything else. `emu::blockers()` tells what keeps the chip in EM1 at the moment. The docs of `emu` have the details.
- **Supply voltage:** set `Config::supply` to what the board has. The default, `Supply::Unconfigured`, works with every board, but
  the chip then needs more current than necessary, and only up to 20 mA are allowed. For the kits, use `Supply::DcDcLowNoise`,
  with `Capacitor::Uf1` for the SLSTK3401A and `Capacitor::Uf4_7` for the SLSTK3701A. A setting which doesn't fit the board can
  lock the debugger out.
- **PAC access:** `efm32_s1_hal::pac` is the register access crate, for what the HAL doesn't cover.

### Profiling

- `tools/sample.py <elf>` shows in which functions the CPU spends its time, for any program which runs on a kit. Add `--flash`
  to start the program first. It uses the J-Link tools.
- A program can measure itself: with the feature `profile-stats`, `profile::stats()` returns the time awake, asleep (EM1) and
  in deep sleep (EM2 or EM3), and with `profile-tasks`, `profile::tasks()` the time of each task. Both can be logged with
  `defmt`. `profile` has all the parts. Each has its price, from 280 to 800 cycles of the core clock whenever the CPU
  wakes up for a task, and more with a wait state of the flash: the docs of `profile` have the numbers.
- `tools/live/live.py` shows the current consumption in the browser, in real time, for any program which runs on a kit. For a
  program with the feature `profile-trace` which calls `profile::start_trace`, it also shows when each task runs, when
  the CPU sleeps, and what keeps the chip in EM1, and with `profile-interrupts` the interrupts too. The chip can still enter EM2 and EM3 meanwhile. `examples/src/bin/blinky.rs` is
  such a program, and `tools/live/README.md` tells how to use it, also as `cargo live` in another project.
- The script has to be the one of the HAL which the program is built with: the format of the trace has a version, and the
  script says so if it can't read it.
- `tools/live/waits.py <elf>` tells at which `.await` each task of the program on the chip waits, as files and lines, down
  into the HAL. For any program with Embassy tasks and its debug information, with a J-Link. The live view shows the same
  in the row of each task. Neither script ever stops the
  CPU. An EFM32PG1B which sleeps in EM2 most of the time can only be read if the program has the feature `profile-trace`
  and calls `profile::start_trace`.

### Testing an application on the computer

The crate also builds for the computer. The types which only hold or calculate values work there: the settings (`Config`,
`cmu::ClockConfig`, `uart::Config`, `spi::Divider`, `pwm::Ticks`), the errors of the drivers, `gpio::Level`. So the logic of an
application can use them, and be tested with `cargo test --target <host>`. `tests/host.rs` shows what works.

`init()` and the drivers need the chip. The logic gets them through a trait, and a test passes a fake instead:

- The traits of `embedded-hal`, `embedded-hal-async` and `embedded-io` where a driver has one. `embedded-hal-mock` has fakes for them.
- A trait of the application for the rest, at the level of what the logic needs: `trait Pads { async fn scan(&mut self) -> [u16; 2]; }`
  for touch pads, not one for the comparator and the timers which measure them.
- Embassy tasks can't be generic. Keep them short: a task creates its drivers and calls a generic function with the logic.

The time driver of the HAL only belongs to the chip, since it sets the tick rate of `embassy-time`, as its `mock-driver` and `std`
features do:

```toml
[dependencies]
efm32-s1-hal = { version = "0.1", features = ["efm32pg1b200f256gm48", "defmt"] }

[target.'cfg(target_os = "none")'.dependencies]
efm32-s1-hal = { version = "0.1", features = ["memory-x", "efemb-timdrv-rtcc-hz-32_768"] }

[target.'cfg(not(target_os = "none"))'.dev-dependencies]
embassy-time = { version = "0.5", features = ["mock-driver"] }
critical-section = { version = "1.2", features = ["std"] }
```

The async drivers are then missing on the computer, so the code which names them needs `#[cfg(target_os = "none")]`.

With `defmt`, tests which reach a log or an assertion of `defmt` also need a logger, or linking fails with
`undefined symbol: _defmt_acquire`. One which drops the logs:

```rust
#[cfg(test)]
mod no_logs {
    #[defmt::global_logger]
    struct Logger;

    unsafe impl defmt::Logger for Logger {
        fn acquire() {}
        unsafe fn flush() {}
        unsafe fn release() {}
        unsafe fn write(_bytes: &[u8]) {}
    }

    defmt::timestamp!("");

    #[defmt::panic_handler]
    fn panic() -> ! {
        panic!("a `defmt` assertion failed")
    }
}
```

`uart::Baud::new`, `spi::Divider::from_frequency` and the other values which depend on the clocks can't be created on the
computer, since only the chip has `Clocks`.

All of this also holds for a browser (`wasm32-unknown-unknown`), where a simulation of the application can run. Move `defmt` to
the dependency table of the chip for it, next to the time driver: the HAL builds with it there, but `defmt::timestamp!` doesn't.

### Drivers

| Module                        | Created with                                                                             | `embedded-hal` traits    |
|-------------------------------|------------------------------------------------------------------------------------------|--------------------------|
| `gpio`                        | `Input`, `Output`, `OutputOpenDrain`, `Flex`: `Output::new(p.PF4, ..)`                   | digital                  |
| `gpio::exti`                  | `ExtiInput::new(p.PF6, p.Exti4, pull, Irqs)`, same group of 4 for pin and Exti number    | digital, async `Wait`    |
| `timer`                       | `Timer::new(p.Timer0, Irqs, &config)`                                                    |                          |
| `timer::delay`                | `Delay::new(p.Timer0, &clocks)`                                                          | `DelayNs`                |
| `timer::pwm`                  | `Pwm::new(p.Timer0, &clocks, prescaler, ticks)`, then `channels.chN.into_output(pin)`    | `SetDutyCycle`           |
| `timer_le`                    | `LeTimer::new(p.LeTimer0, Irqs, clocks.lfa_clk()?, &config)`                             |                          |
| `timer_le::pwm`               | `Pwm::new(p.LeTimer0, clocks.lfa_clk()?, ticks)`, then `.with_out0`, `.with_out1`        | `SetDutyCycle`           |
| `rtcc`                        | `RtTimer::new(p.Rtcc, Irqs, clocks.lfe_clk()?, &config)`                                 |                          |
| `acmp`                        | `Acmp::new(p.Acmp0, Irqs, &config)`                                                      |                          |
| `dma`                         | `Dma::new(p.Ldma, Irqs)`, then `ch0`..`ch7` (EFM32GG11B: `ch23`, EFM32GG12B: `ch11`)     |                          |
| `usart::spi`                  | `SpiBlocking::new(Parts::new(p.Usart0, clk, tx, rx), &config)`                           | `SpiBus`                 |
| `usart::spi::dma`             | `Spi::new(parts, &config, channel_a, channel_b)`                                         | `SpiBus`, async `SpiBus` |
| `usart::uart`                 | `UartBlocking::new(p.Usart0, tx, rx, baud, &config)`, or only one half of it             | `embedded-io`, see below |
| the same, with Embassy        | `Uart::new(p.Usart0, Irqs, tx, rx, &mut rx_buffer, baud, &config)`                       | the same, and async      |
| the same, over DMA            | the same, then `.with_dma(tx_channel, rx_channel)`                                       | the same                 |
| `leuart`                      | `LeUartBlocking::new(p.LeUart0, tx, rx, baud, &config)`, or only one half of it          | `embedded-io`, see below |
| the same, with Embassy        | `LeUart::new(p.LeUart0, Irqs, tx, rx, &mut rx_buffer, baud, &config)`                    | the same, and async      |
| the same, over DMA            | the same, then `.with_dma(tx_channel, rx_channel)`                                       | the same                 |
| `i2c`                         | `I2cBlocking::new(p.I2c0, &clocks, scl, sda, &config)`                                   | `I2c`                    |
| `i2c` with an Embassy feature | `I2c::new(p.I2c0, Irqs, &clocks, scl, sda, &config)`                                     | `I2c`, async `I2c`       |
| `i2c::dma`                    | the same, then `.with_dma(tx_channel, rx_channel)`                                       | `I2c`, async `I2c`       |
| `prs`                         | `Prs::new(p.Prs).split()`                                                                |                          |
| `crc`                         | `Crc::new(p.Gpcrc, &algo)`, with an algorithm of 16 or 32 bits                           |                          |
| `csen`                        | `CsenBlocking::new(p.Csen, &config)`, then `.read(&mut input)` with `Input::new(p.PB6)`  |                          |
| `csen` with Embassy           | `Csen::new(p.Csen, Irqs, &config)`: the same as `async`, and `.wait` for a touch in EM2  |                          |
| `cmu`                         | `Cmu::new(p.Cmu)`                                                                        |                          |
| `emu`                         | `Config::deep_sleep`, `WakeGuard::new()` to stay in EM1, `blockers()`, `Config::supply`  |                          |

The UART drivers implement `Read` and `Write` of `embedded-io` 0.7, and of `embedded-io-async` 0.7 with an Embassy feature. They also
work with the UARTs of the Giant Geckos. The baud rate is a value which the clock can reach: `Baud::new(&clocks, 115_200)`. The LEUART
has the same API, but works up to 9600 baud, also in deep sleep, and has its own `leuart::Config` and `leuart::Baud`, which takes its
clock: `Baud::new(clocks.lfb_clk()?, 9600)`.

The capacitive sense module (`csen`) measures touch pads, on its own clock, also in EM2. The EFM32PG1B and EFM32JG1B don't have it, and
then the module `csen` is missing.

There are no drivers yet for ADC, IDAC, PCNT, WDOG, CRYOTIMER and CRYPTO, nor for the other peripherals which the EFM32PG1B doesn't
have, such as WTIMER, LESENSE, USB, ETH or QSPI. Their singletons exist, but do nothing. The EM4 sleep mode isn't supported yet either.

### Pitfalls

- SPI over DMA: the driver receives with the one of its two channels which has the lower number, whatever their order is
  (errata USART_E203).
- SPI and UART over DMA on the EFM32GG11B, EFM32PG12B and EFM32JG12B: keep `hf_per_prescaler` at 1. With a slower peripheral
  clock the transfers can fail, according to the errata USART_E201, which has no workaround.
- DMA on the EFM32PG12B and EFM32JG12B of revision A: the buffers have to be in the first 64 KB of the RAM (errata RAM_E201).
- DMA: the channel with the lowest number is served first. One which copies memory (`memory_transfer`) lets the channels with
  lower numbers in after every 32 units, and keeps the ones with higher numbers waiting until it's done.
- The SPI drivers don't control the chip select: use an `Output`, for example with `embedded-hal-bus`.
- I2C: only as the master, and as the only one on the bus (errata I2C_E203). Both lines need pull-up resistors. The ones of the
  chip (`Config::with_pull_ups`) are only enough for short wires at 100 kHz.
- I2C: a transfer fails with `Error::Timeout` if a device holds a line low for longer than `Config::with_timeout`, by default
  1 s. Some sensors stretch the clock during a whole measurement.
- I2C over DMA: while a channel with a lower number copies memory, the bus waits, and a read can fail with `Error::Overrun`
  (errata I2C_E207). Repeat it, or give the channels of the I2C lower numbers than the ones which copy memory.
- UART: the RX and TX interrupts have their own handlers, `uart::RxInterruptHandler` and `uart::TxInterruptHandler`.
- UART: `UartRxBlocking` only has the 3 bytes of the hardware as its buffer. A program which does something else meanwhile needs the
  async `UartRx`, or flow control.
- UART: its interrupt handler must not be delayed for longer than two bytes take, which is 170 µs at 115200 baud. Otherwise bytes
  get lost, and `read` returns `Error::Overrun` in their place. `with_dma` removes this limit.
- UART over DMA: the buffer should be twice as large as what arrives until the program reads it, since the DMA alone only fills 3/4 of
  it. For the rest, the interrupt handler only has as long as one byte takes. Bytes can get lost while a DMA channel with a lower
  number than the receiver's copies memory for longer than two bytes take, and above 1/8 of the UART's clock also while one with a
  higher number does.
- UART: `read` returns what has arrived, at least one byte. For a pause between two messages, use `with_timeout` with `read`.
- UART: each byte wakes up a task which waits in `read`, also with the DMA. To sleep longer, wait for some time before the next `read`.
- UART in deep sleep: a receiver keeps the chip in EM1 as long as it exists. So does `UartTxBlocking::write` without `flush`. The
  LEUART works in EM2, if `lfb` is the LFXO or the LFRCO.
- LEUART: 9600 baud needs the LFXO, since the LFRCO isn't accurate enough. There is one interrupt for both directions, with
  `leuart::InterruptHandler`.
- LEUART in deep sleep: use the HFRCO as the clock of the CPU. A crystal (HFXO) has to start for each byte, also with the DMA.
- `Timer`, `Pwm` and `Delay` each take a whole timer, so PWM and delays need two timers.
- `Timer` in the quadrature mode: its interrupt handler disables the overflow and underflow interrupts when they are raised, since
  they can't be cleared while the encoder rests (errata TIMER_E202). Clear and enable them again after the counter has moved.
- All the timers are stopped when their driver is dropped.
- The PWM drivers also take a frequency in Hz (`new_with_frequency`, `set_frequency`), up to half the clock of the timer. It's
  rounded to a whole number of timer ticks, which makes a difference near the upper end.
- ACMP: a comparator whose inputs are in conflict isn't active (`Acmp::is_active`), and its output stays low. The default inputs
  are in conflict with each other, since both are on the same channel. So are two X buses or two Y buses, and a bus which
  another analog peripheral uses, such as the other comparator: then neither of the two works.
- CSEN: a value only means something next to an earlier one of the same pad. It rises with the capacitance, and stays at 65535 if
  that's too much for the `Gain`: several pads together (`read_bonded`, `wait`) need a lower one than a single pad.
- CSEN: only the pins of the analog buses `APORT1` and `APORT3` can be inputs. A measurement fails with `Error::Conflict` while another
  analog peripheral, such as an enabled `Acmp`, uses the bus of the pin, or the one of `APORT2` or `APORT4` next to it (`with_kelvin_sense`).
- CSEN: `Csen::wait` only lets the chip sleep in EM2 if `lfb` is the LFXO or the LFRCO.
- CSEN on revisions A and B of the EFM32PG12B and EFM32JG12B, and on revision A of the EFM32GG11B: a measurement may never end if
  the ADC was enabled before (errata ADC_E224).
- Deep sleep: if a sleeping chip needs more current than expected, log `emu::blockers()` before it sleeps. It names what keeps
  the chip in EM1, such as a timer which still runs.
- Deep sleep on the EFM32PG1B and EFM32JG1B: `defmt` logs get lost, since the debug probe can't read the RAM in EM2. Use
  `deep_sleep: !cortex_m::peripheral::DCB::is_debugger_attached()` to see them.
- Deep sleep on the EFM32PG1B and EFM32JG1B: the HAL only has the workaround of the errata EMU_E210 for up to 65 °C.
- DC-DC converter: only for boards with its coil (4.7 µH) and its capacitor (1 or 4.7 µF), and not for revision B of the EFM32PG1B
  and EFM32JG1B (errata DCDC_E201). The application note AN0948 of the vendor describes the circuit. The parts of the device
  lines 1, 3 and 4 don't have a converter, and then these settings are missing from `Supply`.
- `Supply::External` on a board which has the converter's circuit leaves the chip without a supply. This includes both kits.
- Deep sleep with a crystal (HFXO): each wake-up takes about 0.5 ms longer, and needs more current. The HFRCO is better for
  a program which mostly sleeps.
- Deep sleep: PRS signals only reach their consumers in EM1. A one-shot `Timer` without its overflow interrupt, and `SpiBus::write`
  without `flush`, keep the chip in EM1.
- With the LFXO or the LFRCO as the CPU clock, the counters of the RTCC and the LETIMER can't be read (RM 10.3.1.1): the
  EFM32PG1B gets a HardFault, and the EFM32GG11B reads 0. An Embassy time driver needs them, so these two clock sources
  are missing with the `efemb-timdrv-*` features.
- With an Embassy feature, the binary needs `embassy-time`'s `defmt-timestamp-uptime-us` feature, or its own
  `defmt::timestamp!`, to get timestamps in the logs.
- The first revisions of the chips: the HAL has none of the fixes which the vendor's `CHIP_Init` has for them. Revision B of
  the EFM32PG1B and EFM32JG1B needs a slew rate of 5 or less for its ports (errata GPIO_E201), which `gpio::Gpio` sets, and
  its crystal may not start when the chip is hot. The first two production revisions of the EFM32PG12B and EFM32JG12B need
  more current in EM2. Revision A of the EFM32GG11B has other reset values for its crystal, which only matter for one with
  a very high resistance (errata CMU_E203, CMU_E204).

## Working on the crate

### Commands

`.cargo/config.toml` selects the target, and `probe-rs` as the runner.

```sh
cargo clippy --features efm32pg1b200f256gm48,defmt
cargo clippy --features efm32gg11b820f2048gl192,defmt
cargo clippy --features efm32jg1b200f256gm48,defmt --target thumbv7m-none-eabi     # Cortex-M3
cargo doc --features efm32pg1b200f256gm48,defmt,use_debug_pins_as_gpio,efemb-timdrv-letim0-hz-32_768 --open

# On-device tests: these need a board with a debug probe, and reflash it
cargo test-pg1                                             # all the blocking tests, on the SLSTK3401A kit
cargo test-pg1 --features efemb                            # adds the async tests
cargo test-pg1 --test gpio -- exti_edges                   # a single test
cargo test-gg11                                            # same options, on the SLSTK3701A kit
cargo test -p testsuite --features efm32pg1b               # only the chip tests, on any board with this chip
cargo test -p testsuite --features efm32pg1b,efemb         # same, with the async tests
cargo test-pg1 --features profile                          # the async tests with the profiler, and its own tests
cargo test-pg1 --features profile-stats --test profile --test profile_cost   # one part of the profiler alone, see "Tests"
cargo test-pg1 --features td-rtcc-1k --test time_driver    # another time driver than the one of `efemb`, see "Tests"

# Tests on the computer: these need no board
cargo test --target $(rustc --print host-tuple) --features efm32pg1b200f256gm48
cargo test --target $(rustc --print host-tuple) --features efm32gg11b820f2048gl192,efemb-timdrv-letim0-hz-32_768,crc-lib-compat
tools/live/test_live.py                                    # what the scripts of the live view calculate
# The same tests under Miri, which checks the unsafe code that they reach. Needs `rustup component add miri rust-src --toolchain nightly`
cargo +nightly miri test --target $(rustc --print host-tuple) --features efm32gg11b820f2048gl192,efemb-timdrv-letim0-hz-32_768,crc-lib-compat

# The build for a browser, which has no tests. Needs `rustup target add wasm32-unknown-unknown`
cargo check --target wasm32-unknown-unknown --features efm32pg1b200f256gm48
cargo check --target wasm32-unknown-unknown --features efm32gg11b820f2048gl192,defmt
```

`cargo test-pg1` is an alias for `cargo test -p testsuite --features slstk3401a`. These environment variables replace the
settings of `.cargo/config.toml`: `PROBE_RS_CHIP` is the chip to flash (default: `EFM32PG1B200F256GM48`), and `PROBE_RS_SPEED`
the speed of the debug probe in kHz (default: 10000). Set `PROBE_RS_PROBE` to select the debug probe, if there is more than
one. To run only the chip tests on an EFM32GG11B board, set at least `PROBE_RS_CHIP`, for example to `EFM32GG11B820F2048GL192`,
and use the feature `efm32gg11b`. For another part of these families, change the part number in `testsuite/Cargo.toml`.

A plain `cargo test` in the root doesn't work, since it builds for the chip: the tests of the HAL crate itself run on the
computer, and need its target. Run them with a part which has the capacitive sense module and with an Embassy feature too, as
in the second line, since some of them only exist then. In VS Code, the "Run" buttons of rust-analyzer above the tests do the
right thing for both kinds: `.vscode/settings.json` has them call `tools/cargo_run.sh`, which selects the target.

Without a board, add `--no-run` to check that the on-device tests build. Run the full tests with and without `efemb`: some
tests only exist without it. After a change to a test, also run the chip tests alone, since they use other clocks.

Before finishing a change, also run the tests on the computer, the build for a browser, and clippy for the feature sets which
it can affect, each with a part of every family: only the part number, `defmt`, `log`, each time driver, `profile`, and
`use_debug_pins_as_gpio`. After a change to the profiler, run clippy with each of the 15 sets of its four features. After a change to `build.rs` or to the peripherals and pins in `src/chip/`, build all of the parts:

```sh
for part in $(grep -oE '^efm32\w+b[0-9]\w+' Cargo.toml); do
  case $part in efm32jg*) target=thumbv7m-none-eabi ;; *) target=thumbv7em-none-eabihf ;; esac
  cargo check --target $target --features $part,memory-x || break
done
```

### Changing the PAC

The HAL uses the released version of `efm32-s1-pac` from crates.io. To build with a local copy of the PAC instead, add this
to any cargo command:

```sh
--config 'patch.crates-io.efm32-s1-pac.path="../efm32-s1-pac"'
```

A change to the PAC has to be released before the HAL can use it. Change the version in `Cargo.toml` together with the code
which needs it.

### Releases

A release is a version on crates.io, with a tag `v<version>` and a release on GitHub. A breaking change of the API needs a new
minor version, as long as the major one is 0.

- `CHANGELOG.md` says what changed for the users, with the breaking changes marked.
- `include` in `Cargo.toml` lists what the package has. `cargo package --list` shows the result.
- Before it, run all the checks above, the on-device tests on both kits, and these:

```sh
# The documentation, as docs.rs builds it. `RUSTC_BOOTSTRAP` lets the stable compiler do that
RUSTC_BOOTSTRAP=1 RUSTDOCFLAGS="--cfg docsrs" cargo doc --no-deps \
  --features efm32gg11b820f2048gl192,defmt,crc-lib-compat,efemb-timdrv-letim0-hz-32_768,profile,use_debug_pins_as_gpio
# The oldest compiler, which is the `rust-version` in `Cargo.toml`. Needs `rustup toolchain install 1.89 --profile minimal --target thumbv7em-none-eabihf`
cargo +1.89 check \
  --features efm32gg11b820f2048gl192,defmt,crc-lib-compat,efemb-timdrv-letim0-hz-32_768,profile,use_debug_pins_as_gpio
# Builds the package like crates.io gets it, and uploads nothing
cargo publish --dry-run --features efm32pg1b200f256gm48
```

The version change is the last commit before the release. Publish that commit, then push its tag:

```sh
cargo publish --features efm32pg1b200f256gm48
git tag -a v<version> -m "efm32-s1-hal <version>" -m "See CHANGELOG.md for the changes."
git push origin v<version>
```

The tag starts `.github/workflows/release.yml`, which makes the release on GitHub, with the section of the version in
`CHANGELOG.md` as its text. It fails if the tag isn't the version in `Cargo.toml`. To see the text before, run
`.github/release_notes.py v<version>`. For a tag which has no release, start the workflow by hand: "Run workflow" on the
Actions page of the repository, with the tag.

### Layout

- `build.rs`: takes the part number apart, and sets a `cfg` for the family (`efm32pg1b`), the device line (`line = "2"`, the
  digit after the family), its DC-DC converter (`dcdc`, `dcdc_low_power`), its capacitive sense module (`csen`), and each pin
  which the package has (`PA0`). Writes the `memory.x`
- `src/lib.rs`: `init()`, `Config`, `bind_interrupts!`, `Registers`, `SingleCycleRMW`
- `src/chip/<family>.rs`: everything which differs between the families: peripherals, interrupts, pins, also those of the
  drivers, DMA requests, PRS signals, clock limits. The drivers have no `cfg` for a chip. The EFM32JG1B shares the file of
  the EFM32PG1B, and the EFM32JG12B the one of the EFM32PG12B
- `src/emu/`: chooses between EM1 and EM2 or EM3. `supply.rs`: configures the DC-DC converter
- `src/<module>/mod.rs`: driver. `efemb.rs`: its Embassy parts
- `src/serial/`: what the drivers of the USART's UART and of the LEUART have in common: buffer, interrupts, DMA. The registers are
  behind the trait `PortRegisters`
- `src/profile/`: profiler, with a feature for each part: a `cfg` for it is next to everything which only that part needs.
  The private features `_profile-cpu` and `_profile-executors` are for what two parts share: when the CPU sleeps, and which
  task runs. `trace.rs`: the events for `tools/live/live.py`. If their format changes, count up its version in
  the symbol `EFM32_S1_HAL_TRACE_V<n>`, and change the script and `testsuite/tests/profile.rs` too
- `examples/`: programs for the kits, a separate workspace member. A feature selects the kit
- `tests/host.rs`: what an application can use of the HAL in its tests on the computer. The other tests for the computer are in
  the modules of `src/`
- `testsuite/`: on-device tests (`embedded-test`), a separate workspace member
  - `tests/`: chip tests, one file per driver. `tests/board/`: board tests
  - `src/chip/`, `src/board/`: what differs between the chips and between the boards. The rest of `src/`: shared checks
- `tools/`: scripts for the computer. `live/` has its own `README.md`, and `test_live.py` for what `live.py` and `waits.py`
  calculate
- `doc/profiling.md`: what the profiling is for, its rules, its gaps and what isn't decided yet. Change it with every
  decision, before the code
- `.github/`: the workflow which makes the releases on GitHub, and its script for the text
- `*.svd`: register descriptions for debuggers. The datasheets, reference manuals (RM) and errata of the vendor aren't in the
  repository: `README.md` has the links to them

### Conventions

- Follow the Embassy HALs (`embassy-stm32`, `embassy-nrf`, `embassy-rp`) for the shape of an API.
- `new` is the constructor which can't fail, unless every way to create the driver can. The others are named after what they
  take: `Pwm::new_with_frequency`. Rather than returning an error for a wrong value, take a type which can't hold one, and
  which the user creates: `pwm::Ticks`. Don't panic.
- A function whose result is all it does has `#[must_use]`: the `with_*` of the settings and of the drivers, and `into_*`. The
  `with_*` of the `Cmu` builder have already changed the clock, so they don't. A guard has it on its type.
- Users never need the PAC for what the HAL covers: the public API takes and returns types of the HAL. A module also exports the
  types which its functions need from its parent module or from another crate: `timer::pwm::Prescaler`, `usart::spi::Mode`.
- A driver which can't work without a clock that may be off takes a proof of it, instead of failing: `cmu::LfaClock`.
- Users write the module name, so a type name doesn't repeat it: `timer::Config`, not `TimerConfig`. There is no prelude.
  The drivers themselves are the exception: `timer::Timer`, `gpio::exti::ExtiInput`.
- A driver stores its `Peri<'d, T>`, and is generic over the `Instance` trait of its module if there can be more than one
  instance. The number of an instance is in the private trait `SealedInstance`.
- A driver accesses its registers with `self.peri.regs()`, from the private trait `Registers`. Only the code which has no
  driver uses `T::REGS`, such as an interrupt handler. If a driver is split into parts, such as channels, each part holds
  its own copy of the `Peri`, with the same lifetime. Pins and external interrupts are the exception: they are singletons
  themselves, and use `pac::GPIO`.
- The types for settings, such as `Config` and `uart::Baud`, only hold and calculate values. The driver writes them to the registers.
- Registers which several drivers share are only changed by the module which owns them, atomically: `cmu::PeripheralClock`
  enables the clock of a peripheral.
- A driver whose peripheral needs the high frequency clocks while the CPU sleeps keeps the chip in EM1 meanwhile: with
  `emu::HfUser::start` and `stop`, or with an `emu::HfGuard` in an async function. Each kind of user has its own bit, so that
  `emu::blockers` can name it. `WakeGuard` is only for the users of the HAL.
- A pin trait takes the instance too (`usart::TxPin<T>`, `timer::ChannelPin<T, CN>`), since each instance can have its own pins.
- The types of all the pins and peripherals of a family always exist, so that the tables don't depend on the part. Only the
  fields of `Peripherals` do.
- Check register behaviour in the reference manual **and** the errata, and cite the section in a comment when it isn't
  obvious.
- The `default()` of a PAC register is always 0, not its reset value, and `write(|w| ..)` starts with it too. Some registers have
  another reset value, such as `USARTn_FRAME`, `TIMERn_TOP` and `ACMPn_CTRL`: write all of their fields, or use `modify`.
- Use `sc_set` / `sc_clear` for atomic bit changes, but never on the EMU, RMU and CRYOTIMER, nor on the ETH, SDIO, CAN, QSPI,
  USB and TRNG, which don't support them. Never on the low energy peripherals either (WDOG, PCNT, LEUART,
  LETIMER, RTCC), because of the errata EFR_E201. Use `write_value` for the write-only `IFS` and `IFC` registers.
- Every public item has a doc comment, and derives `Debug` and, with the `defmt` feature, `defmt::Format`. The settings, the
  errors and the other plain values also derive `Clone`, `Copy`, `PartialEq` and `Eq`: `tests/host.rs` checks that. The types
  which nobody can have a value of derive nothing, as in the Embassy HALs: the interrupt handlers, and markers such as
  `gpio::exti::Group0`. The comments with `##` in `Cargo.toml` become the feature docs.
- The code examples in the documentation use `?`, not `unwrap`.
- Log with the macros of `src/fmt.rs`, so that both `defmt` and `log` work.
- The interrupt handlers of the HAL itself are written like the ones of `bind_interrupts!`, not with `#[interrupt]`: only the
  builds for the chip (`target_os = "none"`) enable the `rt` feature of the PAC, since a browser can't build its vector table.
- `rust-version` in `Cargo.toml` is the oldest compiler which builds the crate. Clippy warns about a function of `core` which
  is newer than that, but not about a newer feature of the language: only the check under "Releases" finds those. If the code
  needs a newer compiler, change the version there, in the documentation and in that check, and say so in the changelog.
- All files are `rustfmt` clean: run `cargo fmt --all` before finishing a change. Use `#[rustfmt::skip]` only
  for tables and long lists.

### Tests

- **Tests on the computer** are for what only calculates: dividers, timings, the values of registers, the order of bytes and
  errors. They are ordinary unit tests at the end of their module (`#[cfg(test)] mod tests`), and check the numbers which the
  documentation names. Nothing in them may touch a register: `cmu::Clocks::for_test` stands in for the clocks, and a fake of a
  register trait for the hardware, as the one of `PortRegisters` in `src/serial/mod.rs`. Move a calculation out of the function
  which writes it to the registers if that's what it takes to test it. Everything else needs the chip.
- **Chip tests** only need the chip, so they run on any board, and must pass both with the crystal of a board and with
  the internal oscillator. They name the peripherals and pins with `peri!(p, SPI0_CLK)`, so that they can run on other
  chips. **Board tests** need the hardware of a development kit, such as a crystal or a sensor. Write a chip test if you
  can.
- Features select the tests: one per chip (`efm32pg1b`, `efm32gg11b`), one per board (`slstk3401a`, `slstk3701a`, which select
  their chip), `efemb` for the async ones, and `profile` for the ones of the profiler.
- `profile` is the whole profiler. `profile-stats`, `profile-tasks`, `profile-trace` and `profile-interrupts` select one of
  its parts instead, for the tests of the profiler only (`--test profile --test profile_cost`): each test there exists with
  the parts which it needs. The other tests only know `profile`. After a change to the profiler, run these tests with `profile`
  and with each part.
- `tests/profile_cost.rs` measures what the profiler costs, and fails if that isn't what the documentation of `profile` says:
  change the numbers there and in the test together. It expects the cycles of the EFM32PG1B with its internal oscillator
  (`--features efm32pg1b,..`) to within 7 %. The other chip and the crystals only have a wide range, since the wait states of
  the flash make the same code slower there, by an amount which changes with the build. Without the profiler it checks its
  own base (`NAP_CYCLES` and the constants next to it in `testsuite/src/chip/`), which the other builds subtract. After a
  change to the hooks, run it with each of the 15 sets of the four features.
- A test can't let the CPU sleep at a moment of its choice, nor run the executor of an interrupt in the middle of another
  one's poll. `testsuite::executor` has the hooks of the executor for that: a test calls them as an executor would, and
  the profiler takes the rest of the test for what they say (`nested_polls` in `tests/profile.rs`).
- `efemb` has LETIMER0 at 32768 Hz as the time driver. `td-letim0-1k`, `td-rtcc-32k` and `td-rtcc-1k` select one of the other
  three instead of `efemb`, for the tests of the time drivers only (`--test time_driver`, and `--test board_time_driver` at
  32768 Hz). The other tests don't build with them. After a change to a time driver, run these tests with all four.
- A new chip needs a file in `src/chip/` of the testsuite, and a new board one in `src/board/`, each with its feature.
- Tests must run **unattended**: no buttons, no jumpers, no expected output for somebody to read. Use loopback modes,
  pull resistors (see `PinId::pull` in `gpio.rs`) or a second clock (see `board/clocks.rs`) as the stimulus or the
  reference.
- `testsuite::init()` enables deep sleep, so that an async transfer never ends if its driver doesn't keep the chip in EM1. If
  the board is known, it also starts the DC-DC converter. A test with its own `Config` should do the same: `testsuite::SUPPLY`.
- Loop over a few values which reach the different paths of the driver, rather than listing many cases. The checks in
  `src/spi.rs` run on every SPI driver.
- The device for the I2C chip tests is a program, `testsuite/src/i2c.rs`, on the same pins as the driver. It logs everything
  on the bus, and can also misbehave. It only keeps up at 100 kHz: the higher speeds need the sensor of a board. The profiler is
  too slow for it, so with `profile` it only tests the blocking driver. At that speed it leaves the test a tenth of the CPU
  during a transfer: a test which has to do something at a chosen moment of one divides the peripheral clock first, as the
  ones in `tests/i2c_dma.rs` do.
- Keep large buffers out of the futures of async tests, which would overflow the RAM.
- A bug fix comes with a test which fails without it.
- Each test runs after a reset, and gets the peripherals from the `#[init]` function.
- In the UART tests, two UARTs share a pin, so that one receives what the other one sends, with other settings. A GPIO can't drive the
  RX pin of a USART: use the `TXINV` bit of the other UART. The LEUART shares its pins with two USARTs in the same way. Its clock is
  the LFXO, or the high frequency clock if the board isn't known.
- The CSEN tests need no finger: the pull-down resistor of an input raises its value like one (`testsuite::csen::touch`). They only
  run on a chip with the feature `_csen` in `testsuite/Cargo.toml`.
- On the EFM32PG1B, `PD10` and `PD11` must be left unconnected, and the SPI and UART tests also drive `PC6`, `PC8` and `PD9`. The pins of
  the EFM32GG11B are in `testsuite/src/chip/efm32gg11b.rs`.
