#!/usr/bin/env python3
"""Tests of `live.py` which need no kit: what it calculates.

    tools/live/test_live.py
"""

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


if __name__ == "__main__":
    unittest.main()
