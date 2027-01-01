# Live view

Shows in the browser, in real time, how much current the chip needs, and what its tasks and interrupts do at the same moment.

![The blinky example: each LED needs 0.5 mA. A button has turned LED1 on for a while, then the task `heartbeat` lets it blink again, and `blink` does the same with LED0. One blink of LED1 is selected, and the box at the pointer tells where `heartbeat` waits at that time. Most of the spikes are the current of the debug probe](screenshot.png)

- **Current**, average, charge and energy, measured by a kit which has the Advanced Energy Monitor (AEM), see
  [the kits](#requirements). This works with any program on it, also one without the HAL.
- **Tasks and interrupts** of a program which uses Embassy: when each one runs, and for how long.
- **Where each task waits**: the file and the line of the `.await` at which it is, below its name.
- **Sleep modes**: when the CPU is active, in EM1, or in EM2 or EM3. The chip really enters them while it's being watched.
- **What keeps the chip in EM1**: from when to when each timer, transfer or other part of the program doesn't let it enter EM2 or
  EM3.

The folder also has `waits.py`, which tells where the tasks wait in a terminal, for any program: see
[below](#where-each-task-waits).

## Quick start

Everything here is run in the root of the repository. This builds the blinky example, flashes it, and opens the page:

```sh
# SLSTK3401A kit (EFM32PG1B)
export PROBE_RS_CHIP=EFM32PG1B200F256GM48
cargo build -p examples --features slstk3401a --bin blinky
tools/live/live.py --flash target/thumbv7em-none-eabihf/debug/blinky
```

```sh
# SLSTK3701A kit (EFM32GG11B)
export PROBE_RS_CHIP=EFM32GG11B820F2048GL192
cargo build -p examples --features slstk3701a --bin blinky
tools/live/live.py --flash target/thumbv7em-none-eabihf/debug/blinky
```

LED1 blinks every 1.4 s, in the row `heartbeat`. While it's off, there is only the current of the sleeping chip: "Log" shows it. The
button BTN0 turns LED1 on instead, until it's pressed again: look for the rows `switch` and `GPIO_EVEN`. BTN1 turns the blinking of
LED0 on and off, in the rows `blink` and `GPIO_ODD`. Ctrl-C in the terminal stops the script, and the program keeps running.

Reading the events needs current too, for this program about 50 µA on average. The row `Debug probe` shows when that happens, and the
plot what it costs. "Without probe" hides it, see [below](#accuracy).

If both kits are connected, also set `PROBE_RS_PROBE`, see [below](#usage).

## Requirements

- A J-Link debug probe, such as the one of a kit. Other probes don't work: the script uses the library of the J-Link tools.
- For the current: a Silicon Labs kit with the Advanced Energy Monitor (AEM), the part of its debug probe which measures the
  current of the chip. The power switch of the kit has to be in the position "AEM". Without it, the script says that the probe
  can't measure the current, and the page shows the other rows: the tasks, the interrupts, the sleep modes, and what keeps the
  chip in EM1. Those are then placed by the clock of the computer, which is a few milliseconds off, and still exact against
  each other.
- The [J-Link tools](https://www.segger.com/downloads/jlink/), with `JLinkExe` in the `PATH`
- Python 3.12 or newer, without any packages, and `nm`. Where the tasks wait also needs `readelf`, which comes with it
- `probe-rs`, only for `--flash`
- It was only tested on Linux.

The kits of the families which the HAL supports:

| Family                 | Kit                               | Advanced Energy Monitor | Script tested with it |
|------------------------|-----------------------------------|-------------------------|-----------------------|
| EFM32PG1B, EFM32JG1B   | SLSTK3401A                        | Yes                     | Yes                   |
| EFM32PG12B, EFM32JG12B | SLSTK3402A                        | Yes                     | No                    |
| EFM32GG11B             | SLSTK3701A                        | Yes                     | Yes                   |
| EFM32GG12B             | Thunderboard EFM32GG12 (SLTB009A) | No                      | No                    |

The script without the current was tested on the SLSTK3401A, with its measurement left unused, and never with another J-Link
or with the Thunderboard. A kit with the monitor can also measure another board, which gets its supply from the kit's `VMCU`
pin: the user guide of the kit describes that, and it was never tried with the script.

## Usage

```
tools/live/live.py [--flash] [--port N] [--no-browser] [--no-waits] [<elf>]
```

| Argument       | Effect                                                                            |
|----------------|-----------------------------------------------------------------------------------|
| `<elf>`        | The program which runs on the chip. Without it, the page only shows the current   |
| `--flash`      | Flash and start this program first. Leave it out if this build is already running |
| `--port N`     | Port of the page, 8537 by default. It can only be opened on this computer         |
| `--no-browser` | Don't open the page. The script prints its address                                |
| `--no-waits`   | Don't read where the tasks wait, which makes a read about 3 ms longer             |

These environment variables select the kit. They are the same as for the tests:

| Variable         | Value                                                                                          |
|------------------|------------------------------------------------------------------------------------------------|
| `PROBE_RS_CHIP`  | The part number of the chip, `EFM32PG1B200F256GM48` by default                                 |
| `PROBE_RS_PROBE` | The debug probe, if there is more than one, as `probe-rs list` shows it: `1366:1015:000440...` |
| `PROBE_RS_SPEED` | Speed of the debug probe in kHz, 2500 by default. More doesn't help: its USB side is slower    |

Only one program can use a debug probe at a time: stop the script before `cargo run`, `cargo test` or `probe-rs`. To watch two kits
at once, start the script twice, with another `PROBE_RS_PROBE` and `--port`.

### From another project

The script also works as the runner of cargo, which passes the ELF file as the last argument. With this in the
`.cargo/config.toml` of a project, `cargo live` builds the program, flashes it, and opens the page:

```toml
[alias]
live = [
  "run", "--features", "profile",
  "--config", "target.thumbv7em-none-eabihf.runner=['python3', '/path/to/efm32-s1-hal/tools/live/live.py', '--flash']",
]
```

- The runner has to be a list here if the usual `runner` of the project is one, and a string if that's a string.
- Arguments of the script come after `--`: `cargo live -- --port 9000`.
- An editor only needs a task which runs `cargo live`. The script closes the debug probe properly when the task is stopped, or
  when its terminal is closed.
- **Versions:** the script and the HAL of the program have to agree on the format of the events. The script checks that first, and
  says which format the program has if it can't read it. So take the script from the version of the HAL which the program is built
  with. The package on crates.io has it too: cargo keeps it under `~/.cargo/registry/src/`, and for a git dependency under
  `~/.cargo/git/checkouts/`. `cargo metadata` tells the folder of the HAL in both cases.

## Your own program

It needs the `embassy-executor`, and the features `profile` and one of `efemb-timdrv-*` of the HAL. `profile-trace` instead of
`profile` is enough for the tasks, the sleep modes and what keeps the chip in EM1, and `profile-interrupts` adds the
interrupts. Start the trace right after `init()`:

```rust
use efm32_s1_hal::profile;

static TRACE: profile::TraceBuffer<512> = profile::TraceBuffer::new();

let p = efm32_s1_hal::init(Default::default());
profile::start_trace(&TRACE);
```

- **Tasks** have the name of their function, with as much of its path as it takes to tell them apart: `buttons::task` and
  `display::task`. The first 16 tasks which run have their own rows, and the others share one.
- **Where the tasks wait** comes from the debug information of the program (`debug = 2`, which a dev build has). It needs
  no code, and no other feature. Without the debug information, the script says so, and the page shows the rest.
- **Interrupts** only have a row if they are bound with `bind_interrupts!`.
- **A program which hangs:** a task or an interrupt handler is in the trace from the moment it starts. So the one which never
  ends is the newest bar which is still open, above the ones which it has interrupted. A handler which isn't bound with
  `bind_interrupts!` has no bar: then the open bar is the task which it has interrupted, or the CPU seems to sleep.
- **Sleep modes:** the chip only enters EM2 and EM3 with `deep_sleep: true` in the `Config` of the HAL, as in the
  [blinky](../../examples/src/bin/blinky.rs). It stays in EM1 while something needs the high frequency clocks, such as a transfer.
  The rows under "Keeps it in EM1" show from when to when each of them needs the clocks, also while the CPU is active. So the chip
  sleeps in EM1 wherever one of these rows has a bar, and they also tell how long a transfer takes. A program can ask for the same
  with `emu::blockers()`.
- **Buffer:** an event takes a word of 4 bytes, and a wake-up in which one task runs takes 3 or 4 words, and one or two more for
  each interrupt. The length is a power of two. The script reads the buffer at least twice per second, if the CPU wakes up that often,
  and more often if it fills up faster. If the page says that the buffer is too small, make it larger. A larger one also
  leaves the script more time when the computer or the debug probe is slow for a moment.
- **Busy programs:** the debug probe reads about 15 000 words per second. A program which writes more than that for longer loses
  events, whatever the size of the buffer is, and the page says so.

## The page

| Row                          | Shows                                                                                     |
|------------------------------|-------------------------------------------------------------------------------------------|
| Current                      | The average of each pixel as a line, and the lowest and highest values behind it          |
| CPU                          | Active (EM0), EM1, or EM2/EM3                                                             |
| Tasks (green)                | One row for each task, with its name and where it waits. Its copies are numbered          |
| Interrupts (orange, smaller) | One row for each interrupt, with the name of its vector                                   |
| Keeps it in EM1 (grey)       | One row for each timer, transfer or guard, for as long as it doesn't allow EM2 and EM3    |
| Debug probe                  | When the script was reading the events, which needs extra current. See [below](#accuracy) |

The shortest bars are two pixels wide, so that they can be seen. Point at one for its real length.

A reason is a timer, a DMA channel, a USART, UART, LEUART or I2C, the number of `WakeGuard`s, a CPU clock which is too slow for
deep sleep, or that `Config::deep_sleep` is off. Its bar starts and ends where the program does, also while the CPU is active.
A driver which works over DMA has a row for itself and one for each of its channels, for as long as that one runs.
A sleep in EM1 which is shorter than 1000 cycles isn't shown.

| To do this               | Do this                                                                                  |
|--------------------------|------------------------------------------------------------------------------------------|
| Pause the view           | Space, or the button "Live". The data still arrives                                      |
| Stop reading the chip    | "Record": while it's off, nothing new arrives, and the debug probe leaves the chip alone |
| Start with an empty page | "Clear"                                                                                  |
| Zoom                     | Scroll, or `+` and `-`. The buttons have fixed lengths                                   |
| Move in time             | Drag the bar with the times, scroll sideways, or use the arrow keys                      |
| Measure a part           | Drag across the plot: the values at the top are the ones of this part. Esc ends it       |
| Change this part         | Drag one of its two markers. Or hold Shift and click: the closer marker comes there      |
| Find this part again     | "Show selection", or the arrow at the edge of the plot, when the view has moved on       |
| See the sleep current    | "Log"                                                                                    |
| Hide the debug probe     | "Without probe": all the values are without its current then, see [below](#accuracy)     |
| See exact values         | Point at them                                                                            |
| See where a task waits   | Below its name. Point at the name for all the lines, or into its row for another time    |
| List all run times       | Open the table at the bottom                                                             |

The first value at the top tells what all the others and the table are about: the visible time, or the selected one, which then
has a blue line next to it. A selection stays until it's ended, also while "Live" moves the view on, and the values stay its ones.

The markers snap to the start or the end of a bar, first of one in the row of the pointer, then of any other. The box next to the
pointer names it, such as "start of LETIMER0". So to measure the period of an interrupt, drag along its row from one bar to the next.
A bar which is too short on the screen only has a start: zoom in for its end. Hold Ctrl to put a marker anywhere.

Below the name of a task is the `.await` at which it waits, as its file and line. Its function often only calls another one,
so that's the innermost `.await` in the code of the program itself. Point at the name for all of them, from the function of
the task down into the HAL, as [`waits.py`](#where-each-task-waits) prints them. Both are about the end of the view, which is
now while "Live" is on. Point into the row of a task for where it waited at that time. A task which waits, and never runs, has
a row too: that's often the one which somebody is looking for.

The script reads this while the CPU sleeps or waits to be read, and only for the tasks which ran since it asked them. A task
which runs a hundred times in a second is asked a few times in a second. So the box next to the pointer says "waits at" if the
task didn't run since it was read, and "was last seen waiting at" if it did: most tasks wait at the same place again.

"Open in Perfetto" shows the selected part, or everything if nothing is selected, at [ui.perfetto.dev](https://ui.perfetto.dev),
for example to search in it. The recording is handed over within the browser, and isn't uploaded. "Save" writes the same to a file.
Both contain the current as the page shows it, so with "Without probe" the corrected one.

The page keeps the last 30 minutes. After it's loaded again, it still has the last 10. "Clear" and "Record" apply to all the pages
which are open, and to the ones which are opened later.

## Accuracy

- **Debug probe:** the chip can only be read while its debug hardware is powered, which costs 1 to 3 mA and keeps it out of EM2 and
  EM3. So the script comes right after a wake-up, and only for as long as it has to: about 6 to 10 ms once per second for the
  blinky, and up to 50 ms several times per second for a busy program. If it doesn't know when the CPU wakes up next, it tries for
  about 3 ms, 30 times per second. That's the case if no task waits for a time, and the time driver is the RTCC or runs at 1 kHz.
- **Without probe:** this button is off at first. While it's on, that current isn't shown, and all the values are without it. The
  script finds in the samples when the current rose and dropped during a sleep in EM2 or EM3, and replaces them with the sleep
  current right before or after. So the line is flat there. If the probe was powered for the whole sleep, that's the usual current
  of the last sleeps instead. Nothing is replaced in the first sleeps of a recording, as long as none of them has told how much a
  sleeping chip needs. The chip needs the current of an active CPU only until it would have fallen asleep.
- **Average:** with "Without probe", it's accurate to about 5 % or 2 µA, whichever is more. For a single wake-up, the error is up to
  0.2 µC on the EFM32PG1B and 2 µC on the EFM32GG11B. For exact values, leave out `<elf>`: the script doesn't access the chip at all
  then.
- **Programs without deep sleep:** the script reads whenever there are new events, for a busy program half of the time. The chip
  needs about 0.4 mA more meanwhile (EFM32PG1B with a crystal). "Without probe" can't remove that: it only knows the current of a
  sleeping chip.
- **Profiler:** with the feature `profile`, the measurement itself takes about 800 cycles of the core clock whenever the CPU
  wakes up for a task, and 200 for each interrupt. With only `profile-trace`, it's about 655 and nothing. That's the EFM32PG1B at
  19 MHz: the kits with their crystals need 20 to 45 % more cycles. The documentation of `profile` has the numbers.
- **Waiting:** when the script wants to read, the program waits for it before it sleeps: for up to about 50 ms until the script
  comes, then for as long as it reads, and 2 ms more, in which the script turns the probe off. About 3 ms of a read, and 5 at
  most, are for where the tasks wait, a few times in a second: `--no-waits` leaves that out.
  After the script was stopped, the program waits up to five more times within about 5 s.
- **The CPU is never stopped.** The memory of an EFM32PG1B can't be read while it sleeps in EM2 or EM3. So the script calls a
  program which it hasn't found yet, with a word in a register of the debug hardware. A program with a running trace looks at
  that register before it sleeps, which takes about 10 cycles, and then waits as above.
- **Times:** the rows match the current to about 0.1 ms, which is one sample. At the start, they can be off by up to 0.5 ms: the
  script first has to see three wake-ups which it doesn't disturb. If necessary, it leaves a few of them alone for that.
- **Crystal:** if the program uses one, the current rises 0.4 to 0.7 ms before the CPU is active, since the crystal starts first.
- **EFM32GG11B:** the spikes every 30 to 40 ms in EM2 and EM3 are no interrupts. That's the current of the sleeping chip, which
  it takes in bursts.

The EFM32PG1B, EFM32JG1B, and revision A of the EFM32PG12B and EFM32JG12B can lock up if they enter EM2 while the debug hardware is
powered and the LDMA is enabled (errata EMU_E209).

## Where each task waits

`waits.py` tells at which `.await` each Embassy task of the program on the chip waits at the moment. It's what the page shows
for a program with a trace, as a command: for any program, also one without the profiler, and for a script or a report.

```sh
tools/live/waits.py target/thumbv7em-none-eabihf/debug/blinky
```

```text
blink
   examples/src/bin/blinky.rs:81
      examples/src/bin/blinky.rs:139
         src/gpio/exti.rs:391  for efm32_s1_hal::gpio::exti::asynch::ExtiFuture
heartbeat
   examples/src/bin/blinky.rs:109  for embassy_futures::select::Select
      examples/src/bin/blinky.rs:104  for embassy_time::timer::Timer
      examples/src/bin/blinky.rs:129  for core::future::poll_fn::PollFn<embassy_sync::signal::{impl#2}::wait::{closure_env#0}>
main  has ended
switch
   examples/src/bin/blinky.rs:121
      examples/src/bin/blinky.rs:139
         src/gpio/exti.rs:391  for efm32_s1_hal::gpio::exti::asynch::ExtiFuture
```

Each line is an `.await`, and the lines below it are the ones inside the function which it waits for: `blink` waits in its line
81 for a function which waits in the line 139, for a function of the HAL which waits for an edge on a pin. The type at the end
is the first future which is no `async fn`. A `select` or a timeout has a line for each of its futures, and a `join` for the ones
which aren't done yet.

- **The program** needs its debug information (`debug = 2`, which a dev build has), and nothing else: no feature of the
  profiler, and no code. The debug information has the file and the line of each `.await`, and one byte of the memory tells at
  which one an `async fn` is. The chip and the probe are selected as for `live.py`, see [Usage](#usage).
- **The CPU is never stopped**, so the tasks go on while they are read. A task which runs at that moment is shown where it
  waited before. Each task is read twice: if it changed in between, it's read again, and the script says so if it never held
  still.
- **EFM32PG1B and EFM32JG1B:** their memory can't be read while they sleep in EM2 or EM3. The script waits for the moments at
  which the chip is awake, for up to 5 s (`--timeout`), and says which tasks it couldn't read. That works for a program which is
  awake for some ms at a time. One which only wakes up for a moment needs a trace of the profiler: the feature `profile-trace`,
  and `profile::start_trace`, as for the live view. It then waits for the script before it sleeps, for as long as that reads,
  which is about 10 ms for each task.
- **Limits:** the layout of the debug information is no promise of the compiler, and the memory of the tasks none of Embassy.
  The script was tested with Rust 1.99 and `embassy-executor` 0.10, on the two kits above, and never on the other families. It
  can't look into a future which somebody wrote by hand, such as the `poll_fn` above.

## Problems

| Message                                                 | What to do                                                             |
|---------------------------------------------------------|------------------------------------------------------------------------|
| There is more than one J-Link                           | Set `PROBE_RS_PROBE`                                                   |
| Can't open the J-Link, or can't connect to the chip     | Stop other programs which use it. Check the cable and the power switch |
| The target doesn't respond (`probe-rs`)                 | Run `probe-rs read --connect-under-reset b32 0 1`, then try again      |
| The program has no trace                                | Build it with the feature `profile`, and call `profile::start_trace`   |
| The interrupts have no rows                             | Build it with the feature `profile`, or with `profile-interrupts`      |
| The page doesn't tell where the tasks wait              | Build it with `debug = 2`, and check that `readelf` is installed       |
| The trace has another format                            | Use the scripts of the version of the HAL which the program uses       |
| No events yet                                           | Use `--flash`: another program may be on the chip                      |
| The program on the chip is another version              | Use `--flash`                                                          |
| Something else runs on the chip, such as its bootloader | Press the reset button. It can happen on the EFM32GG11B after a reset  |
| The TraceBuffer of the program has no room for events   | Give it a size, such as `TraceBuffer<1024>`                            |
| Events lost: the buffer is too small                    | Make the `TraceBuffer` larger                                          |
| Events lost: more than the debug probe can read         | The program has to wake up less often while it's being watched         |
| Events lost: the debug probe answered too late          | Check the USB connection of the kit: its cable, or a hub               |
| Events lost: this computer was too busy                 | Other programs kept the script from running. A larger buffer helps     |
| Events lost: the chip was asleep                        | A larger `TraceBuffer` leaves the script more time                     |
| The plot has a gap                                      | The terminal of the script says why, see below                         |
| Can't use port 8537                                     | Choose another one with `--port`                                       |

The probe of a kit only keeps its newest samples of the current, 26 or 41 ms of them, and the program only as many events as its buffer has room for. So
the plot has a gap, and events may be lost, whenever the script can't fetch them in time. It then says in its terminal what it
waited for:

| The terminal says                                                          | Cause                                                                   |
|----------------------------------------------------------------------------|-------------------------------------------------------------------------|
| the J-Link took ... ms to hand them over                                   | The USB connection of the kit: its cable, or a hub                      |
| the script didn't ask for ... ms, of which it waited ... ms for the J-Link | A read of the chip which took too long: mostly the USB connection too   |
| the script didn't ask for ... ms, ... this computer was busy               | Other programs kept the script from running                             |
| the kit didn't send them                                                   | The kit itself                                                          |
| ... events are lost: the program wrote ... words ... since the read before | The sentence after it, which the page has in a few words                |

For lost events, the script tells a buffer which is too small from a read which came too late: it measures how late it came, how
long a read took, and how much of that it waited for the J-Link. It can't tell a slow USB connection from a computer which
stopped the script in the middle of such a wait.

## How it works

- `live.py` reads the current and the events with the library of the J-Link tools, converts them to a common time, and serves the
  page. The class `Trace` describes how the two clocks are aligned.
- `live.html` is the whole page. It gets the data from the script while it runs, so it can't be opened as a file.
- `waits.py` reads the debug information as `readelf` prints it. The future of an `async fn` is a type with a variant for each
  `.await`, which has its file and line, and the type which it waits for. The memory of the tasks of a function is a static
  `POOL` of Embassy's `TaskStorage`, which has the future. The class `Memory` describes how a chip is read which may sleep.
  `live.py` uses the same debug information. It reads the tasks while the CPU sleeps, and the events tell which of them ran
  meanwhile: see `Trace.look`.
- [`src/profile/trace.rs`](../../src/profile/trace.rs) writes the events on the chip, and describes their format. The format has
  a version, which is part of the name of a symbol in the program. If it changes, `live.py` and `testsuite/tests/profile.rs`
  have to change too.
