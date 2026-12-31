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

What it costs, on the EFM32PG1B, measured on 2026-12-29 with a task which only yields and an empty interrupt handler:

|                         | Without `profile` | With it | With a running trace |
|-------------------------|-------------------|---------|----------------------|
| Cycles for each poll    | 205               | 1030    | 1250                 |
| Cycles for an interrupt | 31                | 270     | 335                  |

- Flash: about 5 KB. RAM: about 0.7 KB, plus 4 bytes for each word of the trace buffer, whose length the program chooses.
  Estimated from the symbols of the blinky example on 2026-12-31, not measured against a build without the feature.
- Interrupt latency: not measured. All of the work happens in critical sections.
- Reading: the probe needs about 60 µs for each word, whatever its speed is, and the debug hardware 1 to 3 mA while it's
  powered. On the EFM32PG1B the RAM can't be read in EM2, so the program waits for the script before it sleeps when a read is
  due: up to 50 ms, and for as long as the read takes.

## Gaps

Where the code doesn't follow the principles yet:

- **Principle 1, each part by itself.** There is one feature for everything. A program which only wants `stats()` also pays
  for the time of each task, for the interrupts, and for the code of the trace. A program which only wants the timeline
  also pays for the counters. Only the trace has a switch at runtime, and that one works: 1030 or 1250 cycles.
- **Principle 1, the price is known.** There is one number for all of it, from one measurement by hand, on one chip. Nothing
  checks it, and nothing tells the cost of a part.
- **Principle 2.** RAM and flash are estimates, and the interrupt latency isn't known.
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
- Recommended: both, the features first. Before that, measure what each part costs, so that the split follows the cost and not
  the structure of the code.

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
