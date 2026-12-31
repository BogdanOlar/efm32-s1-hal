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

## What exists today

One Cargo feature, `profile`, which needs an Embassy time driver. It takes the trace hooks of `embassy-executor`.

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

Measured on 2026-12-31 on both kits with their crystals, the EFM32PG1B at 40 MHz and the EFM32GG11B at 50 MHz. All the
numbers are cycles of the core clock which the profiler adds to a program without the feature. At 40 MHz, 1000 cycles are
25 µs.

A **round** is one turn of the executor in which one task runs: it wakes up, polls the task and goes idle, which are four
hooks. Each further task of the same turn adds its two.

|                                                         | EFM32PG1B | EFM32GG11B |
|---------------------------------------------------------|-----------|------------|
| A round                                                 | 890       | 980        |
| A round, with a running trace                           | 1120      | 1260       |
| An interrupt during a task                              | 260       | 290        |
| The same, with a running trace                          | 340       | 380        |
| An interrupt which wakes up the CPU                     | 360       | 430        |
| The same, with a running trace                          | 580       | 660        |
| A start or an end of something which keeps it in EM1    | 80        | 100        |
| The same, with a running trace                          | 175       | 205        |

- The numbers change by about 20 cycles from one build to the next, with where the code ends up in the flash. The release
  profile, and the time drivers with the RTCC, give the same.
- The EFM32PG1B needs 15 to 20 % fewer cycles at 19 MHz (730 and 910 for a round), where its flash has no wait state.
- For the demo program of the [gaps](#gaps), that's about 2 % of all the cycles at 40 MHz. An estimate, from how many of each
  event it has in a second.

**The parts.** The same program, with parts of the profiler compiled out. EFM32PG1B, cycles for a round and for an interrupt
during a task, and the flash of a release build. The EFM32GG11B needs 3 to 18 % more cycles, and as much flash:

| What is compiled in                                | Round | Interrupt | Flash  |
|----------------------------------------------------|-------|-----------|--------|
| Only the hooks of the executor, all of them empty  | 60    | 0         |        |
| Totals of the CPU (`stats()`)                      | 320   | 0         | 1.8 KB |
| Time of each task (`tasks()`)                      | 525   | 0         | 2.3 KB |
| Both                                               | 680   | 0         | 2.6 KB |
| Totals, and the interrupts                         | 325   | 175       | 2.4 KB |
| Both, and the interrupts                           | 685   | 215       | 3.3 KB |
| Only the trace, running                            | 930   | 0         | 4.6 KB |
| The trace and the interrupts, running              | 935   | 230       | 5.7 KB |
| Everything, trace not started (today's `profile`)  | 890   | 260       | 6.1 KB |
| Everything, trace running                          | 1120  | 340       | 6.6 KB |

- Calling `stats()`, `tasks()` and `reset()` adds 2.4 KB of flash to each row, mostly for the conversions to a `Duration`.
- RAM: 704 bytes, plus 4 bytes for each word of the trace buffer, whose length the program chooses. Of these, 384 are the
  16 tasks, 120 the header of the trace, and 72 the executors which can interrupt each other. The switches of this
  measurement didn't remove any of it.
- What every hook needs at least, measured by itself: 8 cycles for an empty critical section, 11 to read the cycle counter,
  21 to 34 for the time of the time driver, 7 for the flag of the EMU which tells a wake-up from EM2.

**Interrupt latency.** The hooks run with the interrupts off, except while the program waits for the script. The longest
of these sections, with a running trace:

|                                                          | EFM32PG1B | EFM32GG11B |
|----------------------------------------------------------|-----------|------------|
| A hook, most of the time                                 | 220–320   | 260–350    |
| The start of a task, with 16 tasks                       | 375       | 415        |
| Going idle after a change of what keeps the chip in EM1  | 580       | 660        |
| `reset()`                                                | 330       | 335        |
| `stats()`                                                | 120       | 125        |
| `tasks()`: 16 sections, each of                          | 100       | 110        |

For comparison: the time driver with LETIMER0 has sections of up to 630 cycles (measured on 2026-12-28). Until 2026-12-31,
`stats()` took 1770 cycles (EFM32PG1B) or 1990 (EFM32GG11B), and each section of `tasks()` 1170 or 1300: they converted
their numbers in the critical section. The test `latency` in `testsuite/tests/profile.rs` checks the three.

**Reading.** The probe needs about 60 µs for each word, whatever its speed is, and the debug hardware 1 to 3 mA while it's
powered. On the EFM32PG1B the RAM can't be read in EM2, so the program waits for the script before it sleeps when a read is
due: up to 50 ms, and for as long as the read takes.

The program which measured this isn't in the repository yet: a test which calls the hooks as the executor does, and switches
in the profiler which a variable of the build sets.

## Gaps

Where the code doesn't follow the principles yet:

- **Principle 1, each part by itself.** There is one feature for everything. A program which only wants `stats()` pays 890
  cycles for a round instead of 320, and 6.1 KB instead of 1.8.
- **Principle 1, a part which is off costs nothing.** The trace which was never started costs 200 cycles for a round, 50 for
  an interrupt, 80 whenever something starts or stops to keep the chip in EM1, and 2.8 KB of flash.
- **Principle 1, the timeline alone.** It's built on the counters, so it costs 930 cycles for a round without them, almost
  as much as with them.
- **Principle 1, the price is known.** The numbers above are from a measurement by hand. Nothing checks them, and the
  profiler doesn't tell its own share.
- **Principle 2, cycles.** The cost comes with the hooks, not with what they count: each of them takes 180 to 320 cycles,
  and the operations which it can't do without take 20 to 60. The rest is what the parts share: the state behind a
  `RefCell`, the executors which interrupt each other, checks of indexes, sums of 64 bits.
- **Principle 2, interrupt latency.** The hooks keep the interrupts off for up to 580 cycles (660 on the EFM32GG11B), which
  are 15 µs at 40 MHz. Only the sections of the three functions above have a test.
- **Principle 3.** Tier 1 only works with a J-Link and the library of its vendor. A board with another probe gets tier 0.
  Tier 0 has no answer for the questions about the interrupts, about a section of the code, and about late tasks.
- **Principle 4.** The timeline loses events when the computer is slow. A demo program with seven tasks, a display and touch
  pads writes 2900 to 3400 words per second into a buffer of 1024: that's 0.3 s of room. On an idle computer, five runs of 40
  to 85 s lost nothing. With all of its cores busy, a run of 42 s had two gaps. The gaps are shown, but the user can't choose
  to wait instead.
- **Principle 5.** Where a task waits isn't shown. Tasks are told apart by their address, and named by the script.

## Open decisions

None of these is decided. Each has a recommendation, which is only that.

**Which parts can be selected, and how.**

- Cargo features for the parts (counters of the CPU, time of each task, interrupts, timeline), so that a part which is off
  isn't compiled. This is what principle 1 asks for.
- A mask at runtime for the kinds of events in the timeline, which the script can change from the page: costs a check for each
  event, and lets a user look closer without flashing again.
- Recommended: both, the features first. The measurement of 2026-12-31 says where the split goes: along the hooks. The
  totals of the CPU are the hooks of the executor (320 cycles for a round), the time of each task the hooks of the tasks
  (360 more), the interrupts their own two (175 to 260 for each interrupt, and nothing for a round), and the trace
  comes on top of whichever of them are there.
- The same measurement says that splitting isn't enough: a hook takes several times as long as what it has to do. So the
  hooks get cheaper first, with the same program measuring each step, and the trace gets its own path which needs no counters.
  How far that goes isn't known: the floor of 60 cycles for a round and the basic operations above are all there is.

**How the cost is reported.**

- A test on the chip which measures the cycles for each poll and each interrupt, for every combination of the parts, and fails
  if the documentation names other numbers.
- Counters of the profiler's own events, so that `stats()` can tell its share of the active time.
- Recommended: both. The second one is what makes the numbers true "in the context of the other parts", in the program of the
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
