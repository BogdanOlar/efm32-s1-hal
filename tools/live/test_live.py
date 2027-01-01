#!/usr/bin/env python3
"""Tests of `live.py` and `waits.py` which need no kit: what they calculate.

    tools/live/test_live.py
"""

import contextlib
import io
import itertools
import json
import math
import pathlib
import re
import struct
import sys
import time
import types
import unittest
import unittest.mock

# No cache files next to the script, which would get into the package
sys.dont_write_bytecode = True
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import live  # noqa: E402
import waits  # noqa: E402


def trace(capacity=1024):
    """A trace without a kit, whose program waits to be read"""
    program, current = types.SimpleNamespace(trace=None), types.SimpleNamespace(is_available=True)
    result = live.Trace(None, program, current, live.Recording())
    result.capacity, result.read, result.is_aligned = capacity, 0, True
    return result


def periods(result, reads):
    """The time until the next read in ms, after each of these reads: the ms since the one before, and its number of words"""
    now, found = 1e9, []
    for since, words in reads:
        now += since * 1e3
        result.read = result.read + words & 0xFFFFFFFF
        found.append(result.period(now) / 1e3)
    return found


class Period(unittest.TestCase):
    # A program with 3000 words per second: `AT_ONCE` of them take about 100 ms
    BUSY = [(100, 300)] * 6

    def test_steady_rate(self):
        for period in periods(trace(), self.BUSY)[1:]:
            self.assertAlmostEqual(period, 320 / 3, delta=1)

    def test_few_words_after_a_read_which_was_behind(self):
        """The read which gets the rest comes a few ms later: seen with 10 words in 16.2 ms, which gave 500 ms"""
        period = periods(trace(), self.BUSY + [(186.6, 634), (16.2, 10)])[-1]
        self.assertTrue(90 < period < 120, period)

    def test_no_words_before_a_wake_up(self):
        """A read which comes before the CPU wakes up, to compare the clocks, finds nothing new if the chip is in EM1"""
        period = periods(trace(), self.BUSY + [(161.6, 593), (14.4, 0)])[-1]
        self.assertTrue(90 < period < 120, period)

    def test_burst(self):
        """A program which gets faster is read sooner at once"""
        period = periods(trace(), self.BUSY + [(30, 300)])[-1]
        self.assertAlmostEqual(period, 32, delta=1)
        self.assertEqual(periods(trace(), self.BUSY + [(10, 300)])[-1], 20)

    def test_quiet_program(self):
        self.assertEqual(periods(trace(), [(500, 10)] * 4)[1:], [500] * 3)
        # A busy one which has stopped
        found = periods(trace(), self.BUSY + [(100, 0)] * 6)
        self.assertTrue(all(earlier <= later for earlier, later in zip(found[6:], found[7:])), found)
        self.assertEqual(found[-1], 500)

    def test_first_reads(self):
        """Nothing is known at the first read, and the buffer could be full before the usual period is over"""
        self.assertEqual(periods(trace(), [(0, 0), (100, 2)]), [100, 500])
        result = trace()
        result.is_aligned = False
        self.assertEqual(periods(result, [(0, 0), (100, 2)]), [100, 100])

    def test_buffer_size(self):
        """The buffer should only be half full, if the program doesn't sleep and so never waits to be read"""
        for capacity, expected in ((256, 128 / 3), (1024, 512 / 3), (4096, 500)):
            result = trace(capacity)
            result.patience = 0
            self.assertAlmostEqual(periods(result, self.BUSY)[-1], expected, delta=1)

    def test_counter_overflow(self):
        result = trace()
        result.read = 0xFFFFFF00
        for period in periods(result, self.BUSY)[1:]:
            self.assertAlmostEqual(period, 320 / 3, delta=1)


class Blockers(unittest.TestCase):
    """The rows of what keeps the chip in EM1"""

    # Bits of the second word of `emu::blockers`
    TIMER0, LEUART0_TX, LEUART0_RX, LEUART1_RX = (1, 0), (1, 20), (1, 22), (1, 23)

    def rows(self, result, changes):
        """The names of the rows which start and of the ones which end with these changes"""
        names = {lane["id"]: lane["name"] for lane in result.lanes.values()}
        return [names[lane] for lane, start, _ in changes if start is not None], [names[lane] for lane, start, _ in changes if start is None]

    def test_names(self):
        result = trace()
        result.usarts = 2
        for source, name in (
            ((0, 3), "DMA channel 3"),
            (self.TIMER0, "TIMER0"),
            ((1, 17), "I2C1"),
            (self.LEUART0_TX, "LEUART0"),
            (self.LEUART0_RX, "LEUART0"),
            (self.LEUART1_RX, "LEUART1"),
            ((2, 1), "USART1"),
            ((2, 2), "UART0"),
            ((2, 13), "USART1 receiver"),
            ((2, 24), "CSEN"),
            (live.Trace.GUARD, "WakeGuard"),
        ):
            self.assertEqual(result.blocker(*source), name)

    def test_both_halves_of_a_leuart(self):
        """They share a row, which is on as long as one of them keeps the chip in EM1"""
        result = trace()
        self.assertEqual(self.rows(result, result.set_blocking(self.LEUART0_TX, True, 100)), (["LEUART0"], []))
        self.assertEqual(result.set_blocking(self.LEUART0_RX, True, 200), [])
        # The receiver still does: the row ended here before
        self.assertEqual(result.set_blocking(self.LEUART0_TX, False, 300), [])
        self.assertEqual(result.set_blocking(self.LEUART1_RX, True, 350)[0][1:], [350, None])
        change = result.set_blocking(self.LEUART0_RX, False, 400)
        self.assertEqual(self.rows(result, change), ([], ["LEUART0"]))
        self.assertEqual(change[0][1:], [None, 400])

    def test_repeated_events(self):
        result = trace()
        self.assertEqual(len(result.set_blocking(self.TIMER0, True, 100)), 1)
        self.assertEqual(result.set_blocking(self.TIMER0, True, 200), [])
        self.assertEqual(len(result.set_blocking(self.TIMER0, False, 300)), 1)
        self.assertEqual(result.set_blocking(self.TIMER0, False, 400), [])

    def test_words_at_a_sleep(self):
        """What the program says when it falls asleep corrects the rows, for what started before the first event"""
        result = trace()
        result.usarts = 2
        timer, tx, rx = 1 << 0, 1 << 20, 1 << 22
        self.assertEqual(self.rows(result, result.block((1 << 3, timer | rx, 0, 2), 100)), (["DMA channel 3", "TIMER0", "LEUART0", "WakeGuard"], []))
        # The transmitter of the same LEUART starts, and the rest ends
        self.assertEqual(self.rows(result, result.block((0, tx | rx, 0, 0), 200)), ([], ["DMA channel 3", "TIMER0", "WakeGuard"]))
        self.assertEqual(self.rows(result, result.block((0, tx, 0, 0), 300)), ([], []))
        self.assertEqual(self.rows(result, result.block((0, 0, 0, 0), 400)), ([], ["LEUART0"]))
        # In EM2 or EM3, the program has no words
        result.set_blocking(self.TIMER0, True, 500)
        self.assertEqual(self.rows(result, result.block((), 600)), ([], ["TIMER0"]))


class Words(unittest.TestCase):
    """The words of the buffer, as `src/profile/trace.rs` writes them"""

    T = live.Trace

    def decoded(self, *words):
        """A trace which has read these words: each a kind, and the parts of its value from the highest bits on with their widths"""
        result = trace()
        result.core_clock = 16_000_000
        result.program.interrupt = lambda number: f"interrupt {number}"
        # No samples of the current, on the clock of this computer
        result.current = types.SimpleNamespace(is_available=False, rate=0, starts=[], from_host=lambda moment: moment)
        for kind, *parts in words:
            value = 0
            for part, bits in parts:
                value = value << bits | part
            result.decode(kind << 28 | value)
        return result

    def start(self):
        """The CPU wakes up at the tick 5000, with the cycle counter at 16 000 and `Config::deep_sleep` off"""
        return [(self.T.STAMP, (1000, 28)), (self.T.BLOCKERS, (1, 2), (1 << 25, 26)), (self.T.TICK, (5000, 28)), (self.T.WAKE_UP, (0, 8), (0, 20))]

    def bars(self, result):
        """The bars of the last message, with the names of their rows"""
        names = {lane["id"]: lane["name"] for lane in result.lanes.values()}
        return [(names.get(lane, lane), start, end) for lane, start, end in json.loads(result.recording.messages[-1][1])["changes"]]

    def test_interrupt(self):
        """A word when the handler starts, and one when it's done"""
        start, end = (self.T.INTERRUPT_START, (29, 8), (20, 20)), (self.T.INTERRUPT_END, (29, 8), (5, 20))
        result = self.decoded(*self.start(), (self.T.TASK_START, (0, 8), (10, 20)), start, end)
        events = [(16_160, self.T.TASK_START, 0), (16_480, self.T.INTERRUPT_START, 29), (16_560, self.T.INTERRUPT_END, 29)]
        self.assertEqual(result.awake["events"], events)

    def test_bar_of_an_interrupt(self):
        """The bar is open from the word of its start on, like the one of a task"""
        timer_on = (self.T.BLOCKER, (1 << 7 | 1 << 5 | 0, 8), (5, 20))
        start, end = (self.T.INTERRUPT_START, (29, 8), (5, 20)), (self.T.INTERRUPT_END, (29, 8), (25, 20))
        result = self.decoded(*self.start(), start, timer_on, end, (self.T.SLEEP, (3, 8), (5, 20)))
        result.send_period(result.waiting[0], 1_000_000)
        # The CPU fell asleep 40 us after it woke up, with 1 us for 16 cycles
        bars = [
            (self.T.ACTIVE, 999_960, None),
            ("interrupt 29", 999_965, None),
            ("TIMER0", 999_970, None),
            ("interrupt 29", None, 999_995),
            (self.T.ACTIVE, None, 1_000_000),
        ]
        self.assertEqual(self.bars(result), bars)

    def test_handler_which_never_ends(self):
        """What hangs is in the trace from its start on: its bar is there, and stays open"""
        result = self.decoded(*self.start(), (self.T.TASK_START, (0, 8), (10, 20)), (self.T.INTERRUPT_START, (29, 8), (20, 20)))
        # Nothing more comes. The script sends what it has when the CPU has been awake for long
        result.send_period({**result.awake, "cycles": 16_000 + 16 * 400_000}, 1_000_000, is_done=False)
        bars = self.bars(result)
        self.assertEqual([bar[0] for bar in bars], [self.T.ACTIVE, bars[1][0], "interrupt 29"])
        self.assertEqual(bars[2], ("interrupt 29", 600_030, None))

    def word(self, kind, *parts):
        value = 0
        for part, bits in parts:
            value = value << bits | part
        return kind << 28 | value

    def test_whole_handler(self):
        """A handler or a poll which wrote nothing else is one word, which has its start and how long it took"""
        task, interrupt = (self.T.TASK, (0, 8), (30, 7), (10, 13)), (self.T.INTERRUPT, (29, 8), (5, 7), (20, 13))
        result = self.decoded(*self.start(), task, interrupt, (self.T.SLEEP, (3, 8), (5, 20)))
        events = [
            (16_160, self.T.TASK_START, 0),
            (16_640, self.T.TASK_END, 0),
            (16_960, self.T.INTERRUPT_START, 29),
            (17_040, self.T.INTERRUPT_END, 29),
        ]
        self.assertEqual(result.waiting[0]["events"], events)
        # The next event counts from the end
        self.assertEqual(result.waiting[0]["cycles"], 17_120)

    def test_start_which_ends_later(self):
        """A start which is the newest word is read again: its end changes it, if nothing else was written since"""
        start = self.word(self.T.INTERRUPT_START, (29, 8), (20, 20))
        whole = self.word(self.T.INTERRUPT, (29, 8), (5, 7), (20, 13))
        asleep = self.word(self.T.SLEEP, (3, 8), (5, 20))
        events = [(16_320, self.T.INTERRUPT_START, 29), (16_400, self.T.INTERRUPT_END, 29)]
        result = self.decoded(*self.start())
        result.decode_all([start], True)
        self.assertEqual((result.open, result.awake["events"]), (start, events[:1]))
        # The handler still runs
        result.decode_all([start], True)
        self.assertEqual((result.open, result.awake["events"]), (start, events[:1]))
        result.decode_all([whole, asleep], True)
        self.assertEqual((result.open, result.waiting[0]["events"], result.waiting[0]["cycles"]), (None, events, 16_480))

        # It ends and nothing follows: the number of words is still the same
        result = self.decoded(*self.start())
        result.decode_all([start], True)
        result.decode_all([whole], True)
        self.assertEqual((result.open, result.awake["events"]), (None, events))

        # Something else was written before its end, which then has its own word
        timer_on = self.word(self.T.BLOCKER, (1 << 7 | 1 << 5 | 0, 8), (2, 20))
        end = self.word(self.T.INTERRUPT_END, (29, 8), (3, 20))
        result = self.decoded(*self.start())
        result.decode_all([start], True)
        result.decode_all([start, timer_on, end], True)
        self.assertEqual(result.awake["events"], [events[0], (16_352, self.T.BLOCKER, 1 << 7 | 1 << 5), events[1]])

        # A start with more words behind it which weren't read yet isn't read again
        result = self.decoded(*self.start())
        result.decode_all([start], False)
        self.assertIsNone(result.open)
        result.decode_all([timer_on, end], True)
        self.assertEqual(len(result.awake["events"]), 3)

    def test_ticks(self):
        """Each sleep and wake-up counts its ticks from the one before, and the first one from the word with the tick"""
        asleep, awake = (self.T.SLEEP, (3, 8), (500, 20)), (self.T.WAKE_UP, (200, 8), (500, 20))
        result = self.decoded(*self.start(), asleep, awake, (self.T.SLEEP, (100, 8), (500, 20)))
        self.assertEqual([(period["wake"], period["sleep"]) for period in result.waiting], [(5000, 5003), (5203, 5303)])
        # A longer time has its own word
        result = self.decoded(*self.start(), asleep, (self.T.TICK, (9000, 28)), (self.T.WAKE_UP, (0, 8), (500, 20)), asleep)
        self.assertEqual((result.waiting[-1]["wake"], result.waiting[-1]["sleep"]), (9000, 9003))

    def test_blockers(self):
        """The words come with a time stamp, and each start and stop after it has an event"""
        on, timer0, guard = 1 << 7, 1 << 5 | 0, 3 << 5 | 0
        result = self.decoded(*self.start(), (self.T.BLOCKER, (on | timer0, 8), (1, 20)), (self.T.BLOCKER, (on | guard, 8), (1, 20)))
        self.assertEqual(result.blockers, [0, 1 << 25 | 1, 0, 1])
        result.decode(self.T.SLEEP << 28 | 1)
        self.assertEqual(result.waiting[-1]["blockers"], (0, 1 << 25 | 1, 0, 1))
        for word in (self.T.WAKE_UP << 28 | 500, self.T.BLOCKER << 28 | timer0 << 20 | 1):
            result.decode(word)
        self.assertEqual(result.blockers, [0, 1 << 25, 0, 1])
        # After a time stamp, the program tells how many guards there are. The event for the last one clears them all
        for word in (self.T.STAMP << 28 | 5000, self.T.BLOCKERS << 28 | 3 << 26 | 2, self.T.BLOCKER << 28 | guard << 20 | 1):
            self.assertEqual(result.blockers[3], {self.T.STAMP: 1, self.T.BLOCKERS: 0, self.T.BLOCKER: 2}[word >> 28])
            result.decode(word)
        self.assertEqual(result.blockers, [0, 0, 0, 0])

    def test_waiting(self):
        """The program only waits to be read before EM2 or EM3, which its sleep tells"""
        result = self.decoded(*self.start())
        self.assertFalse(result.is_waiting())
        result.decode(self.T.SLEEP << 28 | 500)
        self.assertFalse(result.is_waiting())
        for word in (self.T.WAKE_UP << 28 | 500, self.T.SLEEP_DEEP << 28 | 500):
            result.decode(word)
        self.assertTrue(result.is_waiting())
        # Both are sleeps for everything else, which know their kind before the wake-up tells it
        self.assertEqual([period["is_deep_next"] for period in result.waiting], [False, True])
        result.decode(self.T.WAKE_UP_DEEP << 28 | 1)
        self.assertFalse(result.is_waiting())


class Samples(unittest.TestCase):
    """The blocks of samples from the kit, of which its probe only keeps the newest one"""

    # Samples in a block, and their rate: a block takes 40 ms
    COUNT, RATE = 250, 6250

    def polled(self, *polls):
        """What the script says in the terminal after these polls: the time of each in ms, how long the calls of the J-Link's
        library took since the poll before, how long this poll itself took, and the time of the kit in ms for its newest block
        """
        state = types.SimpleNamespace(now=0.0, end=0.0, block=b"")

        def read_channel(channel):
            # The answer comes when the poll is over
            state.now = state.end
            return state.block

        probe = types.SimpleNamespace(write_channel=lambda channel, data: True, read_channel=read_channel, spent=0)
        said = io.StringIO()
        with contextlib.redirect_stderr(said), unittest.mock.patch.object(live, "host_time", lambda: state.now):
            current = live.Current(probe, live.Recording())
            for now, library, took, stamp in polls:
                header = struct.pack("<IIHH", live.Current.MAGIC, 0, live.Current.SAMPLES, 96 + 4 * self.COUNT)
                header += bytes(20) + struct.pack("<IH", self.RATE, self.COUNT) + bytes(26) + struct.pack("<fI", 3.3, stamp * 1000)
                state.block = header + bytes(24 + 4 * self.COUNT)
                state.now, state.end, probe.spent = (now - took) * 1e3, now * 1e3, probe.spent + library * 1e3
                current.poll()
                if now == self.PAUSED:
                    current.skip()
        return said.getvalue()

    # A poll at this time is the last one before the page stops the recording
    PAUSED = 45

    def test_all_blocks(self):
        self.assertEqual(self.polled((10, 1, 1, 0), (30, 15, 1, 0), (50, 1, 1, 40), (85, 30, 1, 80)), "")

    def test_slow_probe(self):
        """Seen with a USB hub: the J-Link didn't answer for a while"""
        said = self.polled((10, 1, 1, 0), (50, 1, 1, 40), (230, 175, 170, 200))
        self.assertIn("At 0.080 s, 120 ms of the current are missing: the J-Link took 170 ms to hand them over", said)

    def test_long_read(self):
        said = self.polled((10, 1, 1, 0), (50, 1, 1, 40), (190, 130, 1, 160))
        self.assertIn("80 ms of the current are missing: the script didn't ask for 140 ms, of which it waited 130 ms for the J-Link", said)

    def test_busy_computer(self):
        said = self.polled((10, 1, 1, 0), (50, 1, 1, 40), (190, 2, 1, 160))
        self.assertIn("the script didn't ask for 140 ms, and only waited 2 ms of that for the J-Link: this computer was busy", said)

    def test_kit_without_samples(self):
        said = self.polled((10, 1, 1, 0), (50, 1, 1, 40), (80, 1, 1, 40), (110, 1, 1, 40), (140, 1, 1, 160))
        self.assertIn("the kit didn't send them, although the script asked at least every 30 ms", said)

    def test_pause(self):
        """The page stopped the recording: nothing is wrong"""
        self.assertEqual(self.polled((10, 1, 1, 0), (self.PAUSED, 1, 1, 40), (5_000, 1, 1, 4_960), (5_040, 1, 1, 5_000)), "")


class WithoutProbe(unittest.TestCase):
    """What the current would have been without the debug probe, in the sleeps of a chip which needs 8 mA while it's active, 5 mA
    in EM1 and 0.02 mA in EM2
    """

    ACTIVE, EM1, DEEP = 8.0, 5.0, 0.02
    # In EM2 with the probe, which keeps the clocks running
    COVERED = 5.7

    def measured(self, *levels):
        """A trace on the clock of this computer, whose current had these values in mA, each for a number of ms. Then the chip
        was active for a long time
        """
        probe = types.SimpleNamespace(write_channel=lambda channel, data: True, spent=0)
        current = live.Current(probe, live.Recording())
        for ms, level in (*levels, (300, self.ACTIVE)):
            current.samples.extend([level] * round(10 * ms))
        current.rate, current.starts, current.block_size = 10_000, [0], len(current.samples)
        result = trace()
        result.current, result.from_host = current, lambda moment: moment
        return result

    def sent(self, result):
        """The bars of the probe, and what replaces the current: from when to when, and with how many mA"""
        messages = [json.loads(message) for _, message in result.recording.messages]
        return tuple([message[key] for message in messages if key in message] for key in ("probe", "without"))

    def check(self, result, bars, without):
        """Compare what was sent. The samples tell when the probe was turned on and off, to within two of them"""
        for found, expected in zip(self.sent(result), (bars, without), strict=True):
            self.assertEqual(len(found), len(expected), found)
            for this, other in zip(found, expected):
                for value, right in zip(this, other, strict=True):
                    self.assertAlmostEqual(value, right, delta=200 if right > 100 else 1e-6, msg=found)

    def test_rise(self):
        result = self.measured((2, 3.0), (3, self.DEEP), (0.1, self.ACTIVE), (2, self.DEEP), (5, self.EM1))
        # A short peak is no rise, and the current may drop first
        self.assertEqual(result.current.rise_after(1_000, 6_000), 6_000)
        self.assertEqual(result.current.rise_after(1_000, 20_000), 7_000)

    def test_undisturbed_sleep(self):
        """A sleep which the probe left alone tells what a sleeping chip needs, and a single unusual one changes nothing"""
        result = self.measured((10, self.ACTIVE), (10, self.DEEP))
        result.send_powered(10_000, True, 20_000, 19_300)
        self.assertAlmostEqual(result.deep_current, self.DEEP)
        self.check(result, [], [])
        for level in (0.02, 0.02, 0.26):
            result.learn(level)
        self.assertAlmostEqual(result.deep_current, self.DEEP)
        for level in (0.26, 0.26):
            result.learn(level)
        self.assertAlmostEqual(result.deep_current, 0.26)

    def test_sleep_in_em1(self):
        """Seen with the demo: such a sleep was taken for one in EM2 as long as its wake-up wasn't known. Its current was then
        the sleep current, also for the sleeps in EM2 after it which the probe covered
        """
        awake, probe = (1, self.ACTIVE), 0.5
        result = self.measured((10, self.ACTIVE), (10, self.DEEP), awake, (14, self.EM1 + probe), (5, self.EM1), awake, (9, self.COVERED))
        result.send_powered(10_000, True, 20_000, 19_300)
        # The CPU fell asleep in the middle of a read, and the script didn't come again for a while
        result.end, result.sent, result.powered = 21_000, {"is_deep_next": False}, [(20_500, 35_000)]
        result.send_guess()
        self.check(result, [[20_500, 35_000]], [])
        self.assertAlmostEqual(result.deep_current, self.DEEP)
        result.send_powered(21_000, False, 40_000, 39_300)
        # The probe was powered for the whole next sleep, which is one in EM2
        result.powered = [(40_500, 55_000)]
        result.send_powered(41_000, True, 50_000, 49_300)
        self.check(result, [[20_500, 35_000], [40_500, 50_000]], [[41_300, 49_300, self.DEEP]])

    def test_guess(self):
        """Without a wake-up, the current tells until when the chip slept. That's only a guess, which the wake-up replaces"""
        result = self.measured((10, self.ACTIVE), (3, 3.0), (6, self.DEEP), (1, self.ACTIVE), (200, self.EM1))
        # The program waited to be read before it fell asleep
        result.end, result.sent, result.powered = 10_000, {"is_deep_next": True, "waited": 3_000}, [(9_000, 13_000)]
        result.send_guess()
        # Not the current of the sleep in EM1 which followed, nor until then
        self.check(result, [[9_000, 13_000]], [[10_300, 13_000, self.DEEP]])
        self.assertIsNone(result.deep_current)
        result.send_powered(10_000, True, 19_000, 18_300)
        # The bar isn't sent again
        self.check(result, [[9_000, 13_000]], [[10_300, 13_000, self.DEEP]] * 2)
        self.assertAlmostEqual(result.deep_current, self.DEEP)

    def test_guess_which_was_wrong(self):
        """The CPU woke up while the probe was powered: the sleep after that gets its part of the time, and no second bar"""
        awake = (1, self.ACTIVE)
        result = self.measured((10, self.ACTIVE), (10, self.DEEP), awake, (19, 5.5), awake, (4, self.COVERED), (10, self.DEEP))
        result.send_powered(10_000, True, 20_000, 19_300)
        result.end, result.sent, result.powered = 21_000, {"is_deep_next": False}, [(20_500, 45_000)]
        result.send_guess()
        result.send_powered(21_000, False, 40_000, 39_300)
        result.send_powered(41_000, True, 55_000, 54_300)
        self.check(result, [[20_500, 45_000]], [[41_300, 45_000, self.DEEP]])

    def test_short_sleep(self):
        """What replaces the current stays inside the sleep, also if the current never was as low as that in it"""
        result = self.measured((10, self.ACTIVE), (0.4, self.DEEP), (2.2, 3.0))
        result.learn(self.DEEP)
        result.powered = [(10_400, 12_200)]
        result.send_powered(10_000, True, 13_000, 12_300)
        self.check(result, [[10_400, 12_200]], [[10_400, 12_300, self.DEEP]])

    def test_probe_which_keeps_the_chip_up(self):
        """A chip with a crystal keeps it running for a whole sleep if the probe is still powered when the CPU falls asleep. The
        clock of this computer isn't exact enough to tell whether it was
        """
        result = self.measured((10, self.ACTIVE), (15, 2.6))
        result.learn(self.DEEP)
        result.powered = [(5_000, 9_900)]
        result.send_powered(10_000, True, 25_000, 24_300)
        self.check(result, [[5_000, 25_000]], [[10_300, 24_300, self.DEEP]])
        # Such a sleep doesn't tell what a sleeping chip needs
        self.assertAlmostEqual(result.deep_current, self.DEEP)

    def test_before_the_first_wake_up(self):
        """Nothing is known about that time, not even whether the CPU slept"""
        kinds = live.Trace
        awake, asleep = (kinds.WAKE_UP_DEEP, (0, 8), (0, 20)), (kinds.SLEEP_DEEP, (3, 8), (500, 20))
        result = Words().decoded((kinds.STAMP, (1000, 28)), (kinds.TICK, (5000, 28)), awake, asleep)
        current = self.measured((5, self.DEEP), (10, 3.0), (4.5, self.DEEP), (0.5, self.ACTIVE), (10, self.DEEP)).current
        result.current, result.from_host, result.powered = current, lambda moment: moment, [(5_000, 15_000)]
        result.send_period(result.waiting[0], 20_000)
        self.check(result, [[5_000, 15_000]], [])
        self.assertIsNone(result.deep_current)


class Schedule(unittest.TestCase):
    """When the script reads the next time, for a program which sleeps in EM2 between its wake-ups"""

    TICK = 1e6 / 32768

    def reads(self, alarms):
        """After how many ms the program is expected to be read again, for each of these reads: the ms since the read
        before, and the ms until the next alarm of the program"""
        result, now, tick, found = trace(), 1e9, 1000, []
        result.program.trace = 0x2000_0000
        result.probe = types.SimpleNamespace(write=lambda address, value: None)
        result.tick_length, result.direction, result.is_asleep, result.is_deep_next = self.TICK, 1, True, True
        result.errors.extend([1e-4] * 5)
        result.rises.extend([100] * 3)
        for since, alarm in alarms:
            now, tick = now + since * 1e3, tick + round(since * 1e3 / self.TICK)
            result.ticks.append((now, tick))
            result.read += 4
            result.schedule(now, tick + round(alarm * 1e3 / self.TICK))
            found.append((result.expected - now) / 1e3)
        return found

    def test_alarm_which_is_far(self):
        for expected, alarm in zip(self.reads([(500, 300), (300, 1200), (1200, 101)]), (300, 1200, 101)):
            self.assertAlmostEqual(expected, alarm, delta=0.1)

    def test_alarms_which_are_soon(self):
        """Seen with two tasks which blink: after the second alarm in a row which was less than 100 ms away, the script came
        500 ms later, found the chip asleep, and tried 18 times until the next wake-up"""
        found = self.reads([(490, 2.4), (2.4, 392.1), (392.1, 85.5), (85.5, 99.3), (99.3, 401)])
        for expected, alarm in zip(found, (2.4, 392.1, 85.5, 99.3, 401)):
            self.assertAlmostEqual(expected, alarm, delta=0.1)

    def test_program_which_wakes_up_all_the_time(self):
        """Not at every alarm of a program which sleeps for 3 ms at a time: that would be nothing but reads"""
        found = self.reads([(500, 3)] + [(3, 3)] * 3 + [(500, 3)] * 2)
        self.assertEqual([round(expected) for expected in found[:3] + found[4:]], [3] * 5)
        self.assertGreater(found[3], 100)
        found = self.reads([(500, 3)] + [(3, 3), (3, 3), (3, 3), (100, 3), (100, 3), (100, 3), (100, 3), (100, 3)])
        self.assertEqual(sum(expected < 10 for expected in found), 4, found)


class FakeProbe:
    """A chip whose memory is the words at these addresses, and which is awake"""

    def __init__(self, memory):
        self.memory, self.is_powered, self.called = memory, False, None

    def connect(self):
        pass

    def power(self, is_on):
        self.is_powered = is_on
        return live.host_time()

    def read(self, address, count):
        return [self.memory.get(address + 4 * n, 0) for n in range(count)]

    def write(self, address, value):
        self.memory[address] = value

    def call(self, word):
        self.called = word


class Find(unittest.TestCase):
    """The first look at the trace of a program"""

    TRACE, EVENTS, COUNTER = 0x2000_0100, 0x2000_0200, 0x4004_6018

    def header(self, capacity):
        header = [live.Trace.MAGIC, self.EVENTS, capacity, 0, 32768, 19_000_000, self.COUNTER, 0xFFFFFFFF]
        return {self.TRACE + 4 * n: word for n, word in enumerate(header)}

    def find(self, capacity, memory=None):
        """The trace, its probe and the messages for the page, after the script has looked for a buffer of this size"""
        probe = FakeProbe(self.header(capacity) if memory is None else memory)
        program = types.SimpleNamespace(trace=self.TRACE, vectors=0, handlers=lambda first, count: [])
        recording = live.Recording()
        result = live.Trace(probe, program, types.SimpleNamespace(is_available=True), recording)
        result.find()
        messages = [json.loads(message) for _, message in recording.messages]
        return result, probe, [message["status"] for message in messages if "status" in message]

    def test_buffer(self):
        result, probe, status = self.find(1024)
        self.assertEqual((result.capacity, result.program.trace, status), (1024, self.TRACE, []))
        # The program is asked to wait for the script
        self.assertEqual(probe.memory[self.TRACE + live.Trace.READ_AT], 1)
        # It was found without a call, so that one is taken back
        self.assertEqual(probe.called, 0)

    def test_sleeping_program(self):
        """An EFM32PG1B in EM2: its memory reads as 0. The script calls the program, and neither stops the CPU nor writes"""
        result, probe, status = self.find(1024, {})
        self.assertEqual((result.header, probe.called, probe.memory, status), (None, live.Trace.MAGIC, {}, []))
        # The program has answered: it's awake, and has taken the call
        probe.memory.update(self.header(1024))
        probe.called = 0
        result.find()
        self.assertEqual((result.capacity, probe.called), (1024, 0))
        self.assertEqual(probe.memory[self.TRACE + live.Trace.READ_AT], 1)

    def test_pause(self):
        """A call which the program hasn't answered doesn't stay when the page stops the recording"""
        result, probe, _ = self.find(1024, {})
        result.pause()
        self.assertEqual((probe.called, probe.memory, probe.is_powered), (0, {}, False))

    def test_buffer_without_room(self):
        """`TraceBuffer<0>` of a HAL which still builds it: the script divided by its size"""
        result, probe, status = self.find(0)
        self.assertIsNone(result.program.trace)
        self.assertEqual(len(status), 1)
        self.assertIn("TraceBuffer", status[0])
        # The program is left alone
        self.assertEqual(probe.memory[self.TRACE + live.Trace.READ_AT], 0)
        self.assertFalse(probe.is_powered)
        result.poll()


def dump(entries, depth=0, lines=None, labels=None):
    """What `readelf --debug-dump=info` prints for these entries: `(tag, attributes, entries inside)` each

    The attribute `label` names an entry for the other ones: `@label` as a value refers to it.
    """
    is_outermost = lines is None
    lines, labels = ([], {}) if is_outermost else (lines, labels)
    for tag, attributes, *inside in entries:
        offset = 0x100 + 0x10 * len([line for line in lines if "Abbrev Number: 1 " in line])
        labels[attributes.get("label")] = offset
        lines.append(f" <{depth}><{offset:x}>: Abbrev Number: 1 (DW_TAG_{tag})")
        for key, value in attributes.items():
            if key == "name":
                value = f"(indirect string, offset: 0x1234): {value}"
            if key != "label":
                lines.append(f"    <{offset + 1:x}>   DW_AT_{key:<18}: {value}")
        dump(inside[0] if inside else [], depth + 1, lines, labels)
        lines.append(f" <{depth + 1}><{offset + 9:x}>: Abbrev Number: 0")
    text = "\n".join(lines)
    return re.sub(r"@(\w+)", lambda match: f"<{labels[match[1]]:#x}>", text) if is_outermost else None


def future(label, state, awaits):
    """The future of an `async fn`: where its state is, and the file, the line and the awaited type of each of its `.await`s"""
    variants = [("variant", {"discr_value": 0}, [("member", {"name": "0", "type": "@unit", "data_member_location": 0})])]
    suspends = []
    for number, (file, line, awaited, offset) in enumerate(awaits):
        member = {"name": str(3 + number), "type": f"@{label}{number}", "decl_file": file, "decl_line": line, "data_member_location": 0}
        variants.append(("variant", {"discr_value": 3 + number}, [("member", member)]))
        awaitee = [("member", {"name": "__awaitee", "type": f"@{awaited}", "data_member_location": offset})]
        suspends.append(("structure_type", {"name": f"Suspend{number}", "label": f"{label}{number}"}, awaitee))
    state = ("member", {"name": "__state", "type": "@u8", "data_member_location": state, "artificial": 1})
    part = ("variant_part", {"discr": f"@{label}_state"}, [(state[0], {**state[1], "label": f"{label}_state"}), *variants])
    return [("structure_type", {"name": "{async_fn_env#0}", "label": label, "byte_size": 24}, [part]), *suspends]


# A program with one task function, `app::blink`, which has two tasks. `blink` waits for a timer in the line 12, and for
# `app::wait` in the line 15. That one waits in another file for a join of two futures of `app::leaf`, of which each is
# either still there (0) or done (1)
MAYBE_DONE = [
    ("variant_part", {"discr": "@done"}, [
        ("member", {"label": "done", "type": "@u8", "data_member_location": 0, "artificial": 1}),
        ("variant", {"discr_value": 0}, [("member", {"name": "Future", "type": "@there", "data_member_location": 0})]),
        ("variant", {"discr_value": 1}, [("member", {"name": "Done", "type": "@unit", "data_member_location": 0})]),
    ]),
    ("structure_type", {"name": "Future", "label": "there"}, [("member", {"name": "__0", "type": "@leaf", "data_member_location": 4})]),
]  # fmt: skip
INFO = dump([
    ("compile_unit", {"name": "src/main.rs", "stmt_list": "0x40", "comp_dir": "/work/app"}, [
        ("base_type", {"name": "u8", "label": "u8", "byte_size": 1}),
        ("structure_type", {"name": "()", "label": "unit", "byte_size": 0}),
        ("namespace", {"name": "timer"}, [("structure_type", {"name": "Timer<app::Clock<u8>>", "label": "timer", "byte_size": 8})]),
        ("namespace", {"name": "join"}, [
            ("structure_type", {"name": "MaybeDone<app::leaf::{async_fn_env#0}>", "label": "maybe", "byte_size": 12}, MAYBE_DONE),
            ("structure_type", {"name": "Join<app::leaf::{async_fn_env#0}>", "label": "join", "byte_size": 24}, [
                ("member", {"name": "a", "type": "@maybe", "data_member_location": 0}),
                ("member", {"name": "b", "type": "@maybe", "data_member_location": 12}),
            ]),
        ]),
        ("namespace", {"name": "raw"}, [
            ("structure_type", {"name": "TaskHeader", "label": "header", "byte_size": 40}, [
                ("member", {"name": "poll_fn", "type": "@u8", "data_member_location": 36}),
            ]),
            ("structure_type", {"name": "TaskStorage<app::__blink_task::__blink_task_inner_function::{async_fn_env#0}>", "byte_size": 96}, [
                ("template_type_param", {"name": "F", "type": "@blink"}),
                ("member", {"name": "raw", "type": "@header", "data_member_location": 0}),
                ("member", {"name": "future", "type": "@blink", "data_member_location": 40}),
            ]),
            ("structure_type", {"name": "TaskPoolHolder<192, 4>", "label": "pool", "byte_size": 192}),
        ]),
        ("namespace", {"name": "app"}, [
            ("namespace", {"name": "__blink_task"}, [
                ("namespace", {"name": "__blink_task_inner_function"}, future("blink", 40, [(1, 12, "timer", 0), (1, 15, "wait", 4)])),
            ]),
            ("namespace", {"name": "blink"}, [
                ("variable", {"name": "POOL", "type": "@pool", "location": "5 byte block: 3 0 1 0 20 \t(DW_OP_addr: 20000100)"}),
            ]),
            ("namespace", {"name": "wait"}, future("wait", 0, [(2, 30, "join", 4)])),
            ("namespace", {"name": "leaf"}, future("leaf", 0, [(2, 40, "timer", 4)])),
        ]),
    ]),
])  # fmt: skip
LINES = """
  Offset:                      0x40
 The Directory Table (offset 0x1c):
  1\tsrc
  2\t/home/me/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/helper-1.2.0

 The File Name Table (offset 0x2ff):
  Entry\tDir\tTime\tSize\tName
  1\t1\t0\t0\tmain.rs
  2\t2\t0\t0\tsrc/wait.rs

 Line Number Statements:
  [0x00000100]  Extended opcode 2: set Address to 0x8000
"""
POOL = 0x2000_0100
# The offsets in a task: the function which polls it, its state, and inside `wait`: its state, the two futures of its join with
# whether they are done, and the state of each
POLL, BLINK, WAIT, DONE_A, LEAF_A, DONE_B, LEAF_B = 36, 80, 44, 48, 52, 60, 64


class SleepyProbe(FakeProbe):
    """A chip which is asleep during some of its reads, and then answers with 0. `naps` tells for each read whether it's one"""

    def __init__(self, memory, naps=()):
        super().__init__(memory)
        self.naps, self.reads = iter(naps), 0

    def read(self, address, count):
        self.reads += 1
        return [0] * count if next(self.naps, False) else super().read(address, count)


def task_memory(number, poll=0x8001, **bytes_at):
    """The memory of a task: the function which polls it, and bytes at some offsets"""
    memory = {POOL + 96 * number + POLL: poll}
    for name, value in bytes_at.items():
        address = POOL + 96 * number + globals()[name.upper()]
        memory[address & ~3] = memory.get(address & ~3, 0) | value << 8 * (address & 3)
    return memory


class Waits(unittest.TestCase):
    """Where the tasks of a program wait, from its debug information and its memory"""

    @classmethod
    def setUpClass(cls):
        cls.tasks = waits.Debug(INFO, LINES).tasks()

    def memory(self, memory, naps=(), timeout=5, **trace):
        probe = SleepyProbe(memory, naps)
        return probe, waits.Memory(probe, time.monotonic() + timeout, **trace)

    def report(self, memory, naps=(), timeout=5):
        probe, memory = self.memory(memory, naps, timeout)
        out = io.StringIO()
        return waits.report(self.tasks, memory, out=out), out.getvalue().splitlines(), probe

    def test_tasks(self):
        found = [(task.name, task.address, task.offset, task.spawned) for task in self.tasks]
        self.assertEqual(found, [("blink #0", POOL, 40, 36), ("blink #1", POOL + 96, 40, 36)])

    def test_names(self):
        paths = [("app", "buttons", "task"), ("app", "display", "task"), ("app", "blink"), ("app", "kit", "main")]
        self.assertEqual(waits.distinct(paths), ["buttons::task", "display::task", "blink", "main"])
        self.assertEqual(waits.plain("a::Join<b::X<c>, d::Y<e<f>>>", 0), "a::Join")
        self.assertEqual(waits.plain("a::Join<b::X<c>, d::Y<e<f>>>", 1), "a::Join<b::X, d::Y>")

    def test_places(self):
        """Each `.await` with its file and line, down to a type which is no `async fn`, also through the variants of an enum"""
        memory = task_memory(0, blink=3) | task_memory(1, blink=4, wait=3, done_a=1, done_b=0, leaf_b=3)
        is_complete, lines, _ = self.report(memory)
        self.assertTrue(is_complete)
        self.assertEqual(lines, [
            "blink #0",
            "   /work/app/src/main.rs:12  for timer::Timer<app::Clock>",
            "blink #1",
            "   /work/app/src/main.rs:15",
            "      helper-1.2.0/src/wait.rs:30  for join::Join",
            "         helper-1.2.0/src/wait.rs:40  for timer::Timer<app::Clock>",
        ])  # fmt: skip

    def test_tasks_which_do_not_wait(self):
        memory = task_memory(0, poll=0) | task_memory(1, blink=1)
        self.assertEqual(self.report(memory)[1], ["blink #0  wasn't spawned", "blink #1  has ended"])
        memory = task_memory(0, blink=0) | task_memory(1, blink=4, wait=0)
        lines = ["blink #0  was spawned, and hasn't run yet", "blink #1", "   /work/app/src/main.rs:15", "      hasn't run yet"]
        self.assertEqual(self.report(memory)[1], lines)
        # Not the program of this file
        self.assertIn("is it the program on the chip?", self.report(task_memory(0, blink=9) | task_memory(1, blink=1))[1][0])

    def test_another_program(self):
        """The places of another build would be wrong ones: the start of the vector table tells"""
        handlers = [0x8101, 0x8201, 0x8301]
        memory = task_memory(0, blink=3) | task_memory(1, blink=3) | {4 * n: handler for n, handler in enumerate(handlers)}
        for naps in ((), [False, False, True, True, False, True, True]):
            probe, found = self.memory(dict(memory), naps)
            out = io.StringIO()
            self.assertTrue(waits.report(self.tasks, found, 0, handlers, out))
            self.assertEqual(len(out.getvalue().splitlines()), 4)
        probe, found = self.memory(memory | {4: 0x8205})
        out = io.StringIO()
        self.assertFalse(waits.report(self.tasks, found, 0, handlers, out))
        self.assertEqual(out.getvalue().count("\n"), 1)
        self.assertIn("another one than this file", out.getvalue())

    def test_sleeping_chip(self):
        """A word only counts if the chip was awake before and after it: it answers with zeros while it sleeps"""
        memory = task_memory(0, blink=3) | task_memory(1, blink=3)
        awake = ["blink #0", "   /work/app/src/main.rs:12  for timer::Timer<app::Clock>", "blink #1"]
        # It sleeps for at least two reads at a time. A shorter sleep between two looks at the anchor would go unnoticed, and
        # that's why everything is read twice
        random = __import__("random").Random(1)
        often = [nap for _ in range(100) for nap in [False] * random.randint(1, 6) + [True] * random.randint(2, 5)]
        for naps in ([True] * 7, [False, False, True, True, False, True, True], often):
            is_complete, lines, probe = self.report(memory, naps)
            self.assertEqual((is_complete, lines[:3]), (True, awake), naps)
        # Two sleeps which are shorter than a read, each right between two looks at the anchor: a word which is 0 is read more
        # often than twice
        self.assertEqual(self.report(memory, [False, False, True, False, True])[1][:3], awake)
        # Never awake for long enough: nothing is told which wasn't read
        is_complete, lines, _ = self.report(memory, itertools.cycle([False, True, True]), timeout=0.05)
        self.assertFalse(is_complete)
        self.assertEqual(lines[:2], ["blink #0  couldn't be read", "blink #1  couldn't be read"])
        is_complete, lines, _ = self.report(memory, itertools.repeat(True), timeout=0.05)
        self.assertFalse(is_complete)
        self.assertIn("The chip can't be read", lines[0])

    def test_task_which_runs(self):
        """A task which changes while it's read is read again, so that all of its places are from one moment"""

        class Busy(SleepyProbe):
            """A chip whose memory changes before some of its reads: `steps` has what changes, by the number of the read"""

            def read(self, address, count):
                self.memory.update(self.steps.get(self.reads, {}))
                return super().read(address, count)

        def report(steps):
            probe = Busy(task_memory(0, blink=3) | task_memory(1, poll=0))
            probe.steps = steps
            out = io.StringIO()
            waits.report(self.tasks, waits.Memory(probe, time.monotonic() + 5), out=out)
            return out.getvalue().splitlines()

        # It goes on once, while its first place is read
        later = task_memory(0, blink=4, wait=3, done_a=1, done_b=1)
        for read in range(2, 5):
            lines = report({read: later})
            self.assertEqual(lines[:2], ["blink #0", "   /work/app/src/main.rs:15"])
            self.assertEqual(lines[2], "      helper-1.2.0/src/wait.rs:30  for join::Join<app::leaf::{async_fn_env#0}>")

        class Restless(SleepyProbe):
            """A chip whose task is at another place whenever somebody looks"""

            def read(self, address, count):
                if address == POOL + BLINK:
                    self.memory.update(later if self.memory[address] == 3 else task_memory(0, blink=3))
                return super().read(address, count)

        out = io.StringIO()
        waits.report(self.tasks, waits.Memory(Restless(task_memory(0, blink=3)), time.monotonic() + 5), out=out)
        self.assertEqual(out.getvalue().splitlines()[0], "blink #0  (it ran meanwhile: this may be a mix of two moments)")

    def test_program_with_a_trace(self):
        """It's called, and once it's known to be the one on the chip, it's asked to wait, and gets signs until it's released"""
        header = 0x2000_0400
        memory = task_memory(0, blink=3) | task_memory(1, blink=3) | {header: live.Trace.MAGIC}
        probe, found = self.memory(memory, [True] * 5, header=header, layout=live.Trace)
        self.assertEqual((probe.called, probe.memory), (live.Trace.MAGIC, memory))
        found.SIGN = 0
        found.find([POOL + POLL])
        self.assertEqual((probe.called, probe.memory[header + live.Trace.READ_AT]), (0, 1))
        waits.where(self.tasks[0], found)
        self.assertGreater(probe.memory[header + live.Trace.READING], 2)
        found.release()
        self.assertEqual(probe.memory[header + live.Trace.READ_AT], 0)

        # Another program: nothing is written to its memory
        memory = task_memory(0, blink=3)
        probe, found = self.memory(dict(memory), header=header, layout=live.Trace)
        found.find([POOL + POLL])
        waits.where(self.tasks[0], found)
        found.release()
        self.assertEqual(probe.memory, memory)



class Places(unittest.TestCase):
    """Where the tasks wait, as the live view reads it between the events of a program: the one of `Waits`, with both tasks"""

    T = live.Trace

    @classmethod
    def setUpClass(cls):
        cls.tasks = {task.address: task for task in waits.Debug(INFO, LINES).tasks()}

    def trace(self, memory):
        """A trace of that program, whose CPU woke up and fell asleep once, without a task"""
        program = types.SimpleNamespace(trace=0x2000_0000, task=lambda address: ("blink", POOL), interrupt=str)
        current = types.SimpleNamespace(
            is_available=False, rate=0, starts=[], from_host=lambda moment: moment, last_poll=math.inf, poll=lambda: None
        )
        result = live.Trace(SleepyProbe(memory), program, current, live.Recording(), self.tasks)
        result.core_clock, result.capacity, result.read, result.tasks = 16_000_000, 1024, 0, [POOL, POOL + 96]
        for word in ((self.T.STAMP, 1000), (self.T.TICK, 5000)):
            result.decode(word[0] << 28 | word[1])
        self.run_tasks(result)
        return result

    def run_tasks(self, result, *tasks, wake_up=None):
        """The CPU wakes up, polls the tasks with these numbers, and falls asleep"""
        kinds = [(wake_up or self.T.WAKE_UP, 1)]
        kinds += [(kind, task) for task in tasks for kind in (self.T.TASK_START, self.T.TASK_END)]
        for kind, value in [*kinds, (self.T.SLEEP, 1)]:
            result.decode(kind << 28 | value << 20 | 100)

    def look(self, result, during=()):
        """A look, during which the program polls the tasks with these numbers. Returns the addresses of the tasks which it read"""
        result.looks = result.look(0)
        read = [address for address, _ in result.looks[0]] if result.looks else []
        result.watched = 2 + 2 * len(during) if during else 0
        if during:
            self.run_tasks(result, *during)
        result.keep_places()
        return read

    def sent(self, result):
        """Where the tasks wait according to the last message: the name of the row, the time and the place, for each"""
        names = {lane["id"]: lane["name"] for lane in result.lanes.values()}
        waits = json.loads(result.recording.messages[-1][1]).get("waits", [])
        return [(names[lane], moment, result.recording.places[place]) for lane, moment, place in waits]

    TIMER = {"short": "main.rs:12", "lines": [[0, "/work/app/src/main.rs:12", "Timer<Clock>"]]}
    JOIN = {
        "short": "main.rs:15",
        "lines": [[0, "/work/app/src/main.rs:15", ""], [1, "helper-1.2.0/src/wait.rs:30", "Join"], [2, "helper-1.2.0/src/wait.rs:40", "Timer<Clock>"]],
    }

    def test_places(self):
        """The places come with the events of the moment at which the CPU fell asleep, and each place only once"""
        joined = task_memory(1, blink=4, wait=3, done_a=1, done_b=0, leaf_b=3)
        result = self.trace(task_memory(0, blink=3) | joined)
        self.assertEqual(self.look(result), [POOL, POOL + 96])
        result.send_period(result.waiting.popleft(), 20_000)
        self.assertEqual(self.sent(result), [("blink (1)", 20_000, self.TIMER), ("blink (2)", 20_000, self.JOIN)])
        # The same place again, and a task which waits where the other one did
        result.probe.memory.update(task_memory(0, blink=4, wait=3, done_a=1, done_b=0, leaf_b=3))
        self.run_tasks(result, 0)
        self.assertEqual(self.look(result), [POOL])
        result.send_period(result.waiting.popleft(), 30_000)
        self.assertEqual(self.sent(result), [("blink (1)", 30_000, self.JOIN)])
        self.assertEqual(result.recording.places, [self.TIMER, self.JOIN])

    def test_only_what_ran(self):
        """A task is only read again after it was polled, and then with one read: the words which told its place the last time"""
        joined = task_memory(1, blink=4, wait=3, done_a=1, done_b=0, leaf_b=3)
        result = self.trace(task_memory(0, blink=3) | joined)
        self.look(result)
        self.run_tasks(result)
        self.assertEqual(self.look(result), [])
        self.run_tasks(result, 1)
        reads = result.probe.reads
        self.assertEqual(self.look(result), [POOL + 96])
        self.assertEqual(result.probe.reads - reads, 1)

    def test_after_the_events_were_sent(self):
        """The moment of a look during a sleep whose events are already on the page is the end of these"""
        result = self.trace(task_memory(0, blink=3))
        result.send_period(result.waiting.popleft(), 20_000)
        self.look(result)
        self.assertEqual(self.sent(result), [("blink (1)", 20_000, self.TIMER)])

    def test_task_which_runs_meanwhile(self):
        """A task which was polled during the look may have been read in the middle of that: only the other one counts"""
        result = self.trace(task_memory(0, blink=3) | task_memory(1, blink=3))
        self.assertEqual(self.look(result, during=[1]), [POOL, POOL + 96])
        result.send_period(result.waiting.popleft(), 20_000)
        self.assertEqual(self.sent(result), [("blink (1)", 20_000, self.TIMER)])
        # It's read again the next time
        self.assertEqual(self.look(result), [POOL + 96])
        # Not before the words of that time were read
        self.run_tasks(result, 0)
        result.looks = result.look(0)
        result.watched = 4
        result.keep_places()
        self.assertIsNotNone(result.looks)
        self.assertIsNone(result.look(1))

    def test_nothing_while_a_task_runs(self):
        result = self.trace(task_memory(0, blink=3))
        result.decode(self.T.WAKE_UP << 28 | 1 << 20 | 100)
        result.decode(self.T.TASK_START << 28 | 0 << 20 | 100)
        self.assertIsNone(result.look(0))

    def test_missing_words(self):
        """Any task may have run in the words which were lost"""
        result = self.trace(task_memory(0, blink=3) | task_memory(1, blink=3))
        self.look(result)
        result.looks = result.look(0)
        result.cut()
        result.keep_places()
        self.assertIsNone(result.looks)
        self.assertEqual(list(result.unread), [POOL, POOL + 96])
        # Nothing before the next time stamp
        self.assertIsNone(result.look(0))

    def test_chip_which_slept(self):
        """The memory of an EFM32PG1B is 0 in EM2 and EM3. If the chip really slept during the look, then nothing of it counts"""
        for due, kept in ((0, 1), (10_000, 0)):
            result = self.trace(task_memory(0, blink=3))
            result.due = due
            result.looks = result.look(0)
            result.watched = 2
            self.run_tasks(result, wake_up=self.T.WAKE_UP_DEEP)
            result.keep_places()
            self.assertEqual(len(result.lanes), kept)

    def test_rows(self):
        """A task which waits gets a row, also if it never runs. One which has ended, or was never spawned, only has its own"""
        result = self.trace(task_memory(0, blink=1) | task_memory(1, poll=0))
        self.look(result)
        self.assertEqual(result.lanes, {})
        result = self.trace(task_memory(0, blink=3))
        result.task_lane(0)
        result.probe.memory.update(task_memory(0, blink=1))
        self.look(result)
        result.send_period(result.waiting.popleft(), 20_000)
        self.assertEqual(self.sent(result), [("blink (1)", 20_000, "has ended")])

    def test_words(self):
        self.assertEqual(live.spans([]), [])
        # What is up to 24 bytes apart is faster as one read
        self.assertEqual(live.spans({0x100, 0x104, 0x11C, 0x200, 0x138}), [(0x100, 8), (0x138, 1), (0x200, 1)])
        name = "core::future::poll_fn::PollFn<embassy_sync::signal::{impl#2}::wait::{closure_env#0}>"
        self.assertEqual(live.brief(name), "PollFn<signal::wait>")
        self.assertEqual(live.brief("app::buttons::ReceiveFuture<app::raw::Mutex, app::Event, 8>"), "ReceiveFuture<Mutex, Event, 8>")
        self.assertEqual(live.brief("Select"), "Select")

    def test_short(self):
        """The line which stands for a place is the innermost one of the program itself, as long as there is only one"""
        wait = waits.Wait

        def short(place):
            return live.Trace.describe(place)["short"]

        hal = wait("/home/me/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/hal-0.2.0/src/gpio/exti.rs", 391, "ExtiFuture", [])
        inner = wait("/work/app/src/buttons/mod.rs", 25, None, [hal])
        self.assertEqual(short(wait("/work/app/src/board.rs", 68, None, [inner])), "buttons/mod.rs:25")
        self.assertEqual(short(wait("/work/app/src/board.rs", 68, None, [hal])), "board.rs:68")
        both = wait("/work/app/src/board.rs", 68, "Select", [inner, wait("/work/app/src/board.rs", 70, "Timer", [])])
        self.assertEqual(short(both), "board.rs:68")

    def test_page_which_is_opened_later(self):
        """It gets all the places, and for each row the last one whose message is gone"""
        recording = live.Recording()
        first, second = recording.add_place("has ended"), recording.add_place(self.TIMER)
        self.assertEqual((first, second, recording.add_place("has ended")), (0, 1, 0))
        recording.add({"waits": [[4, 100, first], [5, 100, second]]})
        recording.add({"waits": [[4, 200, second]]})
        start = json.loads(next(recording.follow())[0])
        self.assertEqual((start["places"], start["waits"]), (["has ended", self.TIMER], []))
        recording.clear()
        start = json.loads(next(recording.follow())[0])
        self.assertEqual(sorted(start["waits"]), [[4, 200, second], [5, 100, second]])



class Lost(unittest.TestCase):
    """Why events are lost: a buffer which is too small is told from a read which came too late"""

    def lost(self, words, since, took=10, inside=5, late=(0, 0), slow=(0, 0), asleep=0, planned=100):
        """The reason for the page and what the terminal says, for a program which wrote this many words in the ms since the
        last read, into a buffer for 1024. The read in which that's found took `took` ms so far, `inside` of them in the J-Link's
        library. Before it, the script came `late` (ms, and ms in the library before that), its longest attempt which didn't
        work was `slow` (the same), and it found the chip asleep at `asleep` attempts. The read was due after `planned` ms
        """
        result, now = trace(), 1e9
        result.program.trace = 0x2000_0000
        result.probe = types.SimpleNamespace(spent=inside * 1e3, write=lambda address, value: None)
        result.word_time = 60
        result.reads.append((now - since * 1e3, 0))
        result.expected = now - (since - planned) * 1e3
        result.began, result.began_spent = now - took * 1e3, 0
        result.late, result.asleep = (late[0] * 1e3, late[1] * 1e3), asleep
        result.slow = (slow[0] * 1e3, slow[1] * 1e3)
        said = io.StringIO()
        with contextlib.redirect_stderr(said), unittest.mock.patch.object(live, "host_time", lambda: now):
            result.lose(words)
        messages = [json.loads(message) for _, message in result.recording.messages]
        (message,) = [message for message in messages if "lost" in message]
        self.assertEqual(message["lost"], words)
        self.assertIn(f"{words} events are lost: the program wrote {words} words into its buffer for 1024", said.getvalue())
        return message["why"], said.getvalue()

    def test_small_buffer(self):
        """The script came in time, and the read was quick: the program writes more between two reads than its buffer holds"""
        why, said = self.lost(1100, 110)
        self.assertEqual(why, "small")
        self.assertIn("The buffer is too small", said)

    def test_fast_program(self):
        """6000 words take the probe 360 ms to read, and the program wrote them in 300"""
        self.assertEqual(self.lost(6000, 300)[0], "fast")
        # Also if the script was late besides
        self.assertEqual(self.lost(6000, 300, late=(200, 5))[0], "fast")

    def test_slow_probe_during_the_read(self):
        """A read which the J-Link answers after 700 ms: seen with a USB hub, as a gap of 0.76 s"""
        why, said = self.lost(1500, 800, took=700, inside=690)
        self.assertEqual(why, "probe")
        self.assertIn("The J-Link took 690 ms for a read", said)
        # Also if that read didn't work, and the next one found the loss
        self.assertEqual(self.lost(1500, 800, slow=(700, 690), asleep=1)[0], "probe")

    def test_slow_probe_before_the_read(self):
        """The J-Link kept the script waiting for the samples of the current, so it came late for the events"""
        why, said = self.lost(1500, 500, late=(300, 280))
        self.assertEqual(why, "probe")
        self.assertIn("came 300 ms late, of which it waited 280 ms for the J-Link", said)

    def test_busy_computer(self):
        """The script didn't get to run, before the read or during it"""
        why, said = self.lost(1500, 500, late=(300, 5))
        self.assertEqual(why, "busy")
        self.assertIn("The script came 300 ms late", said)
        why, said = self.lost(1500, 800, took=700, inside=40)
        self.assertEqual(why, "busy")
        self.assertIn("A read took 700 ms", said)

    def test_usual_delays(self):
        """A read of 40 ms, and a script which comes a few ms late, are as usual: the buffer is what's too small"""
        self.assertEqual(self.lost(1100, 150, took=45, inside=40, late=(6, 5))[0], "small")

    def test_chip_which_was_asleep(self):
        """The script came in time, but the chip slept at each attempt, and the read came 300 ms after it was due"""
        why, said = self.lost(1100, 400, asleep=3)
        self.assertEqual(why, "asleep")
        self.assertIn("due after 100 ms, but the chip was asleep at each of the 3 attempts", said)
        # One attempt which failed, and a read which still came about when it was due
        self.assertEqual(self.lost(1100, 130, asleep=1)[0], "small")

    def test_nothing_known_before_the_first_read(self):
        result = trace()
        result.program.trace = 0x2000_0000
        result.probe = types.SimpleNamespace(spent=0, write=lambda address, value: None)
        said = io.StringIO()
        with contextlib.redirect_stderr(said):
            result.lose(2000)
        messages = [json.loads(message) for _, message in result.recording.messages]
        self.assertIn({"lost": 2000, "why": "small"}, messages)
        self.assertEqual(said.getvalue(), "")


if __name__ == "__main__":
    unittest.main()
