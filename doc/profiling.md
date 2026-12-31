# Profiling: goals and design

What the profiling of this HAL is for, which rules it follows, what it can do today, and what isn't decided yet. This
document changes as we learn: the [history](#history) at the end says when and why. How to use what exists is in the docs of
the `profile` module and in `tools/live/README.md`, not here.

Each statement below is one of these:

- **Decided**: agreed, and the code has to follow it. If the code doesn't, that's a gap, listed under [Gaps](#gaps).
- **Proposed**: a suggestion which nobody has agreed to yet.
- **Today**: what the code does, measured or read from it.

## Why

A program on this HAL should be able to tell what it's doing at any point in time, in a form which leads to an action. Three
reasons:

1. **Finding faults in a system which has grown.** With many tasks, interrupts and drivers, it's hard to see what happens when
   something goes wrong: who ran, who waited, what kept the chip awake.
2. **Guiding the design**, of the application and of the HAL itself. Does this driver work the way it was meant to? Does it
   have effects on the rest of the system which nobody intended? Two such effects in this HAL: a `Timer` which kept the chip
   in EM1 for as long as it existed, and an interrupt flag which woke a task 53 times in 2 ms.
3. **Bridging the gap between the source and the machine code.** Async Rust leaves much of the work to the compiler and to
   the executor. The code which runs is heavily optimized and looks little like the code which was written: an `async fn` is a
   state machine, most functions are inlined. A breakpoint in a function is often not possible, and stopping the CPU changes
   what the peripherals do. So the profiler has to answer in the terms of the source: this task, this interrupt, this `.await`.

## Principles

### 1. You don't pay for what you don't use (decided)

The rule of Rust, and the one thing which is certain. For the profiler it means:

- **Without profiling, nothing.** A build without it has none of its code, none of its RAM, and no extra cycle anywhere, also
  not in the interrupt handlers of `bind_interrupts!` or in `emu`. The trace hooks of `embassy-executor` stay free for another
  tracer.
- **Each part by itself.** A user selects the parts which they're willing to pay for. A part which is off costs nothing: not
  only "isn't shown", but isn't compiled, or isn't executed.
- **The price is known.** Each part says what it costs, and the number is accurate for the combination which is enabled. The
  parts share work, such as reading the time or the critical section, so their costs don't simply add up: the cost of a
  part is the difference which it makes in that combination.

### 2. The cost has more than one currency (proposed)

Cycles for each event are only one of them. The others matter as much, to different users:

| Currency            | What it is                                                          | Who cares                               |
|---------------------|---------------------------------------------------------------------|-----------------------------------------|
| Cycles              | for each poll of a task, each interrupt, each sleep                 | everybody                               |
| Interrupt latency   | the longest time for which the profiler keeps the interrupts off    | UART without DMA, anything with a limit |
| RAM                 | the counters, and the buffer of the trace                           | the parts with 32 KB                    |
| Flash               | the code                                                            | small parts, bootloaders                |
| Current             | of the cycles above, and of the debug hardware while a probe reads  | whoever measures the current            |
| Exclusive resources | the trace hooks of the executor, the cycle counter of the core      | whoever uses another tracer             |

The cost is documented in all of them, checked by a test where a test can measure it, and reported by the profiler itself
at runtime where that's cheap (how many events it handled, so that cycles and charge can be calculated).

### 3. It works without the kit (decided), in tiers (proposed)

The current measurement of the development kits is the best source there is, since it costs the program nothing. But most
users won't have their product on a kit. So every question below needs an answer which doesn't rely on it, even if a rougher one:

| Tier | Hardware                              | What the program can rely on                                         |
|------|---------------------------------------|----------------------------------------------------------------------|
| 0    | none: a product, a board with a UART  | counters on the chip, which the program logs or sends by any means   |
| 1    | any debug probe                       | tier 0, and a timeline which a computer reads from the RAM           |
| 2    | a kit which measures the current      | tier 1, and the current next to the timeline                         |

A higher tier adds something, and never is a requirement for a lower one.

### 4. Exact totals, and a timeline which is honest (proposed)

There are two kinds of data, with different promises:

- **Counters on the chip** (time awake and asleep, time of each task, longest poll, number of wake-ups): they are exact, never
  lose anything, and need no computer. They answer "how much".
- **The timeline** (which event at which moment): it answers "when, and in which order". It's best effort, because a
  computer has to fetch it, and it can be slower than the program. It may lose events, but it must say where: a gap is
  shown as a gap, never as silence. Whether the program may instead wait for the reader is the user's choice (see
  [Open decisions](#open-decisions)).

### 5. Answers are in the terms of the source (proposed)

Names of tasks with their modules, names of interrupts, names of what keeps the chip in EM1, and where possible the file and
line. The debug information of the program has most of that already, so the chip doesn't have to store or send it: the
computer looks it up.

### 6. The program still behaves like itself (today, to keep)

The chip still enters EM2 and EM3 while it's watched, and the timings change by no more than the documented cost. A tool
which keeps the chip awake to watch it would hide exactly what reason 2 is after.

### 7. Tools which one person can maintain (decided)

A script and a page in the browser, with the standard library of Python only. No plugin for an editor: a task of the editor
which starts the script does the same. What can be left to existing tools is left to them (Perfetto for long recordings).

## The questions

What a user should be able to find out, and whether they can today:

| Question                                                         | Today                                                                  | Tier |
|------------------------------------------------------------------|------------------------------------------------------------------------|------|
| Why doesn't the chip enter EM2?                                  | yes: `emu::blockers()`, and from when to when in the live view         | 0, 1 |
| How long is the CPU active, asleep, in deep sleep?               | yes, exact: `profile::stats()`                                         | 0    |
| Which task uses the CPU? What's its longest poll?                | yes, exact, for up to 16 tasks: `profile::tasks()`                     | 0    |
| How long do the interrupts take, in total and at most?           | only in the timeline. No counters for each interrupt                   | 1    |
| What happened when, and in which order?                          | yes, in the live view. It can lose events, and shows where             | 1    |
| How much current does the chip need, and for what?               | yes, by selecting a time span in the live view by hand                 | 2    |
| How much charge does this part of my code need?                  | no: the program can't mark a section                                   | 2    |
| How long does this part of my code take?                         | no, for the same reason                                                | 0    |
| Why did a task run late (time from its wake-up to its poll)?     | no                                                                     | 0, 1 |
| Where does each task wait: at which `.await`?                    | a prototype of a script, not part of the tools                         | 1    |
| What happened before a hang or a panic?                          | half: the last events are in the RAM, but only the live view reads it  | 1    |
| What does the profiler itself cost in my program?                | only as numbers in the documentation, for the whole of it              | 0    |
| Did my change make it worse?                                     | no: no report without a browser, nothing for CI                        | 0–2  |
| For how long are the interrupts off?                             | no                                                                     | 0    |

Not looked at so far: the use of the stack, and how full the queues and buffers of the drivers get.

## The features (decided)

Decided on 2026-12-31. Each part of the profiler has its Cargo feature, and a program only gets, and only pays for, the
ones which it enables:

| Feature              | What it adds                                                          | Hooks which it needs       |
|----------------------|-----------------------------------------------------------------------|----------------------------|
| `profile-stats`      | `profile::stats()`: how long the CPU is active, asleep, in deep sleep | of the executor            |
| `profile-tasks`      | `profile::tasks()`: time, longest poll and polls of each task         | of the executor, of tasks  |
| `profile-trace`      | `profile::start_trace()`: the timeline for the live view              | of the executor, of tasks  |
| `profile-interrupts` | tells the three above when the handlers of `bind_interrupts!` run     | of the interrupts          |
| `profile`            | all four                                                              |                            |

- **Each of the first three stands alone.** None of them enables another one. An item of the API only exists with its
  feature, and `reset()` with any of them.
- **`profile-interrupts` is a source, not a result.** By itself it does nothing. With it, the time of the handlers is active
  time for `stats()`, and they have their rows in the trace. Without it, an interrupt during a task still is part of the
  task, and one which wakes up the CPU is sleep until the executor runs. It has its own feature because it's the part which
  delays every bound interrupt, by 5 to 10 µs at 40 MHz.
- **The names follow the functions**: `profile-stats` for `stats()`, `profile-tasks` for `tasks()`, `profile-trace` for
  `start_trace()`.
- **Each feature states its cost**, in the documentation of the `profile` module.
- Any of them takes the trace hooks of `embassy-executor`, and needs a time driver of the HAL.
- Not features: switches at runtime instead of these. The code and a check for each event would stay in every build. A mask
  for the kinds of events of the trace can still come on top, see [Open decisions](#open-decisions).

## What exists today

The features above, since 2026-12-31. The trace doesn't have its own path yet: it still runs what the counters need to
find the task and the time, see [Gaps](#gaps).

- **`profile::stats()`, `profile::tasks()`, `profile::reset()`**: the counters. Active time from the cycle counter of the
  core (`DWT`), sleep from the time driver.
- **`profile::start_trace(&BUFFER)`**: the timeline. One word of 32 bits for each event in a ring buffer in the RAM: polls of
  tasks, interrupts which are bound with `bind_interrupts!`, sleeps and wake-ups, and each start and end of something which
  keeps the chip in EM1. The format has a version (3), in the name of a symbol which the script looks for.
- **`tools/live/live.py`**: reads the buffer through the debug probe and the current from the kit, and shows both on a page,
  in real time. It can record, and hand a recording to Perfetto. It needs the J-Link library of SEGGER, also for another
  board than a kit.
- **`tools/sample.py`**: a sampling profiler for any program, without any feature: it asks the probe where the CPU is, many
  times. It answers "in which function", which the rest doesn't.

### What it costs

Measured on 2026-12-31 by the test `testsuite/tests/profile_cost.rs`, on both kits, each with its internal oscillator at
19 MHz and with its crystal: the EFM32PG1B at 40 MHz and the EFM32GG11B at 50 MHz. All the numbers are cycles of the core
clock which the profiler adds to a program without it. At 19 MHz, 1000 cycles are 53 µs, and at 40 MHz 25 µs.

The EFM32PG1B at 19 MHz is the reference: its flash has no wait state there, and two builds give the same numbers to
within a few cycles. That's what the documentation of `profile` has, and what the test expects to within 7 %. With a wait
state, the same code takes more cycles, and how many more changes with where the code ends up in the flash: a turn of the
executor without the profiler took 174 to 192 cycles at 40 MHz in builds which only differed in a few lines of the test,
and 172 or 173 at 19 MHz.
The EFM32PG1B has one wait state above 25 MHz, and the EFM32GG11B one above 18 MHz and two above 36 MHz. For these, the
test only has a wide range.

A **turn** is one of the executor in which one task runs: it wakes up, polls the task and goes idle, which are four hooks.
Each further task of the same turn adds its two. The flash and the RAM are the ones of the blinky in a release build, of
which the demo program has its own numbers [below](#in-a-real-program). The RAM comes without the buffer of the trace, which
has 4 bytes for each word:

| Features                                                   | EFM32PG1B, 19 MHz | 40 MHz | EFM32GG11B, 19 MHz | 50 MHz | Flash  | RAM       |
|------------------------------------------------------------|-------------------|--------|--------------------|--------|--------|-----------|
| `profile-stats`                                            | 270               | 290    | 275                | 330    | 0.8 KB | 60 bytes  |
| `profile-tasks`                                            | 405               | 475    | 410                | 500    | 1.4 KB | 476 bytes |
| `profile-stats`, `profile-tasks`                           | 545               | 645    | 580                | 695    | 1.8 KB | 516 bytes |
| `profile-trace`, not started                               | 595               | 700    | 650                | 800    | 3.3 KB | 328 bytes |
| `profile-trace`, running                                   | 765               | 910    | 835                | 1040   | 3.9 KB | 328 bytes |
| `profile-stats`, `profile-trace`, running                  | 850               | 1010   | 915                | 1180   | 4.4 KB | 376 bytes |
| `profile-tasks`, `profile-trace`, running                  | 865               | 1060   | 945                | 1195   | 5.0 KB | 656 bytes |
| `profile-stats`, `profile-tasks`, `profile-trace`, running | 930               | 1135   | 1010               | 1290   | 5.3 KB | 696 bytes |
| `profile`, trace not started                               | 775               | 940    | 840                | 1045   | 6.1 KB | 704 bytes |
| `profile`, trace running                                   | 945               | 1160   | 1040               | 1315   | 6.7 KB | 704 bytes |
| `profile-interrupts` alone                                 | 130               | 125    | 135                | 150    | 0.7 KB | 12 bytes  |

Each further task of a turn costs next to nothing with `profile-stats` alone (10 cycles), 260 with `profile-tasks`, and up
to 340, or 400 while a trace runs, with all the parts.

`profile-interrupts` adds up to 20 cycles to a turn, and 0.7 to 1.4 KB of flash, depending on the other parts. For each
interrupt whose handler is bound, during a task:

| With                                    | EFM32PG1B, 19 MHz | 40 MHz | EFM32GG11B, 19 MHz | 50 MHz |
|-----------------------------------------|-------------------|--------|--------------------|--------|
| `profile-stats`                         | 165               | 165    | 175                | 200    |
| `profile-tasks`                         | 170               | 170    | 170                | 195    |
| `profile-stats`, `profile-tasks`        | 215               | 235    | 220                | 255    |
| `profile-trace`, running                | 210               | 230    | 220                | 250    |
| `profile`, trace not started            | 230               | 240    | 235                | 275    |
| `profile`, trace running                | 285               | 315    | 290                | 340    |

An interrupt which wakes up the CPU takes more than that, since the wake-up and the next sleep are accounted in it: 75
cycles more with `profile-stats`, 95 with `profile`, and 210 to 245 while a trace runs (EFM32PG1B at 19 MHz, and up to 360 on
the EFM32GG11B at 50 MHz). With only `profile-tasks` it takes less, since there is no task to account the time to.

- With `profile-trace`, a start or an end of something which keeps the chip in EM1 takes about 80 cycles, and 135 to 170
  while the trace runs (100 to 110, and 155 to 205, on the EFM32GG11B at 50 MHz).
- Calling `stats()`, `tasks()` and `reset()` adds up to 2.4 KB of flash, mostly for the conversions to a `Duration`.
- The hooks are nearly all of it: with `profile` and a running trace, the four of a turn take 190 (end of a task), 270
  (idle), 220 (start of a poll) and 225 cycles (start of a task) on the EFM32PG1B at 19 MHz, of the 945 for the turn. The
  executor with empty hooks was measured at 60 cycles for a turn before the features existed.
- The release profile, and the time drivers with the RTCC, gave the same in the first measurement, which this test hasn't
  repeated.
- What every hook needs at least, measured by itself: 8 cycles for an empty critical section, 11 to read the cycle counter,
  21 to 34 for the time of the time driver, 7 for the flag of the EMU which tells a wake-up from EM2.
- The first two measurements of that day were made by hand, at 40 and 50 MHz, with a program which isn't in the
  repository: 280 cycles for `profile-stats` and 910 and 1120 for `profile`. They differ from the table by up to 5 %,
  which is what a build with a wait state can differ from the next one.

**Interrupt latency.** The hooks run with the interrupts off, except while the program waits for the script. The longest
of these sections is measured by the test too, with an interrupt at every moment of a turn in which the task is the last
one of 16 and something has started or stopped to keep the chip in EM1:

|                                                  | EFM32PG1B, 19 MHz | 40 MHz     | EFM32GG11B, 19 MHz | 50 MHz     |
|--------------------------------------------------|-------------------|------------|--------------------|------------|
| `profile-stats` alone                            | 80                | 90 to 100  | 80 to 90           | 95         |
| The other parts, without a running trace         | 230 to 265        | 240 to 280 | 225 to 270         | 260 to 320 |
| While a trace runs                               | 400 to 435        | 455 to 500 | 420 to 465         | 520 to 575 |

`reset()` keeps them off for 305 to 335 cycles, `stats()` for 115 to 125, and `tasks()` 16 times for 95 to 110, on both
kits and with both clocks: the test `latency` in `testsuite/tests/profile.rs` has a limit of 500 cycles for them.
The first measurement timed whole hooks instead, and so overstated the longest section as 580 cycles (660 on the
EFM32GG11B). For comparison: the time driver with LETIMER0 has sections of up to 630 cycles (measured on 2026-12-28).
Until 2026-12-31, `stats()` took 1770 cycles (EFM32PG1B) or 1990 (EFM32GG11B), and each section of `tasks()` 1170 or 1300:
they converted their numbers in the critical section.

**Reading.** The probe needs about 60 µs for each word, whatever its speed is, and the debug hardware 1 to 3 mA while it's
powered. On the EFM32PG1B the RAM can't be read in EM2, so the program waits for the script before it sleeps when a read is
due: up to 50 ms, and for as long as the read takes.

**How it's measured.** The test runs a task which yields in a loop, so each pass is a turn, then the same with a second
task, a pending interrupt with an empty handler, and a `WakeGuard` which is created and dropped. A build without the
profiler checks these four against constants, which the builds with the profiler subtract. For the single hooks, the
interrupt which wakes up the CPU and the longest section, the test calls the hooks itself, as an executor does. It logs
every number with `COST` in front. The flash and the RAM aren't checked by anything.

### In a real program

The demo program (`efm32-s1-demo`: seven tasks, a display, buttons and touch pads) is the nearest we have to what a user
does with the HAL. Since 2026-12-31 it has a feature for each part, a report of `stats()` and `tasks()` every 10 s
(`profile-report`), and a script which builds it with each set of the parts: `tools/profiler_cost.py pg1 --time`.

**Size**, as the difference to the demo without the profiler, for the SLSTK3401A. "Release" is `opt-level = "s"`, and
"dev" is `opt-level = 2`, which the demo's `cargo run-pg1` builds. Both have LTO:

| Features                                          | Flash, release | Flash, dev | With the report, release | RAM       |
|---------------------------------------------------|----------------|------------|--------------------------|-----------|
| `profile-stats`                                   | 0.8 KB         | 0.9 KB     | 2.6 KB                   | 60 bytes  |
| `profile-tasks`                                   | 1.2 KB         | 1.8 KB     | 2.7 KB                   | 476 bytes |
| `profile-stats`, `profile-tasks`                  | 1.7 KB         | 2.3 KB     | 4.0 KB                   | 516 bytes |
| `profile-trace`                                   | 3.3 KB         | 4.7 KB     |                          | 328 bytes |
| `profile-stats`, `profile-trace`                  | 4.0 KB         | 5.2 KB     | 5.7 KB                   | 372 bytes |
| `profile-tasks`, `profile-trace`                  | 4.3 KB         | 6.0 KB     | 5.8 KB                   | 656 bytes |
| `profile-stats`, `profile-tasks`, `profile-trace` | 4.7 KB         | 6.3 KB     | 7.1 KB                   | 692 bytes |
| `profile`                                         | 6.1 KB         | 7.8 KB     | 8.5 KB                   | 700 bytes |
| `profile-interrupts` alone                        | 0.7 KB         | 2.5 KB     |                          | 12 bytes  |

- The blinky gave the same RAM to within 4 bytes, and up to 0.6 KB more flash: the numbers hold for two programs.
- `profile-interrupts` adds 0.5 to 1.4 KB in the release build, more with the trace. In the dev build it's up to 1.5 KB
  next to other parts, and 2.5 KB alone.
- The report itself, with its task and its logs, is 1.4 to 2.4 KB and 64 bytes of RAM.
- On the SLSTK3701A, the parts with the trace need 0.4 to 0.6 KB more, and the rest the same.

**Time.** `stats().active` of a build with more parts, against the one with `profile-stats` alone, in ms for each 10 s.
The demo wakes up 310 times in a second. Each column is another build:

| Added to `profile-stats`           | SLSTK3401A, 40 MHz: dev | dev  | release | SLSTK3701A, 50 MHz: dev | dev  |
|------------------------------------|-------------------------|------|---------|-------------------------|------|
| Nothing: the active time           | 1350                    | 1348 | 2011    | 1342                    | 1326 |
| `profile-interrupts`               | 43                      | 47   | 28      | 12                      | 25   |
| `profile-tasks`                    | 31                      | 50   | 29      | 11                      | 38   |
| `profile-trace`, running           | 68                      | 72   | 81      | 35                      | 42   |
| `profile-tasks`, `profile-trace`   | 100                     | 86   | 86      | 37                      | 69   |
| All the parts                      | 161                     | 145  | 150     | 87                      | 96   |

- All the parts cost the demo 1.5 to 1.6 % of the time more than `profile-stats` alone on the EFM32PG1B, and 0.9 to 1.0 %
  on the EFM32GG11B. For each wake-up that's 1850 to 2070 cycles on the EFM32PG1B, where the test says 870 for a turn. The
  rest are the interrupts (about 375 in a second), what starts and stops to keep the chip in EM1 (810 times), and the turns
  in which the executor finds no task (about 400): counted from a trace of the demo on 2026-12-31, not by this
  measurement. The price list for a turn is less than half of the bill.
- The single parts can't be told apart this way. A build repeats its active time to within 1 ms (6 ms on the EFM32GG11B),
  but two builds with the same parts were 2 and 16 ms apart: with the wait states of the flash, the whole program takes
  more or fewer cycles with where its code ends up. So less than 20 ms means little, which is all a single part costs.
- The EFM32GG11B kit measures its pads with the capacitive sense module, with a fifth of the starts and stops of the
  other kit.
- What `profile-stats` takes itself can't be measured this way either, since nothing measures the demo without it: 0.2
  to 0.5 % of the time by the numbers of the test, depending on how many turns without a task there are.
- The release build of the demo is optimized for size, and active for 20 % of the time instead of 13.5 %.
- The EFM32PG1B ran in EM1 here, since a probe was attached for the logs, and the EFM32GG11B slept in EM2.
- What would tell the parts apart in a program is the profiler counting its own events, see the
  [open decisions](#open-decisions).

## Gaps

Where the code doesn't follow the principles yet:

- **Principle 1, the timeline alone.** `profile-trace` is built on what the counters need, so it costs 765 cycles for a
  turn without them, four fifths of everything. Not started, it still costs 595.
- **Principle 1, the price is known.** A test checks the cycles since 2026-12-31, for every set of the parts. The flash and
  the RAM are still measured by hand, and the profiler doesn't tell its own share in the program of the user.
- **Principle 2, cycles.** The cost comes with the hooks, not with what they count: one which has something to do takes 75 to 320 cycles,
  and the operations which it can't do without take 20 to 60. The rest is what the parts share: the state behind a
  `RefCell`, the executors which interrupt each other, checks of indexes, sums of 64 bits.
- **Principle 2, interrupt latency.** The hooks keep the interrupts off for up to 435 cycles while a trace runs (575 on
  the EFM32GG11B at 50 MHz), which are 23 µs at 19 MHz and 12 µs at 40 and 50 MHz.
- **Principle 3.** Tier 1 only works with a J-Link and the library of its vendor. A board with another probe gets tier 0.
  Tier 0 has no answer for the questions about the interrupts, about a section of the code, and about late tasks.
- **Principle 4.** The timeline loses events when the computer is slow. A demo program with seven tasks, a display and touch
  pads writes 2900 to 3400 words per second into a buffer of 1024: that's 0.3 s of room. On an idle computer, five runs of 40
  to 85 s lost nothing. With all of its cores busy, a run of 42 s had two gaps. The gaps are shown, but the user can't choose
  to wait instead.
- **Principle 5.** Where a task waits isn't shown. Tasks are told apart by their address, and named by the script.

## Open decisions

None of these is decided. Each has a recommendation, which is only that.

**Cheaper hooks, and a trace which needs no counters.**

- A hook takes several times as long as what it has to do. So the hooks get cheaper, with the same program measuring each
  step, and the trace gets its own path: a time and a word for each event. How far that goes isn't known: the floor of 60
  cycles for a turn and the basic operations are all there is.
- A mask at runtime for the kinds of events in the timeline, which the script can change from the page: costs a check for each
  event, and lets a user look closer without flashing again.
- The cost program is a test of the testsuite since 2026-12-31, so each step is measured the same way, and has to change
  the numbers of the documentation with it.

**How the cost is reported.**

- A test on the chip which measures the cycles for each poll and each interrupt, for every combination of the parts, and fails
  if the documentation names other numbers. Done on 2026-12-31: `testsuite/tests/profile_cost.rs`.
- Counters of the profiler's own events, so that `stats()` can tell its share of the active time.
- A check of the flash and the RAM, which no test on the chip can make: a script which builds a program with each set of the
  parts and compares the sizes. Done on 2026-12-31, in the demo program: `tools/profiler_cost.py` there, which also
  measures the time. Nothing compares its numbers with the documentation yet.
- Recommended: the counters. They are what makes the numbers true "in the context of the other parts", in the program of the
  user, and not only in a test.

**Losing events.**

- Fewer words: of the demo's words, a quarter to a third are pairs of a sleep and a wake-up which are less than 1000 cycles
  apart (the executor polls once more without a task), and which the script joins anyway. A fifth are interrupts, of which
  most start and end within 4096 cycles and could be one word. Without the first and with one word for the second, it's 2070
  instead of 3300 words per second (EFM32PG1B), or 1360 instead of 2900 (EFM32GG11B). This needs a new format.
- A reader which is late less often: on the busy computer, it only tried again 60 to 90 ms after a read which had failed,
  and it spends a quarter of its time asking for the current. Its own process for the probe would take the page out of the way.
- Waiting instead of losing, which the script turns on: the program then stops at a full buffer until it was read, as RTT does
  in its blocking mode. It changes the timing of the program, so it's never the default.
- Recommended: fewer words and a faster retry first, since they cost the program nothing. Waiting as an option after that.

**Tier 1 without the J-Link library.**

- The script uses that library because the current of the kits comes through it. `probe-rs` reads the RAM as fast (63
  instead of 56 µs for each word), so a reader on top of it would work with every probe which it supports, without the current.
- Not looked at yet: how such a reader finds the moments at which an EFM32PG1B can be read.

**Sections of the program.**

- `profile::mark`, or a guard, around a part of the code: its time on the chip (tier 0), in the timeline (tier 1), and its
  charge (tier 2).
- A mode of the script without a page, which runs for some time or between two marks, and writes a report as JSON: for CI,
  and for "did my change make it worse".

**Where a task waits.**

- The debug information has, for each `async fn`, its states with the file and the line of each `.await`. A script which reads
  one byte for each level of a task from the running program has shown that it works: all seven tasks of the demo in 7.6 ms,
  and nothing on the chip. The poll which ends could also carry the state in its event, which has 8 unused bits.

**After a hang or a panic.**

- The buffer of the trace already is a record of the last events. A command which reads it once from a stopped chip and prints
  the timeline would need no new code on the chip.

## What we don't want

- A plugin for an editor (principle 7).
- A copy of SEGGER SystemView or of Percepio Tracealyzer: they can show neither the sleep modes nor the current, which is what
  this chip is about.
- A profiler which is always on. It's a tool for development: a product may ship with tier 0, if its author decides so.

## Related work

Looked at on 2026-12-31. None of them replaces what's here, mostly because of the sleep modes and the current, but each has
something to learn from:

- **RustMeter** (`rustmeter-beacon`): the same hooks of the executor, sent over RTT or a UART, and shown in Perfetto. 1 to 8 µs
  for each event on a Cortex-M. To take from it: a transport which needs no probe, and their plan to control the chip from
  the computer.
- **`rtos-trace`, `systemview-target`**: a trait for tracers, with SystemView as a back end. To take from it: marks and names
  as an API which several tools could share.
- **RTT** (`rtt-target`, `defmt-rtt`): a channel which the computer can switch between dropping and blocking. That's the
  model for "wait instead of lose".
- **`cargo-rtic-scope`, `embedded-profiling`**: traces over ITM, and a trait for profilers. Both haven't changed for years. ITM
  needs a clock which must not run while the chip enters EM2 (errata DBG_E201), so it's not for us.
- **NXP LinkServer**: current measurement with triggers, a report as a file, `diagnose --json`, and a front end in an editor.
  To take from it: sections with a trigger, a report for CI, and a diagnosis of a debug link which doesn't work.

## History

- 2026-12-28: the feature `profile`, `tools/sample.py` and the live view.
- 2026-12-29: format 2 of the trace (one word for each event, since reading was the limit), then format 3 (an event whenever
  something starts or stops to keep the chip in EM1).
- 2026-12-30: the script no longer reads too late after a short read, which lost events on the EFM32GG11B.
- 2026-12-31: this document. Decided: you don't pay for what you don't use, the parts can be selected and each one states its
  cost, it has to work without the current measurement of a kit, and no plugin for an editor. Everything else is a proposal.
- 2026-12-31: the cost of each part, measured on both kits. The numbers of 2026-12-29 were right (1030 and 1250 cycles for
  a poll, with the 155 of the executor in them), but they hid that a trace which isn't started costs 200 of them, and that
  no part is cheap by itself.
- 2026-12-31: `stats()`, `tasks()` and `reset()` no longer convert numbers or read the clocks with the interrupts off: 120,
  100 and 330 cycles instead of 1770, 1170 and 520.
- 2026-12-31: decided, and done: a feature for each part, `profile-stats`, `profile-tasks`, `profile-trace` and
  `profile-interrupts`, and `profile` for all of them. `profile-stats` alone costs 280 cycles for a turn and 0.8 KB,
  instead of the 890 and 6.1 KB of everything (at 40 MHz).
- 2026-12-31: the cost program is a test, `testsuite/tests/profile_cost.rs`, which fails if the documentation of `profile`
  names other cycles than it measures. The documented numbers are the ones at 19 MHz now, where the flash has no wait
  state: with one, a build differs from the next one by up to 10 %, and no test can be strict.
- 2026-12-31: sizes and time measured with the demo program, as the nearest to a real one, which got a feature for each
  part and a script for it. Its sizes are the ones of the documentation now. All the parts cost it 1.5 % of the time on
  top of `profile-stats`, more than twice of what its wake-ups alone would.
