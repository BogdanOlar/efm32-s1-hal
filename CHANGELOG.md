# Changelog

## v0.2.0 - 2027-01-01

* Profiler: a feature for each of its parts, so that a program only pays for what it uses. `profile-stats` has
  `profile::stats()`, `profile-tasks` has `profile::tasks()`, `profile-trace` has `profile::start_trace()` for the live
  view, and `profile-interrupts` tells the first and the third when the interrupt handlers run. `profile` still is all
  of it. Alone, `profile-stats` costs 290 cycles of the core clock for each wake-up of the CPU and 0.9 KB of flash, and
  no part but `profile-interrupts` delays the interrupt handlers. The documentation of `profile` has the cost of each.
* Profiler: its hooks take about half as long. With all the parts, a wake-up of the CPU for one task costs 600 cycles
  of the core clock instead of 1150, and 800 instead of 1440 while a trace runs (EFM32PG1B at 19 MHz), and the code has
  4.1 KB instead of 6.1. The time driver is only read for a running trace and around a sleep in EM2 or EM3.
* Profiler: a poll in which the executor finds no task is no longer active time, nor part of the trace. And a task which
  another task or an interrupt handler has woken up runs without a sleep before it: the time until then is active, and
  `Stats::wakeups` only counts how often the CPU woke up for a task. It also counted each turn of the executor before,
  so it's lower now for a program whose tasks wake up each other. The trace of such a program has a quarter to a third
  fewer words for that.
* `tools/live/waits.py <elf>` tells at which `.await` each Embassy task of the program on the chip waits, as the files
  and lines from the task's own function down into the HAL. It needs the debug information of the program and a
  J-Link, and nothing of the profiler. The program isn't changed, and the CPU is never stopped. An EFM32PG1B or
  EFM32JG1B which sleeps in EM2 or EM3 most of the time can only be read if the program has a trace of the profiler:
  then it waits for the script before it sleeps.
* Live view: the row of each task tells at which `.await` the task waits, as a file and a line, and the box next to the
  pointer has all the lines down into the HAL. Tasks which wait and never run have a row for it. It needs the debug
  information of the program, and makes a read of the chip about 3 ms longer: `--no-waits` turns it off. The copies of
  a task are numbered in the order in which they were spawned, no longer in the one in which they ran first.
* Live view: the script no longer stops the CPU. It did once, for about 5 ms, to find the trace of an EFM32PG1B which
  slept in EM2 or EM3. Now it leaves a word in a register of the debug hardware, and a program with a trace looks at
  it before it sleeps, which costs about 10 cycles.
* Live view: format 7 of the trace, so `tools/live/live.py` has to be the one of this version, which says so for a
  program with another format. What keeps the chip in EM1 is only written when it changes, and a short interrupt
  handler or poll of a task is one word instead of two, unless something else happens during it: its end changes the
  word of its start. With the changes above and the one of the SPI over DMA below, a program with seven tasks, a
  display and touch pads writes 2000 words in a second instead of 3300, which the debug probe has to read. An
  interrupt costs 200 cycles instead of 285 while a trace runs.
* Profiler: `profile::stats()` and `profile::tasks()` keep the interrupts off for about 120 cycles of the core clock at
  once, and no longer for 1200 to 2000, which were up to 44 µs at 40 MHz. They converted their numbers in the critical
  section. `profile::reset()` and `profile::start_trace()` read the clocks before theirs.
* Live view: no events are lost any more with a program which writes them all the time, such as 3000 per second into a
  `TraceBuffer<1024>`. The script sometimes waited for half a second until its next read, after one which found next to
  nothing new a few milliseconds after the one before.
* Live view: the page says which time its values and its table are about. That's its first value now, and a selection
  has its range next to it, with buttons to end it and to bring it back into view. A selection which "Live" had moved
  out of sight still decided the values, and nothing but the name of the last one told.
* Live view: "Without probe" no longer leaves the current of the debug probe in some sleeps in EM2 or EM3, nor shows the
  sleep current in some sleeps in EM1. As long as the script didn't know yet when the CPU woke up again, it took every
  sleep for one in EM2 or EM3, and the current next to the probe's time for the one of a sleeping chip. With a busy
  program that was often the one of a sleep in EM1, which then replaced the current of the sleeps which the probe
  covered as a whole: with such a program on the EFM32GG11B kit, 86 % of the time in EM2 which the probe had spoiled
  stayed as high as measured. Now the program's own words tell the kind of each sleep, and the current of a sleeping
  chip is the usual one of the last sleeps which could tell it.
* Live view: the script says in its terminal why samples of the current are missing, which the page shows as a gap, and
  for how long it hadn't read the program when events are lost: whether the J-Link didn't answer, such as behind a USB
  hub, or the script didn't get to run.
* Live view: the page says why events were lost. It named the buffer of the program as too small for every loss but
  the one of a program which writes more than the debug probe can read. Now it also tells a debug probe which answered
  too late, such as behind a USB hub, a computer which was too busy, and a chip which was asleep whenever the script
  came to read. The terminal of the script has the numbers.
* Live view: the script no longer tries to read a sleeping chip for a whole sleep after two wake-ups which were less
  than 0.1 s apart. With the two blinking LEDs of the blinky example, that was half a second with an attempt every
  30 ms, about every 20 s, and each attempt shows in the current.
* Live view: the row of a LEUART stays on as long as its transmitter or its receiver keeps the chip in EM1. It ended
  with the first one of the two which did.
* `profile::TraceBuffer<0>` is a compile error. It stored nothing, and the script of the live view stopped with a
  `ZeroDivisionError`: for such a program of the version 0.1.0, it now says what's wrong.
* I2C over DMA: transfers no longer go wrong without an error while the DMA is busy with another channel, such as one which
  copies memory (`Channel::memory_transfer`). A write could end before its last one or two bytes, one of which was then sent
  in place of the address of the next transfer, or return `Ok` although the device hadn't acknowledged the last byte. A read
  could acknowledge its last byte, so that the device sent one more, or return a byte twice.
* I2C over DMA: a read now fails with `Error::Overrun` if the hardware has stored a byte twice (errata I2C_E207). This
  needs a copy on a channel with a lower number than the RX channel of the I2C, see the documentation of `i2c::dma::I2c`.
* I2C over DMA: the task sleeps while the bus waits for a DMA channel which is served late. It was polled without a pause
  until then, which only cost time.
* I2C over DMA: a write no longer loses a byte without an error if the peripheral clock is a third of the core clock
  (`hf_per_prescaler` of 3) and its DMA channel is served late. The DMA then wrote one byte more than the TX buffer takes.
  It now writes a byte when the buffer is empty, and no longer whenever one of its two bytes is free.
* SPI over DMA: a transfer has one interrupt of the LDMA instead of two, and wakes up its task once instead of twice.
  Only the channel which receives has an interrupt: it's done last, and the task then finds the other one done too.
  A transfer whose result was taken is no longer stopped a second time when it's dropped.
* SPI over DMA: a transfer which is cancelled empties the TX buffer before it stops the channel which receives. A byte
  which ends until the buffer is empty is followed by the next one: that time is half as long now, about 4 µs on an
  EFM32GG11B at 50 MHz.
* Sleep modes: a driver which works over DMA keeps the chip in EM1 under its own name and under the ones of its DMA
  channels, while they run. `emu::blockers()` now also returns `Blocker::Usart` for a transfer of the SPI over DMA, and
  `Blocker::Dma` for the channels of a UART: the one which receives as long as it runs, and the one which sends during
  a `write`. The same holds for a LEUART whose clock stops in EM2. The live view has a row for each of them.
* DMA: `Channel::memory_transfer` moves blocks of 32 units. A channel with a lower number is served after the current block,
  about 150 core clock cycles at most, and no longer after a whole descriptor of up to 2048 units. A UART receiver on such a
  channel then loses no bytes during a copy, up to 1/8 of its clock. A copy takes 2 to 4 % longer.
* DMA: every channel whose transfer fails gets its `Error::Transfer`. If two had failed before the interrupt handler
  ran, only the one which failed last got it, and the transfer of the other one never ended. And the error of a transfer
  which was cancelled before the handler ran ended the next transfer of its channel.
* The compiler warns if the result of a `with_*` of the settings or of the DMA descriptors isn't used, or the one of
  `I2c::with_dma` or of `into_output` of the PWM, and if an `emu::WakeGuard` is dropped at once. `config.with_speed(..);`
  changed nothing, and `WakeGuard::new();` kept nothing awake, both without a warning.
* `Timer::set_config` and `Timer::with_config` give a timer another configuration, as `LeTimer` and `RtTimer` have them.
  The channels keep theirs.
* All the settings and errors can be copied and compared now. `Clone`, `Copy`, `PartialEq` or `Eq` were missing for
  `timer::Config`, `timer::ChannelConfig`, `timer_le::Config`, `rtcc::Config`, `rtcc::ChannelConfig`, `usart::spi::Error`,
  `gpio::Error`, `crc::Algorithm`, `dma::list::FinMode`, and for the settings of `acmp`, the signals of `prs` and the
  descriptors of `dma`.
* `cortex-m-rt` is no longer a dependency of the crate, which never used it. The PAC still brings it for the chip, and the
  builds for the computer and for a browser no longer compile it.
* The crate names the oldest compiler which builds it: Rust 1.89 (`rust-version`). An older one failed with errors about
  unstable features.
* The build says what's wrong with the features if `profile` is enabled without an Embassy time driver, or more than one
  time driver. The first errors were "mismatched types" and "the name `TICK_HZ` is defined multiple times" before.
* **Breaking**: the features `efm32pg1b100f128im32` and `efm32pg1b200f128im32` are gone, since the datasheet has no such
  parts. `efm32pg1b100f128gm32` and `efm32pg1b200f128gm32` select the same code.
* **Breaking**: `Dma::new` is the new name of `Dma::init`, like the constructors of the other drivers.
* **Breaking**: the types of `dma::list` and `dma::transfer` no longer repeat the name of their module. `list::DescList`
  is now `list::List`, and `list::ListDescriptor` is `list::Item`. `transfer::ChannelTransfer` is `transfer::Transfer`,
  also as `dma::Transfer`, `transfer::TransferParams` is `transfer::Params`, and `transfer::MemoryTransferParams` is
  `transfer::MemoryParams`. Only the HAL can implement `transfer::Params` now. `transfer::ChannelTransferResult` is gone,
  which nothing returned.
* **Breaking**: `i2c::Error::Overrun` is a new variant, for a transfer in which the hardware has stored a byte twice or
  dropped one. It's the error of a read with the errata I2C_E207, which can be repeated: `Error::Dma` only means that the
  DMA can't access the bytes. A write also fails with it if a byte found no room in the TX buffer (`TXOF`), which no known
  case causes any more. The driver didn't look at that flag before, and such a write returned `Ok`.
* **Breaking**: `csen::Error::NoInput` is a new variant. `read_bonded` and `wait` fail with it if the list of inputs is
  empty. They returned the highest value before, which is what a touch looks like.
* **Breaking**, with an Embassy time driver: the `Cmu` builder no longer changes the clock of the timer of the time driver.
  With another oscillator, the time passed about 33 times slower or faster afterwards. `Cmu::with_lfa_clk` is now missing
  with the `efemb-timdrv-letim0-*` features, and `Cmu::with_lfe_clk` with the `efemb-timdrv-rtcc-*` ones, and
  `Cmu::with_config` leaves that clock as `init()` has set it. Select it in `Config::clocks`.

## v0.1.0 - 2026-12-29

* The first release. Until now the crate could only be used as a git dependency.
* Chips: every part of the EFM32PG1B, EFM32JG1B, EFM32PG12B, EFM32JG12B, EFM32GG11B and EFM32GG12B families, each with its
  own feature. Only the EFM32PG1B and the EFM32GG11B were tested on hardware.
* Drivers: GPIO and external interrupts, TIMER (also as PWM and as a delay), LETIMER, RTCC, ACMP, LDMA, USART as SPI and as
  UART, LEUART, I2C, PRS, GPCRC, CSEN and CMU. Most of them are blocking and, with an Embassy time driver, `async`. The SPI, the
  UARTs and the I2C can also use the DMA.
* Sleep modes: the chip sleeps in EM1, EM2 or EM3 while a program waits, as deep as its drivers allow, and can use its DC-DC
  converter.
* A profiler for Embassy programs, and a live view of the current and the tasks of a program in the browser (`tools/live`).
* The crate also builds for the computer and for a browser, so that an application can test and simulate its logic there.
* Not yet: ADC, IDAC, PCNT, WDOG, CRYOTIMER, CRYPTO, WTIMER, LESENSE, USB, ETH, QSPI, and the sleep mode EM4.

`CLAUDE.md` shows how to use the crate, with examples.
