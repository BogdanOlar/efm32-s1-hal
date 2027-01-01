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

### 5. The timeline leads to an action (decided)

The goal of everything here is information which leads to an action, see [Why](#why). The timeline is looked at when
something goes wrong, so that's the case it's made for: what it shows then has to point at the cause, and at nothing
else. Each rule below follows from that, and so has every change of the format to be checked: what does the timeline show
if this goes wrong?

- **Whatever starts is in the timeline from then on**, decided on 2027-01-01. A poll of a task, an interrupt handler, a
  sleep, something which keeps the chip in EM1: each writes its word at the moment it starts. A word which only the end
  writes is missing for exactly the handler or the task which never ends, and the timeline then blames what ran before
  it: a handler which hangs looked like the task which it had interrupted.
- **Fewer words never come from working out a start afterwards.** An end may be left out where the next word tells it
  anyway, or change the word of its start into one for both, once it's there. A start may not wait for its end.
- **A gap is shown as a gap**, see principle 4: somebody who doesn't know that events are missing draws the wrong
  conclusion from the ones which are there.
- What has no hook can't follow this: an interrupt handler which isn't bound with `bind_interrupts!`, see [Gaps](#gaps).

### 6. Answers are in the terms of the source (proposed)

Names of tasks with their modules, names of interrupts, names of what keeps the chip in EM1, and where possible the file and
line. The debug information of the program has most of that already, so the chip doesn't have to store or send it: the
computer looks it up.

Its first part is decided, on 2027-01-01: where each task waits, as the files and lines of its `.await`s, from the debug
information and one byte of the RAM for each of them. It adds nothing to the program. A command tells it, and the live
view shows it in the row of each task.

### 7. The program still behaves like itself (decided)

The chip still enters EM2 and EM3 while it's watched, and the timings change by no more than the documented cost. A tool
which keeps the chip awake to watch it would hide exactly what reason 2 is after.

Decided on 2027-01-01: no tool stops the CPU. A halt of a few ms is a change which no documented cost covers: interrupts
come late, timeouts run out, and the other side of a bus sees a pause. A tool reads while the program runs, and what it
can't read like that, it says so. Where the chip can't be read at all times (the EFM32PG1B answers with zeros while it
sleeps in EM2 or EM3), the tool waits for a moment at which it can, or the program lends a hand with a part which the
user has enabled, as `profile-trace` does when it waits for the script.

### 8. Tools which one person can maintain (decided)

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
| Where does each task wait: at which `.await`?                    | yes: in the live view, and as a command (`tools/live/waits.py`)        | 1    |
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
| `profile-interrupts` | tells the first and the third when the bound handlers run             | of the interrupts          |
| `profile`            | all four                                                              |                            |

- **Each of the first three stands alone.** None of them enables another one. An item of the API only exists with its
  feature, and `reset()` with any of them.
- **`profile-interrupts` is a source, not a result.** By itself it does nothing, and next to `profile-tasks` alone neither:
  only `stats()` and the trace want to know when a handler runs. With it, the time of the handlers is active time for
  `stats()`, and they have their rows in the trace. Without it, an interrupt during a task still is part of the task, and
  one which wakes up the CPU is sleep until the executor polls a task. It has its own feature because it's the part which
  costs every bound interrupt 3 to 5 µs at 40 MHz.
- **The names follow the functions**: `profile-stats` for `stats()`, `profile-tasks` for `tasks()`, `profile-trace` for
  `start_trace()`.
- **Each feature states its cost**, in the documentation of the `profile` module.
- Any of them takes the trace hooks of `embassy-executor`, and needs a time driver of the HAL.
- Not features: switches at runtime instead of these. The code and a check for each event would stay in every build. A mask
  for the kinds of events of the trace can still come on top, see [Open decisions](#open-decisions).

## What exists today

The features above, since 2026-12-31. The trace doesn't have its own path yet: it still runs what the counters need to
find the task, see [Gaps](#gaps).

- **`profile::stats()`, `profile::tasks()`, `profile::reset()`**: the counters. Active time from the cycle counter of the
  core (`DWT`), sleep from the time driver.
- **`profile::start_trace(&BUFFER)`**: the timeline. One word of 32 bits for each event in a ring buffer in the RAM: polls of
  tasks, interrupts which are bound with `bind_interrupts!`, sleeps and wake-ups, and each start and end of something which
  keeps the chip in EM1. The format has a version (7), in the name of a symbol which the script looks for.
- **`tools/live/live.py`**: reads the buffer through the debug probe and the current from the kit, and shows both on a page,
  in real time. It can record, and hand a recording to Perfetto. It needs the J-Link library of SEGGER, also for another
  board than a kit. The row of a task also tells at which `.await` it waits.
- **`tools/live/waits.py`**: tells at which `.await` each task waits at the moment, as the files and lines from the task's
  function down into the HAL, for any program with its debug information. Nothing on the chip, see
  [below](#where-a-task-waits).
- **`tools/sample.py`**: a sampling profiler for any program, without any feature: it asks the probe where the CPU is, many
  times. It answers "in which function", which the rest doesn't.

### What counts as awake

Since 2026-12-31 the hooks follow what the CPU does, and no longer each call of the executor. This is what made them
cheaper, and it changed what the numbers mean in three places:

- **A poll counts from its first task on.** The executor of the thread mode polls once more without a task after most of
  its wake-ups, and after every interrupt which has woken up no task. For the profiler such a poll is nothing: no time, no
  word in the trace, and 20 to 100 cycles instead of a whole turn. Its time is part of the sleep around it. It still
  tells two things which nothing else may have told, and then it counts: that a sleep in EM2 or EM3 is over, and that the
  next sleep is of another kind than the last one. An interrupt handler which the profiler doesn't know can cause both.
- **The CPU stays awake as long as a task is ready.** The profiler counts the tasks which were woken up and not polled
  yet (the hook `task_ready_begin`). While there is one, the end of a poll or of an interrupt handler isn't a sleep: the
  time until the next poll is active, and neither a sleep nor a wake-up is counted or written. `Stats::wakeups` is the
  number of times the CPU woke up for a task now. Before, each turn of the executor was one, also for a task which
  another task had woken up.
- **The time driver is read where the result needs it**: for the words of a sleep and of a wake-up in a running trace, and
  for `stats()` around a sleep in EM2 or EM3. The time in EM1 is what's left of the total, so a wake-up from EM1 reads no
  tick with `profile-stats` alone.

What else changed with it: the state of the profiler isn't behind a `RefCell` any more, the cycle counter is only checked
for a debug probe which has switched it off where something starts to run, and a task keeps the time of its poll by
itself, so that no hook has to account for it. A wake-up for one task took 4 words of the trace instead of 6 with that, and 6
instead of 10 if an interrupt handler had woken up the task: none for the poll without a task, and none between the
handler and the task.

### The words of the trace

The probe reads about 60 µs for each word, so the number of words is what limits the trace, more than the cycles which a
word costs the program. Format 4, of 2026-12-31, had fewer of them for the same events, format 5, of 2027-01-01,
took one of its savings back, and format 6, of the same day, got it again in another way:

- **An interrupt handler has a word when it starts and one when it ends**, as a poll of a task has. In format 4 it was
  one word, which the end wrote, with the time for which the handler ran: a word less for each interrupt, and no trace
  of a handler which never ends. That's against [principle 5](#5-the-timeline-leads-to-an-action-decided),
  which that format led to. A test lets a handler look at the trace while it runs: the newest word is its own start.
- **The end of a handler or of a poll makes one word of the two, if it can** (format 6). The start has its word when
  it happens, as the principle wants it. The hook at the end then looks whether that word is still the newest one of
  the trace. If it is, and the handler or the poll took no longer than 2032 cycles, it changes that word into one of
  another kind, which stands for both: the 20 bits of the time are 13 for the start and 7 for how long it took. If
  something else was written in between, or if it took longer, the end has its own word, as before. A change of a
  word is a single store, so the probe reads either the start or the whole. The script reads a start which was the
  newest word again the next time, since it may have changed. What never ends stays a start.
- **What keeps the chip in EM1 comes as a whole only with a time stamp**, which is when the script knows nothing: at the
  start, and after it has lost words. After that, each start and stop has its event, and the script follows them. Before,
  the program also wrote the words which had changed at each sleep, and had to look whether they had.
- **A sleep tells its kind**: in EM1, or in EM2 or EM3, which is when the program waits for the script. The script took
  that from what kept the chip in EM1 before.
- **The ticks of a sleep and of a wake-up count from the one before**, and no longer from the last word with a whole
  tick, which then came every 256 ticks.

A wake-up for one task takes 3 or 4 words, and 4 to 6 if an interrupt handler has woken up the task: the time driver's
own handler is one of these. With format 4 the demo wrote 1940 words per second on the EFM32PG1B kit and 1560 on the
EFM32GG11B kit, of 3300 and 2900 before. With format 5 it wrote 2340 and 1845, of which 367 and 292 were the starts of its
interrupt handlers. Since the SPI over DMA has one interrupt and one user of EM1 for a transfer, it was 1920 and 1790.
With format 6 it was 1590 and 1320, and it's 1950 and 1380 since the SPI has the rows of its two channels again, next
to the one of its USART. On the EFM32PG1B kit, 76 % of the handlers and 38 % of the polls are one word, and on the
other one all the handlers and 65 % of the polls. The other handlers stop a timer, which is an event between their
start and their end, and the other polls start a transfer, are interrupted, or take longer, such as the ones which
draw. Nothing was lost in 53 and 70 s.

### Where a task waits

Since 2027-01-01. The debug information has, for the future of each `async fn`, a variant for each `.await` with its file
and line, and the type which it waits for there. One byte of the future tells which variant it is. The memory of a task
is at an address which the debug information has too, so a script follows the futures from the task's function down, and
reads one byte for each: all of it is known before the program runs, and the chip stores and sends nothing.

- It follows `async fn`s and blocks, structs of futures (`select`, a timeout) and enums (`join`: the futures which aren't
  done). It ends at a future which somebody wrote by hand, such as a `poll_fn`, and names its type.
- A task which runs at that moment is shown where it waited last. Everything is read twice, and again if it changed.
- Where the chip can be read at all times (the EFM32GG11B), that's all: the tasks of the demo take 3 to 7 ms each.
- The EFM32PG1B answers with zeros while it sleeps in EM2 or EM3, also from the middle of a read on. So the script reads
  one word at a time, and a word which is never 0 in an awake chip before and after it. The demo, which is awake for 13 %
  of the time, is read like that in 4 to 27 ms for a task. A program which is only awake for a fraction of a ms at a time
  isn't: for that one the script calls the program as the live view does, see below, which takes `profile-trace`.

The live view shows the same since that day, below the name of each task, and all the lines in the box next to the pointer.
It reads a task while the CPU sleeps or waits to be read, when no task is in the middle of a poll, and only the tasks
which were polled since it asked them. It doesn't read twice: the words which the program wrote during a look tell which
tasks ran meanwhile, and only those are asked again. What a look read is placed at the moment at which the CPU fell
asleep, and holds from the end of the task's last run to the start of its next one.

- A look takes about 1.5 ms for a task, mostly for the two or three accesses of the probe, and no further task is asked
  after 2 ms of a read: about 3 ms for a look, 5 at most. The demo has five looks in a second on either kit, which are
  1.2 to 1.5 % of the time. The program waits for that long if it waits to be read. `--no-waits` leaves it out.
- So a task of the demo which runs 30 to 160 times in a second is asked about twice in a second. For its other waits the
  page shows where it was last seen, and says so. A task which doesn't run is known exactly: the three tasks of the demo
  which wait for a button or a message have one read each.
- A task which waits and never runs has a row too. Without the debug information it has none, since no event names it.
- Nothing is read while a task runs, so a program which never sleeps has no places.

### How the script reaches a program which sleeps

The script never stops the CPU ([principle 7](#7-the-program-still-behaves-like-itself-decided)). Until 2027-01-01 it did
once: the memory of an EFM32PG1B can't be read or written in EM2 and EM3, and a blinky is awake for 0.1 ms at a time, so
the script halted the CPU for about 5 ms to find the trace and to ask the program to wait for it.

Now the script calls the program where it can always write: the Debug Core Register Data Register of the core (`DCRDR`),
which a debugger only needs while it has stopped the CPU. The register keeps its value through EM2 and EM3, and without
the debug power. A program with a running trace which isn't watched yet looks at it before each sleep in EM2 or EM3, and
if the word of the script is there, it takes it away and waits for up to 50 ms, as for every read. The script finds the
trace in that time, and goes on as before. This is format 7 of the trace: nothing in the buffer has changed, but the
script relies on the program's answer. It costs about 10 cycles for a wake-up of a program which isn't watched, and
nothing while it is.

`waits.py` uses the same call, and gives the program a sign every 10 ms while it reads, so that it stays awake.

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

A **wake-up** is everything around one sleep in EM1: the CPU wakes up, the executor polls one task, finds no other one,
and the CPU sleeps again. That includes the poll without a task which the executor of the thread mode makes after it.
Each further task of the same poll adds its two hooks. The flash and the RAM are the ones of the demo program in a release
build, see [below](#in-a-real-program). The RAM comes without the buffer of the trace, which has 4 bytes for each word:

| Features                                                   | EFM32PG1B, 19 MHz | 40 MHz | EFM32GG11B, 19 MHz | 50 MHz | Flash  | RAM       |
|------------------------------------------------------------|-------------------|--------|--------------------|--------|--------|-----------|
| `profile-stats`                                            | 285               | 350    | 310                | 410    | 0.9 KB | 68 bytes  |
| `profile-tasks`                                            | 275               | 320    | 300                | 390    | 1.0 KB | 420 bytes |
| `profile-stats`, `profile-tasks`                           | 425               | 525    | 440                | 595    | 1.9 KB | 464 bytes |
| `profile-trace`, not started                               | 460               | 575    | 505                | 625    | 2.2 KB | 248 bytes |
| `profile-trace`, running                                   | 655               | 810    | 720                | 880    | 2.2 KB | 248 bytes |
| `profile-stats`, `profile-trace`, running                  | 705               | 865    | 760                | 990    | 2.6 KB | 296 bytes |
| `profile-tasks`, `profile-trace`, running                  | 710               | 890    | 750                | 955    | 2.8 KB | 576 bytes |
| `profile-stats`, `profile-tasks`, `profile-trace`, running | 760               | 935    | 845                | 1025   | 3.2 KB | 624 bytes |
| `profile`, trace not started                               | 605               | 765    | 675                | 850    | 4.1 KB | 624 bytes |
| `profile`, trace running                                   | 805               | 1010   | 900                | 1095   | 4.1 KB | 624 bytes |
| `profile-interrupts` alone                                 | 30                | 40     | 30                 | 75     | none   | none      |

The rows with `profile-trace` are from 2027-01-01, with format 7: a program whose trace runs and which no script watches
looks for the call of one before it sleeps, which adds about 10 cycles at 19 MHz. At the other clocks these rows moved by
up to 60 cycles in both directions against the build before, which is the wait states again.

Until that day, the hooks counted every poll of the executor as a wake-up and a sleep, also the one without a task. A
wake-up then cost about 1150 cycles with `profile` and 1440 with a running trace (EFM32PG1B, 19 MHz), of which the table
of that time only named the 775 and 945 of the first poll. With format 3 of the trace, these two were 595 and 810.

A **turn** for a task which another task has woken up, as after `yield_now`, has no sleep before it and no poll without a
task after it. On the EFM32PG1B at 19 MHz it costs 220 cycles with `profile-stats`, 255 with `profile-tasks`, 355 with
both, 410 with a running `profile-trace`, and 455 or 510 with `profile`.

Each further task of a poll costs 70 cycles with `profile-stats` alone, 165 with `profile-tasks`, and up to 225, or 275
while a trace runs, with all the parts.

A wake-up from EM2 or EM3 takes up to 135 cycles more than one from EM1 with `profile-stats`, which then reads the time
driver for the length of the sleep (up to 195 on the EFM32GG11B at 50 MHz). Without it, there is no difference.

`profile-interrupts` adds up to 60 cycles to a wake-up, and 0.5 to 0.8 KB of flash, depending on the other parts. Next to
`profile-tasks` alone it adds nothing. For each interrupt whose handler is bound, during a task:

| With                                    | EFM32PG1B, 19 MHz | 40 MHz | EFM32GG11B, 19 MHz | 50 MHz |
|-----------------------------------------|-------------------|--------|--------------------|--------|
| `profile-stats`                         | 125               | 125    | 130                | 165    |
| `profile-stats`, `profile-tasks`        | 125               | 130    | 130                | 165    |
| `profile-trace`, running                | 175               | 205    | 180                | 225    |
| `profile-stats`, `profile-trace`        | 205               | 210    | 210                | 265    |
| `profile`, trace not started            | 140               | 150    | 150                | 190    |
| `profile`, trace running                | 200               | 210    | 210                | 255    |

That's for a handler whose end makes one word of its start, as most do since format 6. One whose end has its own word,
since it took longer than 2032 cycles or wrote something else to the trace, takes 40 to 65 cycles more in the first
column, and up to 85 in the other ones. So does such a poll of a task. Without a running trace there is no
difference. With the two words of format 5, the last row was 200, 205, 205 and 250 for every handler, with the single
word of format 4, which the end wrote, 175, 180, 185 and 230, and with format 3, which also had two words, 210, 230,
220 and 280.

An interrupt which wakes up the CPU takes more than that, since the wake-up and the next sleep are accounted in it: 80
cycles more with `profile-stats`, 160 with `profile`, and 270 while a trace runs (EFM32PG1B at 19 MHz, and up to 360 on
the EFM32GG11B at 50 MHz).

- With `profile-trace`, a start or an end of something which keeps the chip in EM1 takes about 20 cycles, and about 90
  while the trace runs (35 and 120 on the EFM32GG11B at 50 MHz). Without a running trace it was 50 before: the check for
  one is in the caller now, and nothing is noted for the next sleep.
- A poll without a task takes 20 cycles with `profile-tasks` alone, 70 with `profile-stats`, and 80 to 100 with the
  trace: it has to look whether a sleep in EM2 is over.
- Calling `stats()`, `tasks()` and `reset()` adds up to 2.3 KB of flash, mostly for the conversions to a `Duration`.
- The hooks are nearly all of it: with `profile` and a running trace, the four of a wake-up take 125 (end of a task), 230
  (idle), 10 (start of a poll) and 320 cycles (first task of a poll) on the EFM32PG1B at 19 MHz, and the poll without a
  task 90. The executor with empty hooks takes 30 cycles for a wake-up, which is what `profile-interrupts` alone costs.
- A word of the trace costs 50 to 70 cycles where it's all that a hook does (a start or stop of what keeps the chip in
  EM1: 70 more than without a trace). About 35 of them are the word itself: the cycle counter, the time since the last
  event, the check whether the script wants a time stamp, the place in the buffer, and the count of the words.
- What every hook needs at least, measured by itself: 8 cycles for an empty critical section, 11 to read the cycle counter,
  21 to 34 for the time of the time driver, 7 for the flag of the EMU which tells a wake-up from EM2.

**Interrupt latency.** The hooks run with the interrupts off, except while the program waits for the script. The longest
of these sections is measured by the test too, with an interrupt at every moment of a turn in which the task is the last
one of 16 and something has started or stopped to keep the chip in EM1:

|                                                  | EFM32PG1B, 19 MHz | 40 MHz     | EFM32GG11B, 19 MHz | 50 MHz     |
|--------------------------------------------------|-------------------|------------|--------------------|------------|
| `profile-stats` alone                            | 70 to 80          | 80 to 85   | 75 to 85           | 90 to 105  |
| The other parts, without a running trace         | 220 to 315        | 235 to 350 | 220 to 330         | 235 to 365 |
| While a trace runs                               | 365 to 415        | 405 to 460 | 375 to 430         | 435 to 500 |

`reset()` keeps them off for 250 cycles, `stats()` for 75, and `tasks()` 16 times for 30 (EFM32PG1B at 19 MHz): the test
`latency` in `testsuite/tests/profile.rs` has a limit of 500 cycles for them.
For comparison: the time driver with LETIMER0 has sections of up to 630 cycles (measured on 2026-12-28).
Until 2026-12-31, `stats()` took 1770 cycles (EFM32PG1B) or 1990 (EFM32GG11B), and each section of `tasks()` 1170 or 1300:
they converted their numbers in the critical section.

**Reading.** The probe needs about 60 µs for each word, whatever its speed is, and the debug hardware 1 to 3 mA while it's
powered. On the EFM32PG1B the RAM can't be read in EM2, so the program waits for the script before it sleeps when a read is
due: up to 50 ms, and for as long as the read takes.

**How it's measured.** No test can let the CPU sleep and count the cycles around that: the cycle counter stops in EM2,
and goes on in EM1. So a task of the test lets the executor go idle and wakes itself up in a way which neither the
profiler nor the executor notices before, which is everything of a wake-up but the sleep: from EM1, and with the flag
which a sleep in EM2 leaves behind. A test checks that the profiler counts these as wake-ups and as deep sleeps. Then
the same with a task which yields, with a second task, with a pending interrupt with an empty handler, and with a
`WakeGuard` which is created and dropped. A build without the profiler checks these against constants, which the builds
with the profiler subtract. For the single hooks, the poll without a task, the interrupt which wakes up the CPU and the
longest section, the test calls the hooks itself, as an executor does. It logs every number with `COST` in front. The
flash and the RAM aren't checked by anything.

### In a real program

The demo program (`efm32-s1-demo`: seven tasks, a display, buttons and touch pads) is the nearest we have to what a user
does with the HAL. Since 2026-12-31 it has a feature for each part, a report of `stats()` and `tasks()` every 10 s
(`profile-report`), and a script which builds it with each set of the parts: `tools/profiler_cost.py pg1 --time`.

**Size**, as the difference to the demo without the profiler, for the SLSTK3401A. "Release" is `opt-level = "s"`, and
"dev" is `opt-level = 2`, which the demo's `cargo run-pg1` builds. Both have LTO:

| Features                                          | Flash, release | Flash, dev | With the report, release | RAM       |
|---------------------------------------------------|----------------|------------|--------------------------|-----------|
| `profile-stats`                                   | 0.9 KB         | 1.1 KB     | 2.6 KB                   | 68 bytes  |
| `profile-tasks`                                   | 1.0 KB         | 1.4 KB     |                          | 420 bytes |
| `profile-stats`, `profile-tasks`                  | 1.9 KB         | 2.4 KB     | 4.1 KB                   | 464 bytes |
| `profile-trace`                                   | 2.2 KB         | 4.0 KB     |                          | 248 bytes |
| `profile-stats`, `profile-trace`                  | 2.6 KB         | 4.4 KB     | 4.4 KB                   | 296 bytes |
| `profile-tasks`, `profile-trace`                  | 2.8 KB         | 4.9 KB     |                          | 576 bytes |
| `profile-stats`, `profile-tasks`, `profile-trace` | 3.2 KB         | 5.4 KB     | 5.5 KB                   | 624 bytes |
| `profile`                                         | 4.1 KB         | 6.2 KB     | 6.3 KB                   | 624 bytes |
| `profile-interrupts` alone                        | none           | none       |                          | none      |

- Before the hooks got cheaper on 2026-12-31, the release build had 0.8, 1.2, 1.7, 3.3, 4.0, 4.3, 4.7 and 6.1 KB in
  these rows, and 0.7 KB for `profile-interrupts` alone. With format 3 of the trace it had 2.1, 2.8, 2.9, 3.2 and 4.2 KB
  in the rows with the trace, and the dev build 5.2, 5.6, 6.2, 6.6 and 7.4 KB.
- With `opt-level = 2` the compiler copies what several hooks share into each of them: the trace is nearly twice as
  large as when built for size. It was 2.5 times as large before `record` got its rare path as a function of its own.
- The blinky gave the same RAM to within 4 bytes, and up to 0.6 KB more flash, with the hooks of before: the numbers
  hold for two programs. Not measured again.
- `profile-interrupts` adds 0.5 to 0.8 KB in both builds. Next to `profile-tasks` alone, and by itself, it adds
  nothing.
- Format 6 of the trace, in which an end can change the word of its start, added 0.1 KB to the rows with the trace.
  With format 4 they had 2.1, 2.5, 2.7, 3.1 and 4.0 KB in the release build.
- The report itself, with its task and its logs, is 1.7 to 2.3 KB and 64 bytes of RAM.
- On the SLSTK3701A, the parts with the trace need 0.8 to 0.9 KB more, and the rest the same.

**Time.** `stats().active` of a build with more parts, against the one with `profile-stats` alone, in ms for each 10 s.
"At first" are the hooks until 2026-12-31, where two numbers are two builds of the same program. "Step 1" are the
cheaper hooks with format 3 of the trace, and "now" is format 4. Format 5 wasn't measured this way: by the price list,
its second word for an interrupt adds about 2 ms to the rows with the trace and `profile-interrupts`:

| Added to `profile-stats`         | SLSTK3401A, 40 MHz, dev: at first | step 1 | now  | Release: at first | step 1 | now  | SLSTK3701A, 50 MHz, dev: at first | step 1 | now  |
|----------------------------------|-----------------------------------|--------|------|-------------------|--------|------|-----------------------------------|--------|------|
| Nothing: the active time         | 1350, 1348                        | 1347   | 1347 | 2011              | 2010   | 2009 | 1342, 1326                        | 1328   | 1327 |
| `profile-interrupts`             | 43, 47                            | 29     | 31   | 28                | 28     | 31   | 12, 25                            | 24     | 26   |
| `profile-tasks`                  | 31, 50                            | 16     | 15   | 29                | 20     | 20   | 11, 38                            | 8      | 8    |
| `profile-trace`, running         | 68, 72                            | 84     | 77   | 81                | 59     | 62   | 35, 42                            | 24     | 24   |
| `profile-tasks`, `profile-trace` | 100, 86                           | 84     | 63   | 86                | 71     | 75   | 37, 69                            | 27     | 31   |
| All the parts                    | 161, 145                          | 129    | 119  | 150               | 119    | 105  | 87, 96                            | 75     | 66   |

- All the parts cost the demo 1.05 to 1.2 % of the time more than `profile-stats` alone on the EFM32PG1B, and 0.66 % on
  the EFM32GG11B. At first it was 1.5 to 1.6 % and 0.9 to 1.0 %: a quarter to a third less, where a wake-up in the test
  got cheaper by nearly a half.
- The second step alone, format 4, took 8 to 12 % off the total, and nothing which can be seen off a single part: its
  gain is in the words of the trace, a fifth fewer, and those cost the reader more than the program.
- The demo wakes up for a task 146 times in a second on the EFM32PG1B kit, and 232 times on the other one, counted by
  `Stats::wakeups`. For each of them, all the parts cost 2870 to 3270 cycles on the EFM32PG1B, where the test says 980
  for a wake-up. The rest are the interrupts (about 370 in a second), what starts and stops to keep the chip in EM1 (590
  times), and the tasks which another task has woken up (190): counted from a trace of the demo on 2026-12-31, not by
  this measurement. The price list for a wake-up is a third of the bill.
- The single parts can't be told apart this way. A build repeats its active time to within 1 ms (6 ms on the EFM32GG11B),
  but two builds with the same parts were 2 and 16 ms apart: with the wait states of the flash, the whole program takes
  more or fewer cycles with where its code ends up. So less than 20 ms means little, which is all a single part costs:
  in the dev build on the EFM32PG1B, the trace with `profile-tasks` now seems to cost less than the trace alone.
- The EFM32GG11B kit measures its pads with the capacitive sense module, with a fifth of the starts and stops of the
  other kit.
- What `profile-stats` takes itself can't be measured this way either, since nothing measures the demo without it: 0.1
  to 0.2 % of the time by the numbers of the test.
- The active time with `profile-stats` alone is the same in all three, to within 2 ms. So what the hooks no longer count
  (the polls without a task) and what they count now (the time between an interrupt handler and its task) are both small
  next to what the demo does.
- The release build of the demo is optimized for size, and active for 20 % of the time instead of 13.5 %.
- The EFM32PG1B ran in EM1 here, since a probe was attached for the logs, and the EFM32GG11B slept in EM2.
- What would tell the parts apart in a program is the profiler counting its own events, see the
  [open decisions](#open-decisions).

## Gaps

Where the code doesn't follow the principles yet:

- **Principle 1, the timeline alone.** `profile-trace` is built on what the counters need, so it costs 655 cycles for a
  wake-up without them, five sixths of everything. Not started, it still costs 470.
- **Principle 1, the price is known.** A test checks the cycles since 2026-12-31, for every set of the parts. The flash and
  the RAM are still measured by hand, and the profiler doesn't tell its own share in the program of the user.
- **Principle 2, cycles.** The cost still comes with the hooks more than with what they count: one which has something
  to do takes 90 to 320 cycles, and the operations which it can't do without take 20 to 60. The rest is what the parts
  share: the executors which interrupt each other, the search for the task, sums of 64 bits, the words of the trace. And
  in a program, most of the bill is no longer the wake-ups, but the interrupts and what starts and stops to keep the chip
  in EM1, see [the demo](#in-a-real-program).
- **Principle 2, interrupt latency.** The hooks keep the interrupts off for up to 415 cycles while a trace runs (500 on
  the EFM32GG11B at 50 MHz), which are 22 µs at 19 MHz and 10 to 12 µs at 40 and 50 MHz.
- **Principle 3.** Tier 1 only works with a J-Link and the library of its vendor. A board with another probe gets tier 0.
  Tier 0 has no answer for the questions about the interrupts, about a section of the code, and about late tasks.
- **Principle 4.** The timeline loses events when the computer is slow. A demo program with seven tasks, a display and touch
  pads wrote 2900 to 3400 words per second into a buffer of 1024: that's 0.3 s of room. On an idle computer, five runs of 40
  to 85 s lost nothing. With all of its cores busy, a run of 42 s had two gaps. Since 2027-01-01 it writes 1380 to 1950
  words, which leaves 0.5 to 0.75 s, and wasn't tried with a busy computer again. The gaps are shown, but the user can't
  choose to wait instead.
- **Principle 5.** An interrupt handler which isn't bound with `bind_interrupts!` has no hook. If one never ends, the
  timeline shows what was there before it: the task which it has interrupted, or a sleep which doesn't end. The same
  goes for a fault handler.
- **Principle 6.** Where a task waits ends at a future which somebody wrote by hand, such as a `poll_fn`. In the live
  view it's only known at the moments of the reads, so not for each wait of a task which runs often, and not for a
  program which never sleeps. A recording for Perfetto doesn't have it. Tasks are told apart by their address, and named
  by the script.
- **Principle 7.** An EFM32PG1B which is only awake for a fraction of a ms at a time can't be asked where its tasks wait,
  unless it has a trace: the script can't reach such a program otherwise. Whether the memory of the EFM32PG12B, EFM32JG12B
  and EFM32GG12B can be read in EM2 isn't known. And while a script reads, the chip needs the current of the debug
  hardware, and a program which waits for the script is awake for longer: the page shows both, and only "Without probe"
  takes them out of the current.

## Open decisions

None of these is decided. Each has a recommendation, which is only that.

**Cheaper hooks, and a trace which needs no counters.**

- A hook takes several times as long as what it has to do. So the hooks get cheaper, with the same program measuring each
  step, and the trace gets its own path: a time and a word for each event. How far that goes isn't known: the floor of 30
  cycles for a wake-up and the basic operations are all there is.
- The first step is done, on 2026-12-31, see [what counts as awake](#what-counts-as-awake): a wake-up costs 595 cycles
  with `profile` instead of 1150, and 810 instead of 1440 while a trace runs. The interrupts and the starts and stops of
  what keeps the chip in EM1 only got a quarter to a third cheaper, and they are what a program like the demo has most of.
- The second step is done too, on the same day, see [the words of the trace](#the-words-of-the-trace): one word for an
  interrupt, and what keeps the chip in EM1 only as events. An interrupt during a task costs 140 cycles instead of 155,
  and 175 instead of 210 while a trace runs. A start or stop of what keeps the chip in EM1 costs about 20 instead of 50,
  and 90 instead of 100. The wake-up stayed where it was: 600 cycles, and 795 with a running trace. So the cycles moved
  little, and the gain of this step is in the words: a fifth fewer for the demo.
- The single word for an interrupt was taken back on 2027-01-01, with format 5: it hid the handler which never ends,
  see [principle 5](#5-the-timeline-leads-to-an-action-decided). An interrupt costs 200 cycles while a
  trace runs, and the demo writes 2340 and 1845 words in a second.
- Looked at in that step, and dropped. The tick from the counter of the timer instead of the 64 bits of the time driver:
  50 of the 800 cycles of a wake-up, and the script aligns its clock with these ticks. Ticks only around a sleep in EM2
  or EM3: the script places the current with the ticks of every sleep, and most of its clock would have to be written
  again. A wider field for the ticks: the words with a whole tick are 62 of the demo's 1940 in a second. One word for a
  start and a stop of the same user of EM1 wasn't tried, and is against principle 5 if the stop writes it.
- With that, the hooks are near what this design can do: a word costs about 35 cycles by itself, and a hook with
  something to do 90 to 320. What's left is fewer events and not cheaper ones. The mask below is one way. The other one
  is `emu` itself: a `WakeGuard` which is created and dropped takes 220 cycles without the profiler, and a transfer of
  the SPI over DMA starts and stops each of its two channels on its own, with an event for each. The demo on the
  EFM32PG1B kit had 590 such events in a second, a quarter of its words.
- Counted on 2027-01-01, in a recorded run of the demo on each kit. Of the 590 starts and stops on the EFM32PG1B kit,
  384 are the two DMA channels of the display's SPI, which has 96 transfers in a second, most of them 80 µs long, 128
  and 64 the two timers which measure the touch pads, and 12 the I2C. And 192 of its 367 interrupts are the ones of the
  LDMA: each transfer has one for each of its two channels, which wake up the same task. On the other kit it's 16
  transfers in a second.
- Done on 2027-01-01, since it removes events which tell nothing, and hides none. A transfer of the SPI over DMA is one
  user of EM1, its USART, in place of its two channels, and it only has the interrupt of the channel which receives,
  which is done last. That's two critical sections and an interrupt fewer for each transfer in every program, with or
  without the profiler. The demo writes 1920 instead of 2340 words in a second on the EFM32PG1B kit, as many as with
  format 4, and 1790 instead of 1845 on the other one: 395 instead of 585 starts and stops, and 262 instead of 367
  interrupts. Its tasks are polled as often as before: the second interrupt mostly came while the task was already on
  its way.
- Half of that was taken back on the same day. The row of the USART was misleading: the page no longer told that
  DMA channels were busy, nor which ones, and those are what the transfer runs on. So the two channels are what keeps
  the chip in EM1 again, with their two rows, and the transfer still has one interrupt. Decided: a row there names
  what really runs, and an event which tells that is worth its word. The demo writes 1780 words in a
  second on the EFM32PG1B kit and 1350 on the other one, 190 and 30 more than with the row of the USART.
- The drivers over DMA didn't agree about this: the I2C had a row for itself and one for each of its channels, the
  SPI only the ones of its channels, and the UART and the LEUART only their own. Decided on 2027-01-01: every driver
  shows itself and its channels, each for as long as it keeps the chip in EM1. The SPI has the row of its USART next
  to the ones of its two channels, the UART the channel which sends during a `write` and the one which receives while
  it runs, and the I2C is as it was. The channels of a LEUART whose clock works in EM2 aren't there, since they work
  in EM2 too: nothing of it keeps the chip in EM1. That's two words and two critical sections more for each transfer
  of the SPI, also without the profiler: the demo writes 1950 words in a second on the EFM32PG1B kit and 1380 on the
  other one, and lost nothing in 53 and 70 s.
- The experiment after these, format 6, done on 2027-01-01: the hook at the end of a handler or of a poll changes the
  word of its start into one for the whole of it, with the time which it took, if that word is still the newest one
  and the time fits (up to 2032 cycles, and a start up to 131 056 cycles after the word before). Otherwise it writes
  the word of the end, as before. The start is still written when it happens, so a handler or a task which never ends
  is in the timeline as before: that's principle 5. The script reads a start which is the newest word again the next
  time.
- Counted before the code was written, in the words of a run of the demo on each kit (45 s): the end is the next word
  after the start for 76 % of the handlers on the EFM32PG1B kit and for all of them on the other one, and for 48 and
  65 % of the polls. The other handlers stop something which keeps the chip in EM1, and the other polls start one or
  are interrupted. All of these handlers fit, and 41 and 65 % of the polls: the other 7 % on the EFM32PG1B kit take
  3.6 ms. That would be 18 and 27 % of the words.
- And so it came: 1590 instead of 1930 words in a second on the EFM32PG1B kit, and 1320 instead of 1795 on the other
  one, with the same rows on the page, bar for bar. The cycles: a handler or a poll whose end changes the word costs
  what it did with format 5, to within 10 cycles, and one whose end has its own word 40 to 65 more (EFM32PG1B, 19 MHz),
  for the look at the newest word which didn't help. That's 24 % of the demo's handlers and 59 % of its polls on the
  EFM32PG1B kit: about 15 000 cycles in a second, 0.04 % of the time, for 340 words fewer, which the probe reads for
  20 ms. Three shapes of the hook were measured. With the end's own word written inline too, every hook of an end
  took 10 to 15 cycles more, also with no trace at all: a hook has enough to keep in its registers. So that path is a
  function of its own, and a program without a running trace pays nothing for this.
- In 60 s of the demo on the EFM32GG11B kit, the script read a start again 24 times. None of them had changed: each
  was a poll of several ms, which had its own end. The script mostly reads when the CPU sleeps, so the case that a
  short handler ends between two reads is rare. Only the tests of the script cover it.
- Dropped for principle 5: one word for a poll of a task, which its end writes. It would have saved 300 words in a
  second on each kit.
- The own path of the trace, without what the counters need, isn't started.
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

- Fewer words: of the demo's words, a quarter to a third were pairs of a sleep and a wake-up which are less than 1000 cycles
  apart (the executor polls once more without a task), and which the script joins anyway. They are gone since
  2026-12-31, without a new format: the demo then wrote 2400 instead of 3300 words per second on the EFM32PG1B kit, and
  1900 instead of 2900 on the other one. Since format 4, of the same day, nothing is written for what keeps the chip in
  EM1 at a sleep. With format 6, and with one interrupt for a transfer of the SPI over DMA, it's
  1950 and 1380 words: 550 and 420 for the tasks, 780 and 155 for the starts and stops of what keeps the chip in EM1,
  325 and 280 for the interrupts, and 255 and 460 for the sleeps.
- A reader which is late less often: on the busy computer, it only tried again 60 to 90 ms after a read which had failed,
  and it spends a quarter of its time asking for the current. Its own process for the probe would take the page out of the way.
- Waiting instead of losing, which the script turns on: the program then stops at a full buffer until it was read, as RTT does
  in its blocking mode. It changes the timing of the program, so it's never the default.
- Saying why, since 2027-01-01: the page and the terminal of the script name one of five causes for lost events. The
  buffer is too small, the program writes more than the probe can read, the debug probe answered too late, the computer
  was busy, or the chip was asleep whenever the script came. The script measures how late it came, how long its reads
  took, and how much of both it spent inside the library of the J-Link. Before, the page blamed the buffer for all
  of them. It can't tell a slow USB connection from a script which was stopped in the middle of a call of that library.
- Recommended: the faster retry next, since it costs the program nothing, and a run with a busy computer to see what
  the fewer words have changed. Waiting as an option after that.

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
  one byte for each level of a task from the running program has shown that it works, and is a command since 2027-01-01.
- In the live view since the same day, in the row of each task, read at the moments at which the program waits for the
  script anyway or sleeps.
- Dropped for now: the state in the event of the poll which ends, which has 8 unused bits. It would tell where a task
  waited at each moment of the timeline, but only for the outermost `async fn`, and costs cycles in every poll.

**After a hang or a panic.**

- The buffer of the trace already is a record of the last events. A command which reads it once and prints the timeline
  would need no new code on the chip. A program which hangs is awake, and one which has panicked has stopped by itself, so
  this needs no halt either.

## What we don't want

- A plugin for an editor (principle 8).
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
- 2026-12-31: cheaper hooks, the first step. A poll counts from its first task on, the CPU stays awake while a task is
  ready, and the time driver is only read where the result needs it. A wake-up for one task costs 595 instead of 1150
  cycles with `profile`, and 810 instead of 1440 while a trace runs (EFM32PG1B, 19 MHz), `profile` has 4.2 instead of
  6.1 KB of flash, and the trace of the demo has a quarter to a third fewer words. In the demo, all the parts cost 1.2 instead of
  1.5 % of the time on top of `profile-stats`: its interrupts and its starts and stops of what keeps the chip in EM1 got
  less cheap than its wake-ups. `Stats::wakeups` no longer counts a task which another task has woken up, and the time
  of a poll without a task is sleep now.
- 2026-12-31: cheaper hooks, the second step, and format 4 of the trace. An interrupt is one word, which its end writes,
  what keeps the chip in EM1 only comes as a whole with a time stamp, and a sleep tells whether it's a deep one. The
  demo writes a fifth fewer words: 1940 in a second on the EFM32PG1B kit and 1560 on the other one, of 3300 and 2900
  when the day began. The cycles moved less: an interrupt costs 175 instead of 210 with a running trace, a start or stop
  of what keeps the chip in EM1 20 instead of 50 without one, and a wake-up the same 600 and 795. `profile` has 4.0
  instead of 4.2 KB of flash, and in the demo all the parts cost 1.05 to 1.2 % of the time on top of `profile-stats`,
  a tenth less than with format 3. A word costs 35 cycles by itself, so the hooks are near what this design can do, and
  the next gain is in fewer events.
- 2027-01-01: decided: the timeline has to lead to an action, also and most of all when something goes wrong (principle
  5), and so whatever starts is in it from then on. Format 4 had broken that for the interrupts: a handler which never ended looked like the task which it had
  interrupted. Format 5 has a word for the start of a handler and one for its end again: 200 instead of 175 cycles for
  an interrupt while a trace runs, and 2340 and 1845 words in a second for the demo, a fifth more than with format 4. A
  test lets a handler look at the trace while it runs, and a program whose handler or task hangs was watched with the
  live view on both kits: the bar of the culprit stays open. Fewer words now come from fewer events, see the open
  decisions.
- 2027-01-01: fewer events, the first step, in the SPI driver and not in the profiler: a transfer over DMA keeps the chip
  in EM1 as its USART instead of as its two channels, and has one interrupt instead of two. The demo writes 1920 words
  in a second on the EFM32PG1B kit, which is what format 4 had reached by hiding the starts of the handlers, and 1790
  on the other one.
- 2027-01-01: format 6. The end of a handler or of a poll changes the word of its start into one for both, if that's
  still the newest word and it took no longer than 2032 cycles. The start is written when it happens, as principle 5
  wants it, and the demo writes 1590 and 1320 words in a second, fewer than with format 4. Such an end costs what it
  did before, and one which has its own word 40 to 65 cycles more.
- 2027-01-01: decided: the rows of what keeps the chip in EM1 name what really runs. A transfer of the SPI over DMA has
  its two channels there again, and not its USART, which told less. It keeps its single interrupt. The demo
  writes 1780 and 1350 words in a second.
- 2027-01-01: decided: every driver over DMA shows itself and its channels in these rows. The SPI gets the row of its
  USART back, next to the ones of its channels, and the UART the rows of its channels. The demo
  writes 1950 and 1380 words in a second.
- 2027-01-01: decided: no tool stops the CPU (principle 7). The first version of the command which tells where each task
  waits did that for the EFM32PG1B, whose RAM can't be read while it sleeps. Now it reads one word at a time, and only
  takes it if the chip was awake before and after: all the tasks of the demo on both kits, in 3 to 27 ms each. The live
  view had such a halt too, when it looked for the trace of an EFM32PG1B which slept. Format 7 replaces it with a call
  through a register of the debug hardware, which the program answers before its next sleep. The command uses the same
  call, and so also reads a blinky which sleeps in EM2 nearly all the time.
- 2027-01-01: the live view shows where each task waits, in its row. It reads that while the CPU sleeps, for the tasks
  which ran since the last time, and takes about 3 ms of a read for it. The first version threw a look away if the
  program had written any word meanwhile, which was most of them with the demo: now the words tell which tasks ran.
- 2027-01-01: the page says why events were lost, and no longer blames the buffer of the program for a read which came
  too late because of the USB connection or of the computer.
- 2027-01-01: the script comes back at an alarm of the program which is less than a fifth of its period away up to three
  times in a period, and no longer only every second time. After the second such alarm in a row it had planned its read
  for a moment at which nothing woke the chip up, and then tried for the whole sleep: 18 attempts in half a second, about
  every 20 s, with the two blinking LEDs of the blinky. The demo is read as often as before.
