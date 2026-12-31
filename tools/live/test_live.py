#!/usr/bin/env python3
"""Tests of `live.py` which need no kit: what it calculates.

    tools/live/test_live.py
"""

import json
import pathlib
import sys
import types
import unittest

# No cache files next to the script, which would get into the package
sys.dont_write_bytecode = True
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

import live  # noqa: E402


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


class FakeProbe:
    """A chip whose memory is the words at these addresses, and which is awake"""

    def __init__(self, memory):
        self.memory, self.is_powered = memory, False

    def connect(self):
        pass

    def power(self, is_on):
        self.is_powered = is_on
        return live.host_time()

    def read(self, address, count):
        return [self.memory.get(address + 4 * n, 0) for n in range(count)]

    def write(self, address, value):
        self.memory[address] = value

    def is_asleep(self):
        return False


class Find(unittest.TestCase):
    """The first look at the trace of a program"""

    TRACE, EVENTS, COUNTER = 0x2000_0100, 0x2000_0200, 0x4004_6018

    def find(self, capacity):
        """The trace, its probe and the messages for the page, after the script has found a buffer of this size"""
        header = [live.Trace.MAGIC, self.EVENTS, capacity, 0, 32768, 19_000_000, self.COUNTER, 0xFFFFFFFF]
        probe = FakeProbe({self.TRACE + 4 * n: word for n, word in enumerate(header)})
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


if __name__ == "__main__":
    unittest.main()
