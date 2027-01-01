#!/usr/bin/env python3
"""Shows in the browser, in real time, how much current the chip needs, and what its tasks and interrupts do.

    tools/live/live.py [--flash] [--port N] [--no-browser] [<elf>]

The current needs a kit whose J-Link can measure it. The program makes no difference for it: any one will do, also one without
the HAL. The rest needs a J-Link, and the ELF file of a program which was built with the feature `profile-trace` of the HAL
(`profile-interrupts` too for the interrupts, or `profile` for all), and which calls `profile::start_trace`. With its debug
information, the page also tells at which `.await` each task waits.

It also needs the J-Link tools, nm, readelf, and Python 3.12. The probe and the chip are selected with the same environment variables as
for the tests: PROBE_RS_PROBE, PROBE_RS_CHIP and PROBE_RS_SPEED.

See the README.md next to this file for the details.
"""

import argparse
import array
import base64
import bisect
import collections
import ctypes
import gc
import http.server
import itertools
import json
import math
import os
import pathlib
import re
import shutil
import signal
import statistics
import struct
import subprocess
import sys
import threading
import time
import webbrowser

import waits

# How long the page can look back when it's opened or loaded again, in s
HISTORY = 600
# The versions of the trace format which this script reads, see `src/profile/trace.rs`. A program with another one was built with
# another version of the HAL, and needs the script of that version
FORMATS = (7,)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("elf", nargs="?", help="the program which runs on the chip. Without it, only the current is shown")
    parser.add_argument("--flash", action="store_true", help="flash and start the program first")
    parser.add_argument("--port", type=int, default=8537, help="port of the page, on this computer only (default: %(default)s)")
    parser.add_argument("--no-browser", action="store_true", help="don't open the page")
    parser.add_argument("--no-waits", action="store_true", help="don't read where the tasks wait, which takes a few ms more each time")
    args = parser.parse_args()

    program = Program(args.elf) if args.elf else None
    if program and program.trace is None:
        print("The program has no trace: build it with the feature `profile`, and call `profile::start_trace`", file=sys.stderr)
    # It takes a second or two to read the debug information, and so does everything until the chip is read
    tasks = Tasks(args.elf) if program and program.trace is not None and not args.no_waits else None
    if args.flash:
        if not program:
            parser.error("--flash needs the ELF file")
        os.environ.setdefault("PROBE_RS_CHIP", "EFM32PG1B200F256GM48")
        flash(args.elf)

    for number in STOP_SIGNALS:
        signal.signal(number, stop)
    probe = Probe()
    try:
        recording = Recording()
        server = start_server(recording, args.port)
        url = f"http://localhost:{server.server_port}/"
        # Also to a pipe, such as the one of an editor
        print(f"{url}\nPress Ctrl-C to stop", flush=True)
        if not args.no_browser:
            webbrowser.open(url)

        # Before the current is measured, which can't wait
        tasks = tasks.get() if tasks else None
        current = Current(probe, recording)
        trace = Trace(probe, program, current, recording, tasks) if program else None
        is_on = True
        while True:
            if is_on != recording.is_on:
                # The page stopped it, or started it again
                is_on = recording.is_on
                if trace:
                    trace.resume() if is_on else trace.pause()
                current.skip()
            if is_on:
                current.poll()
                if trace:
                    trace.poll()
            time.sleep(0.004 if is_on else 0.05)
    except KeyboardInterrupt:
        pass
    finally:
        probe.close()


# Ctrl-C, the end of the terminal, and `kill`
STOP_SIGNALS = [getattr(signal, name) for name in ("SIGINT", "SIGTERM", "SIGHUP") if hasattr(signal, name)]


def stop(*_):
    """End the script. The probe has to be closed properly, or it can hang until the kit is unplugged

    The stop button of an editor like VS Code sends Ctrl-C, and closes the terminal right after it. That must not interrupt the
    closing.
    """
    for number in STOP_SIGNALS:
        signal.signal(number, signal.SIG_IGN)
    raise KeyboardInterrupt


# ---------------------------------------------------------------------------------------------------------------------------------
# The debug probe


def flash(elf):
    """Flash and start the program

    A chip which sleeps in EM2 or EM3 sometimes can't be reached, and then stays halted. A connect under reset helps. On the kit of
    the EFM32GG11B that fails too, but resets the chip, and then the next attempt works.
    """
    attempts = ([], ["--connect-under-reset"], [])
    for number, options in enumerate(attempts):
        is_last = number == len(attempts) - 1
        if subprocess.run(["probe-rs", "download", *options, elf], check=is_last).returncode == 0:
            if subprocess.run(["probe-rs", "reset", *options], check=is_last).returncode == 0:
                return
        if not is_last:
            print("The chip can't be reached: trying again", flush=True)


class Timed:
    """A library whose calls are timed: `spent` is how long they took so far, in us"""

    def __init__(self, library):
        self.library, self.spent = library, 0

    def __getattr__(self, name):
        function = getattr(self.library, name)

        def call(*arguments):
            before = host_time()
            try:
                return function(*arguments)
            finally:
                self.spent += host_time() - before

        # Only asked for once
        setattr(self, name, call)
        return call


class Probe:
    """The library of the J-Link tools"""

    # Debug port register CTRL/STAT, and its bits which request the power, and which acknowledge it
    CTRL_STAT, POWER_REQUEST = 1, 0x5000_0000
    # Debug halting control and status register, and the key to write to it
    DHCSR, DHCSR_KEY = 0xE000EDF0, 0xA05F0000
    # Debug core register data register: a debugger only needs it while the CPU is stopped, which this script never does
    DCRDR = 0xE000EDF8

    def __init__(self):
        exe = shutil.which("JLinkExe") or sys.exit("The J-Link tools (JLinkExe) aren't in the PATH")
        name = "libjlinkarm.dylib" if sys.platform == "darwin" else "libjlinkarm.so"
        self.library = ctypes.CDLL(str(pathlib.Path(exe).resolve().parent / name))
        self.library.JLINKARM_OpenEx.restype = ctypes.c_char_p
        # If the script is late for something, this tells whether it waited for the J-Link
        self.library = Timed(self.library)

        if probe := os.environ.get("PROBE_RS_PROBE"):
            # VID:PID:serial number
            serial = int(probe.split(":")[-1])
            if self.library.JLINKARM_EMU_SelectByUSBSN(ctypes.c_uint32(serial)) < 0:
                sys.exit(f"There is no J-Link with the serial number {serial}")
        elif self.library.JLINKARM_EMU_GetNumDevices() > 1:
            sys.exit("There is more than one J-Link: set PROBE_RS_PROBE, `probe-rs list` shows them")
        if error := self.library.JLINKARM_OpenEx(None, None):
            sys.exit(f"Can't open the J-Link: {error.decode()}")
        self.connected = False

    def close(self):
        if self.connected:
            # A call which nobody has answered
            self.power(True)
            self.call(0)
            self.power(False)
        self.library.JLINKARM_Close()

    def connect(self):
        """Connect to the core, while it runs"""
        chip = os.environ.get("PROBE_RS_CHIP", "EFM32PG1B200F256GM48")
        # Only the core matters, and not all the versions of the J-Link tools know all the parts
        core = "Cortex-M3" if re.match("efm32jg", chip, re.IGNORECASE) else "Cortex-M4"
        self.library.JLINKARM_ExecCommand(f"device = {core}".encode(), ctypes.create_string_buffer(256), 256)
        self.library.JLINKARM_TIF_Select(1)  # SWD
        self.library.JLINKARM_SetSpeed(int(os.environ.get("PROBE_RS_SPEED", "2500")))
        if self.library.JLINKARM_Connect() < 0:
            sys.exit("Can't connect to the chip")
        self.connected = True
        # Halting debug isn't needed
        self.write(self.DHCSR, self.DHCSR_KEY)
        self.power(False)

    @property
    def spent(self):
        """Time which the calls of the library took so far, in us"""
        return self.library.spent

    def power(self, on):
        """Power the debug hardware. As long as it's on, the chip doesn't enter EM2 and EM3. Returns when it was switched"""
        before = host_time()
        value = ctypes.c_uint32(self.POWER_REQUEST if on else 0)
        self.library.JLINKARM_CORESIGHT_WriteAPDPReg(ctypes.c_uint8(self.CTRL_STAT), ctypes.c_uint8(0), value)
        # The library may keep the write until the next access
        acknowledged = ctypes.byref(ctypes.c_uint32())
        self.library.JLINKARM_CORESIGHT_ReadAPDPReg(ctypes.c_uint8(self.CTRL_STAT), ctypes.c_uint8(0), acknowledged)
        return (before + host_time()) / 2

    def call(self, word):
        """Leave a word for the program where it finds it after any sleep, or take it back with 0. Needs the debug power

        The memory of an EFM32PG1B can't be written while it sleeps in EM2 or EM3. This register of the debug hardware can, and
        keeps its value. A program with a trace looks at it before it sleeps, see `is_called` in `src/profile/trace.rs`.
        """
        self.write(self.DCRDR, word)

    def read(self, address, count):
        """Read 32 bit words from the memory of the chip"""
        words = (ctypes.c_uint32 * count)()
        self.library.JLINKARM_ReadMemEx(ctypes.c_uint32(address), ctypes.c_uint32(4 * count), words, ctypes.c_uint32(4))
        return list(words)

    def write(self, address, word):
        """Write a 32 bit word to the memory of the chip"""
        self.library.JLINKARM_WriteU32(ctypes.c_uint32(address), ctypes.c_uint32(word))

    def read_channel(self, channel):
        """Read what the board controller of the kit sends"""
        data = (ctypes.c_uint8 * 4096)()
        length = self.library.JLINKARM_EMU_COM_Read(ctypes.c_uint32(channel), ctypes.c_uint32(len(data)), data)
        return bytes(data[: max(length, 0)])

    def write_channel(self, channel, data):
        """Send something to the board controller of the kit"""
        return self.library.JLINKARM_EMU_COM_Write(ctypes.c_uint32(channel), ctypes.c_uint32(len(data)), data) == len(data)


# ---------------------------------------------------------------------------------------------------------------------------------
# The current


class Current:
    """The current measurement of the kit: its Advanced Energy Monitor (AEM)

    The protocol is from https://github.com/karlp/jlink-aem. The time of the page is the one of this measurement, in us.
    """

    CHANNEL = 0x10002
    MAGIC = 0xAEAEEAEA
    START, SAMPLES = 0x8010, 1
    # How much later the samples of a block are received than the time stamps say, in addition to the length of the block
    LATENCY = 2_000
    # Number of blocks which are kept for the events, see `Trace`. They have to last for a few seconds, and better for one sleep
    RECENT = 1500

    def __init__(self, probe, recording):
        self.probe = probe
        self.recording = recording
        # Start of each recent block, and all of their samples in mA
        self.starts, self.samples = [], array.array("f")
        self.block_size, self.rate = 0, 0
        self.time, self.stamp, self.zero, self.last_poll = 0, None, 0, 0
        self.delays = collections.deque(maxlen=500)
        # The longest time from one poll to the next since the last block, with how much of it the library of the J-Link took, and
        # how long the poll itself. None while samples are missing on purpose. And the time of the library at the last poll
        self.slowest, self.spent = (0, 0, 0), 0
        self.is_available = probe.write_channel(self.CHANNEL, struct.pack("<IIHH", self.MAGIC, 0, self.START, 32) + bytes(20))
        if not self.is_available:
            print("This probe can't measure the current", file=sys.stderr)

    def poll(self):
        if not self.is_available:
            return
        before = host_time()
        data = self.probe.read_channel(self.CHANNEL)
        received, spent = host_time(), self.probe.spent
        if self.last_poll and self.slowest:
            self.slowest = max(self.slowest, (received - self.last_poll, spent - self.spent, received - before))
        self.last_poll, self.spent = received, spent
        while len(data) >= 12:
            magic, _, kind, length = struct.unpack_from("<IIHH", data)
            if magic != self.MAGIC or not 12 <= length <= len(data):
                break
            if kind == self.SAMPLES:
                self.add(data[:length], received)
            data = data[length:]

    def add(self, block, received):
        rate, count = struct.unpack_from("<IH", block, 32)
        volts, stamp = struct.unpack_from("<fI", block, 64)
        # The same block is sent again until the next one is ready
        if stamp == self.stamp:
            return
        if self.stamp is None:
            self.zero = stamp
        elapsed = (stamp - (self.zero if self.stamp is None else self.stamp)) & 0xFFFFFFFF
        # The probe only keeps its newest block
        length = self.block_size * 1e6 / self.rate if self.rate else math.inf
        if elapsed > 1.5 * length:
            self.explain(elapsed - length)
        self.slowest = (0, 0, 0)
        self.time += elapsed
        self.stamp = stamp
        self.block_size, self.rate = count, rate

        samples = block[96 : 96 + 4 * count]
        self.starts.append(self.time)
        self.samples.frombytes(samples)
        if len(self.starts) > self.RECENT + 100:
            del self.starts[:100], self.samples[: 100 * count]

        # The fastest transfer is the one which had to wait the least
        self.delays.append(received - self.time)
        self.delay = min(self.delays)
        self.recording.add({"current": [self.time, rate, volts, base64.b64encode(samples).decode()]})

    def explain(self, missing):
        """Say in the terminal why samples are missing for this long after the newest block: the page only has a gap there"""
        if self.slowest is None:
            return
        block = self.block_size * 1e6 / self.rate
        waited, library, poll = (time / 1e3 for time in self.slowest)
        if waited < block / 1e3:
            reason = f"the kit didn't send them, although the script asked at least every {waited:.0f} ms"
        elif poll > waited / 2:
            reason = f"the J-Link took {poll:.0f} ms to hand them over. Its USB connection may be the cause"
        elif library > waited / 2:
            reason = f"the script didn't ask for {waited:.0f} ms, of which it waited {library:.0f} ms for the J-Link to access the chip"
        else:
            reason = f"the script didn't ask for {waited:.0f} ms, and only waited {library:.0f} ms of that for the J-Link: this computer was busy"
        print(f"At {(self.time + block) / 1e6:.3f} s, {missing / 1e3:.0f} ms of the current are missing: {reason}", file=sys.stderr, flush=True)

    def skip(self):
        """The samples until the next block are missing on purpose"""
        self.slowest = None

    def from_host(self, moment):
        """Convert the time of this computer to the one of the samples. This is only accurate to a few ms"""
        if not self.is_available:
            return moment
        return moment - self.delay + self.block_size * 1e6 / self.rate + self.LATENCY

    def is_known(self, moment):
        return not self.is_available or bool(self.starts) and moment < self.starts[-1] + self.block_size * 1e6 / self.rate

    def index(self, moment):
        """Index of the sample at this time, or None"""
        if not self.starts:
            return None
        block = bisect.bisect(self.starts, moment) - 1
        offset = int((moment - self.starts[max(block, 0)]) * self.rate / 1e6)
        return block * self.block_size + offset if block >= 0 and offset < self.block_size + 2 else None

    def indices(self, start, end):
        """Indices of the samples between two moments"""

        def nearest(moment):
            block = max(bisect.bisect(self.starts, moment) - 1, 0)
            offset = int((moment - self.starts[block]) * self.rate / 1e6)
            return block * self.block_size + max(0, min(offset, self.block_size))

        if not self.starts:
            return range(0)
        return range(nearest(start), nearest(end))

    def time_of(self, index):
        """Time of a sample"""
        return self.starts[index // self.block_size] + index % self.block_size * 1e6 / self.rate

    def level(self, start, end):
        """Typical current between two moments, or None if there are too few samples"""
        samples = [self.samples[n] for n in self.indices(start, end)]
        return statistics.median(samples) if len(samples) > 4 else None

    def high(self, start, end, level, by=0.5):
        """Indices of the samples between two moments which are higher than this, and at least two others next to them as well"""
        found = {n for n in self.indices(start, end) if self.samples[n] > level + by}
        return sorted(n for n in found if n - 1 in found and n + 1 in found)

    def rise_after(self, start, end, by=0.5):
        """When the current gets this many mA higher than its lowest value since the first moment, and stays so for three
        samples. The second moment if it never does
        """
        lowest = math.inf
        for n in self.indices(start, end):
            if n + 2 < len(self.samples) and min(self.samples[n : n + 3]) > lowest + by:
                # Without the sample before, which could already be higher
                return self.time_of(n - 1)
            lowest = min(lowest, self.samples[n])
        return end

    def drops(self, moment, before, after, width=3):
        """How much the current drops at each of the samples around this time, as `(time from the moment, drop in mA)`"""
        first, last = self.index(moment - before), self.index(moment + after)
        if first is None or last is None or first < width or last + width > len(self.samples):
            return []
        return [
            (
                (n - first) * 1e6 / self.rate - before,
                (sum(self.samples[n - width : n]) - sum(self.samples[n : n + width])) / width,
            )
            for n in range(first, last + 1)
        ]

    def fall(self, moment, before, after):
        """Where the current falls the most around this time, as `(time from the moment, drop in mA)`, or None

        That's where it crosses the middle between the values before and after that. This is more exact than one sample.
        """
        first, last = self.index(moment - before), self.index(moment + after)
        if first is None or last is None or first < 1 or last + 3 > len(self.samples):
            return None

        def levels(n):
            return max(self.samples[n - 1 : n + 1]), min(self.samples[n + 1 : n + 3])

        # A short peak only has one or two samples
        high, low = max((levels(n) for n in range(first, last + 1)), key=lambda level: level[0] - level[1])
        n = next(n for n in range(first, last + 1) if levels(n) == (high, low))
        middle = (high + low) / 2
        for n in (n - 1, n, n + 1):
            this, following = self.samples[n : n + 2]
            if this >= middle > following:
                return self.time_of(n) + (this - middle) / (this - following) * 1e6 / self.rate - moment, high - low
        return None

    def rise(self, moment, before, after, by=0.5):
        """When the current rises by this many mA around this time, relative to it, or None. It has to be constant before"""
        first, last = self.index(moment - before - 500), self.index(moment + after)
        if first is None or last is None or last + 1 > len(self.samples) or last < first + 3:
            return None
        level = statistics.median(self.samples[first : first + 3]) + by
        for n in range(first, last):
            this, following = self.samples[n : n + 2]
            if this <= level < following:
                return self.time_of(n) + (level - this) / (following - this) * 1e6 / self.rate - moment
        return None


def host_time():
    return time.monotonic() * 1e6


# ---------------------------------------------------------------------------------------------------------------------------------
# The events


class Program:
    """What the script needs from the ELF file"""

    # Symbol of the header of the trace, which ends with the version of its format: `EFM32_S1_HAL_TRACE_V7`
    TRACE = "EFM32_S1_HAL_TRACE"

    def __init__(self, elf):
        with open(elf, "rb") as file:
            self.data = file.read()
        if self.data[:6] != b"\x7fELF\x01\x01":
            sys.exit(f"{elf} isn't a program for the chip")
        offset, size, count = struct.unpack_from("<I", self.data, 28)[0], *struct.unpack_from("<HH", self.data, 42)
        headers = [struct.unpack_from("<5I", self.data, offset + n * size) for n in range(count)]
        # PT_LOAD: address, offset in the file, length
        self.segments = [(address, start, length) for kind, start, address, _, length in headers if kind == 1]

        nm = subprocess.run(["nm", "--demangle", "--print-size", elf], check=True, capture_output=True, text=True)
        self.symbols = []
        for line in nm.stdout.splitlines():
            if match := re.match(r"([0-9a-f]+) ([0-9a-f]+ )?(\w) (.*)", line):
                address, length, _, name = match.groups()
                self.symbols.append((int(address, 16), int(length or "0", 16), name))
        self.vectors = next((address for address, _, name in self.symbols if name == "__INTERRUPTS"), None)
        self.trace = None
        for address, _, name in self.symbols:
            if match := re.fullmatch(self.TRACE + r"(?:_V(\d+))?", name):
                # The first format had no number
                version = int(match[1] or 1)
                if version not in FORMATS:
                    sys.exit(
                        f"{elf} was built with a version of the HAL whose trace has the format {version}, and this script reads "
                        f"{' and '.join(map(str, FORMATS))}.\nUse the scripts in tools/live of the HAL which the program was built "
                        "with, see the README.md there."
                    )
                self.trace = address
        self.pools = self.task_names()

    def task_names(self):
        """The memory of the tasks: `(address, length, name)` for each symbol like `app::buttons::task::POOL`

        The name is the function, with as many of the modules before it as it takes to tell it from the other tasks:
        `buttons::task` and `display::task`, but `blink` if there is no other one.
        """
        pools = []
        for start, length, name in self.symbols:
            parts = [part for part in name.split("::") if not part.startswith("{")]
            if parts[-1:] == ["POOL"] and length:
                # The task of `#[embassy_executor::main]`
                path = tuple(re.sub("^__embassy_", "", part) for part in parts[:-1])
                pools.append((start, length, path))
        named = []
        for start, length, path in pools:
            others = [other for _, _, other in pools if other != path]
            count = next((n for n in range(1, len(path)) if all(other[-n:] != path[-n:] for other in others)), len(path))
            named.append((start, length, "::".join(path[-count:])))
        return named

    def task(self, address):
        """Name of the task at this address, and the start of the memory which it shares with the other tasks of its function"""
        for start, length, name in self.pools:
            if start <= address < start + length:
                return name, start
        return f"{address:#010x}", address

    def interrupt(self, number):
        """Name of the interrupt with this number, from the vector table"""
        for handler in self.handlers(number, 1):
            for address, _, name in self.symbols:
                if address & ~1 == handler & ~1 and name.isupper():
                    return name
        return f"Interrupt {number}"

    def handlers(self, first, count):
        """Part of the vector table: the addresses of the interrupt handlers"""
        for start, offset, length in self.segments:
            entry = (self.vectors or 0) + 4 * first - start
            if self.vectors is not None and 0 <= entry <= length - 4 * count:
                return list(struct.unpack_from(f"<{count}I", self.data, offset + entry))
        return []


class Tasks:
    """The tasks of the program with what tells where they wait, by their addresses: see `waits.py`

    It comes from the debug information, which is read in the background.
    """

    def __init__(self, elf):
        self.found, self.problem = {}, None
        self.thread = threading.Thread(target=self.read, args=(elf,), daemon=True)
        self.thread.start()

    def read(self, elf):
        try:
            self.found = {task.address: task for task in waits.Debug.of(elf).tasks()}
            if not self.found:
                self.problem = "the program has no Embassy tasks in its debug information (`debug = 2`)"
        except waits.Unreadable as error:
            self.problem = str(error)

    def get(self):
        self.thread.join()
        if self.problem:
            print(f"The page doesn't tell where the tasks wait: {self.problem}", file=sys.stderr)
        # The debug information is hundreds of thousands of objects, which stay. A garbage collection which looks at all of them would take
        # longer than the probe keeps the samples of the current
        gc.collect()
        gc.freeze()
        return self.found


def brief(name):
    """The name of a type without its modules, or of a function with one of them

    `PollFn<signal::wait>` for `core::future::poll_fn::PollFn<embassy_sync::signal::{impl#2}::wait::{closure_env#0}>`.
    """

    def last(match):
        parts = [part for part in match[0].split("::") if not part.startswith("{")]
        return "::".join(parts[-1 if parts[-1][:1].isupper() else -2 :]) if parts else match[0]

    return re.sub(r"[\w{}#]+(?:::[\w{}#]+)+", last, name)


def spans(addresses, gap=24):
    """The fastest reads which get all these words, as `(address, count)`: two words which are close are one read

    A read takes 0.35 ms, and 0.06 ms more for each word.
    """
    found = []
    for address in sorted(addresses):
        if found and address - found[-1][1] <= gap:
            found[-1][1] = address
        else:
            found.append([address, address])
    return [(first, (last - first) // 4 + 1) for first, last in found]


class Trace:
    """The events of `profile::start_trace`, see `src/profile/trace.rs`

    The memory of the chip can only be read while the CPU is awake or in EM1. So this tells the program from which tick on it
    wants to read again, and the program waits for it before it sleeps the next time.

    The chip and the probe have their own clocks. The time stamps of the events are converted in these steps:

    1. While the CPU is awake, all the times are relative to the moment at which it falls asleep, with the cycle counter.
    2. Together with the events, the probe reads the cycle counter and the tick of the chip. This gives their time on this
       computer.
    3. The current rises and drops when the probe is powered while the CPU sleeps. This gives the time of the samples. If the
       CPU doesn't enter EM2 or EM3, then the drops of the current when it falls asleep are compared instead.
    4. The current also changes when the CPU wakes up and falls asleep, which is more exact. The last few of these edges correct all
       the times. If the ticks are 1 ms long, or something is still far off, then it's moved to its own edge.

    The program waits to be read before it sleeps, so then only the wake-up is visible. With a crystal, the current rises before it.
    How long before is measured at a few wake-ups which aren't read. If there are none, then the script leaves some alone.
    """

    MAGIC = 0x7ACE_0007
    # Offsets of what is written to the header, and of what is only read once
    READ_AT, IS_NEW, SYNC, USARTS, READING, TASKS = 36, 40, 44, 48, 52, 56
    # Number of tasks which the program can tell apart, and what it writes for the other ones
    MAX_TASKS, OTHER_TASKS = 16, 255
    # What a word of the buffer is, in its upper 4 bits
    WAKE_UP, WAKE_UP_DEEP, SLEEP, TASK_START, TASK_END, INTERRUPT_START, INTERRUPT_END, STAMP, TICK, BLOCKERS, BLOCKER = range(1, 12)
    SLEEP_DEEP, INTERRUPT, TASK = 12, 13, 14
    # No word: where tasks wait, between the events of the time at which that was read
    PLACES = 100
    # The words for a whole handler or poll, with their start and their end. They were the start until the end came
    WHOLE = {INTERRUPT: (INTERRUPT_START, INTERRUPT_END), TASK: (TASK_START, TASK_END)}
    # Where such a word has how long it took, above the time of its start, and the bits of that
    TOOK, TOOK_BITS = 13, 0x7F
    # Word and bit of `emu::blockers` which stand for the guards: their word has their number, and their events the bit 0
    GUARD = (3, 0)
    # The time of the events counts this many cycles of the core clock at once
    CYCLES = 16
    # DWT_CTRL, and the cycle counter after it. The J-Link library returns an old value if only the counter is read
    DWT = 0xE0001000
    # The rows of the page which always exist
    ACTIVE, EM1, DEEP, PROBE = range(4)
    # Time between two reads, if the CPU doesn't sleep longer. The first ones are faster, to find out how fast the clock
    # of the chip is
    PERIOD, FIRST_PERIOD = 500_000, 100_000
    # How fast the program writes its words is measured over at least this time, if there were reads that long ago
    RATE_TIME = PERIOD
    # Time between two attempts to read while the CPU sleeps. The program waits for up to 50 ms until the script comes
    RETRY, SLOW_RETRY = 5_000, 30_000
    # Time in which a task usually finishes its work
    WORK = 15_000
    # How often in a `PERIOD` the script comes back at an alarm which is sooner than it would read by itself
    SOON = 3
    # How many wake-ups are left alone at the start, if the script would read all of them otherwise. Not after a longer sleep: until
    # the next wake-up, the script tries to read all the time
    MAX_SKIPPED, LONG_SLEEP = 6, 2_500_000
    # `poll` is called again before this time is over
    LOOP = 8_000
    # The probe is powered during a sleep at least this often, to compare the times. It's done this long before the CPU wakes up
    PULSE_PERIOD, PULSE = 5_000_000, 7_000
    # Number of words in one access, and about how many there should be in one read of a program which waits for it. These take
    # 25 ms on the EFM32PG1B
    BLOCK, AT_ONCE = 256, 320
    # Offset of the number of words in the header
    WRITTEN = 12
    # A read of a program which doesn't wait for it ends after this time, so that the clocks are compared often enough
    LONGEST = 40_000
    # While it reads, the script tells the program at least this often that it's still there. The program waits for 50 ms
    SIGN = 10_000
    # The CPU didn't sleep if it "woke up" after fewer cycles than this: that's the time which the profiler itself takes
    SHORT = 1_000
    # Smallest drop of the current which counts, in mA
    DROP = 0.2
    # Time which a crystal needs at most to start again before the CPU wakes up from EM2 or EM3, and time until the current is
    # low after the CPU fell asleep
    RESTART, SETTLE = 700, 300
    # Time after which a sleeping chip needs no more current than for the rest of the sleep: the EFM32PG1B with a crystal and the
    # DC-DC converter needs 0.29 mA for the first 2.8 ms. And how much more than later a chip needs in mA if the probe keeps it up
    SETTLED, STAYS_UP = 3_500, 0.5
    # A wake-up while the probe was powered is known after this time, since the program waits to be read
    NOTICED = 150_000
    # A longer tick, in us, isn't exact enough to compare it with the samples of the current
    LONG_TICK = 200
    # No further task is asked where it waits after this time of a read. One task takes 1 to 1.5 ms, and the program waits
    # meanwhile, if it waits to be read
    LOOK = 2_000

    def __init__(self, probe, program, current, recording, tasks=None):
        self.probe = probe
        self.program = program
        self.current = current
        self.recording = recording
        # The tasks of which the debug information tells where they wait, by their addresses: `waits.Task`
        self.places = tasks or {}
        self.lanes = {}
        for number, (name, group) in enumerate((("Active", "cpu"), ("EM1", "cpu"), ("EM2/EM3", "cpu"), ("Debug probe", "probe"))):
            self.recording.add_lane({"id": number, "name": name, "group": group})
        self.header, self.is_found = None, False
        self.started = host_time()
        self.next_read = self.last_poll = self.last_spent = 0
        # What the program was told last while the script read, and when
        self.sign, self.last_sign = 0, 0
        self.restart()
        if program.trace is not None:
            probe.connect()

    def restart(self):
        """Forget everything about the program, which was started again"""
        # Number of words which were read, and the newest one of them if it's a start: its end may still change it
        self.read, self.open = None, None
        self.desynchronize()
        # Address of each task which ran so far, by its number in the events, and whether one of them is missing here
        self.tasks, self.has_new_task = [], False
        # What keeps the chip in EM1 at the moment, each as its word and bit of `emu::blockers`, and the changes of their rows
        # while the CPU was "asleep"
        self.blocking, self.early = set(), []
        # Moments on this computer, with the tick of the chip
        self.ticks = collections.deque(maxlen=60)
        self.newest_tick = None
        # The events since the CPU woke up, and the finished ones which weren't sent to the page yet
        self.awake = None
        self.waiting = collections.deque()
        # The last one which was finished, and the last one which was sent
        self.newest, self.sent = {}, {}
        # When the probe was powered, and the end of what was already sent of it
        self.powered, self.last_powered = [], 0
        # The ones which were sent before the CPU woke up, with a guess of what they did. Its wake-up gets them again
        self.guessed = collections.deque(maxlen=50)
        # The same, also with the ones which were already sent
        self.recent = collections.deque(maxlen=200)
        # The current of a chip which sleeps in EM2 or EM3: what each of the last sleeps told which could, and the usual one of
        # them. And the start of a sleep which can't tell it
        self.levels, self.deep_current, self.doubtful = collections.deque(maxlen=5), None, None
        # How much later the current rises than the CPU wakes up from EM2 or EM3. It's negative with a crystal, which starts before
        self.rises = collections.deque(maxlen=15)
        # How many wake-ups weren't read, to find that out, and whether it's one of those now
        self.skipped, self.is_skipping = 0, False
        # When the probe was powered while the CPU was in EM2 or EM3
        self.pulses, self.was_deep, self.last_pulse = collections.deque(maxlen=50), False, 0
        # How much the current changed at both ends of them together
        self.heights = collections.deque(maxlen=7)
        # Correction of the time from the changes of the current, in us
        self.shift, self.is_aligned = 0, not self.current.is_available
        # What it should have been when the probe was turned off, and when the CPU woke up or fell asleep, and their difference
        self.offsets, self.edges = collections.deque(maxlen=7), collections.deque(maxlen=7)
        self.difference, self.last_edge = 0, 0
        self.end = 0
        # How far off the expected times were, relative to the time until then, and the best moment for the next read
        self.errors, self.best_read = collections.deque(maxlen=15), 0
        # From this tick on, the program waits to be read
        self.due = 0
        # Moment and number of the last event at the end of each read, as far back as the rate of the events is measured
        self.reads = collections.deque()
        # Since the last read which worked: how late the script came the most for an attempt, with the time which the calls
        # of the J-Link's library took before that one, the same for the longest attempt, and how many attempts found the
        # chip asleep
        self.late, self.slow, self.asleep = (0, 0), (0, 0), 0
        # When the current attempt began, and the time of the library's calls up to then
        self.began = self.began_spent = 0
        # How long to wait for the CPU to finish its work
        self.is_asleep, self.patience = False, self.WORK
        # Whether the last sleep which the program told of is one in EM2 or EM3
        self.is_deep_next = False
        # When the last reads were planned which came back at an alarm that was soon after them
        self.soon = collections.deque(maxlen=self.SOON)
        # Time which the probe takes for a word, in us
        self.word_time = 60
        # The numbers of the tasks which were polled since it was read where they wait, and whether one without a number was
        self.ended, self.has_other_ended = set(), False
        # The same since the last look, whether that can't be told, and how long the looks of the current read took
        self.during, self.is_unsure, self.looked = set(), True, 0
        # Whether no event came after the last look yet, and whether the program wrote the current word during that look
        self.is_first, self.is_during = False, False
        # The words of each task which told where it waits the last time
        self.reach = {}

    def pause(self):
        """Stop reading the chip. The program doesn't wait for the script any more, if it can be told so now"""
        if self.program.trace is None:
            return
        self.probe.power(True)
        self.probe.call(0)
        if self.header is not None and self.probe.read(self.program.trace, 1)[0] == self.MAGIC:
            self.probe.write(self.program.trace + self.READ_AT, 0)
        self.probe.power(False)
        self.cut()
        self.restart()
        self.header, self.is_found, self.started = None, False, None

    def resume(self):
        """Look for the program again"""
        self.started = host_time()

    def desynchronize(self):
        """Some words are missing: the next events can only be understood after the next time stamp"""
        # Time of the last event, the tick from which the next event counts its one, and why the chip can't enter EM2 or EM3
        self.stamp, self.tick_base, self.blockers = None, None, [0] * 4
        # The addresses of the tasks of which it isn't known where they wait, the ones which wait for that longest first. Any of
        # them may have run in the missing words
        self.unread, self.is_unsure = dict.fromkeys(self.places), True
        # What the last look read, until it's known which tasks ran meanwhile: the program wrote this many of the next words
        # during it, or `None` as long as that isn't known
        self.looks, self.watched = None, 0

    def poll(self):
        if self.program.trace is None:
            return
        if self.header is None or host_time() - self.last_poll > 1e6:
            # At the start, or this computer was asleep
            self.find()
        elif (remaining := self.next_read - host_time()) < self.LOOP:
            # Something kept the script from coming in time, after its last turn here: the calls of the library since then
            # tell what
            late = host_time() - max(self.next_read, self.last_poll)
            self.late = max(self.late, (late, self.probe.spent - self.last_spent))
            # In time, since the program may already wait for it. The probe only keeps the newest samples of the current, so these
            # come shortly before
            if remaining > 3_000:
                time.sleep((remaining - 3_000) / 1e6)
                self.current.poll()
            time.sleep(max(self.next_read - host_time(), 0) / 1e6)
            start = self.probe.power(True)
            try:
                if not self.read_events():
                    self.asleep += 1
                    self.slow = max(self.slow, (host_time() - self.began, self.probe.spent - self.began_spent))
                    late = start - self.expected
                    self.next_read = host_time() + (self.RETRY if late < 50_000 and not self.is_skipping else self.SLOW_RETRY)
                    if start < self.best_read:
                        self.next_read = max(self.best_read, host_time() + 1_000)
                    if late > 1e6 and self.probe.read(self.program.trace, 1)[0] not in (0, self.MAGIC):
                        self.header, self.is_found, self.started = None, False, None
                        self.recording.add({"status": "Something else runs on the chip, such as its bootloader: reset it"})
            finally:
                end = self.probe.power(False)
            self.current.poll()
            self.powered.append((start, end))
            self.recent.append((start, end))
            if self.was_deep:
                self.pulses.append((start, end))
                self.last_pulse = end
        self.last_poll, self.last_spent = host_time(), self.probe.spent
        self.send()

    # Reading

    def find(self):
        """Wait until the trace is started. Nothing is written to the memory before, since it could be another program"""
        since = self.probe.power(True)
        if not self.is_found:
            # On the EFM32PG1B, the memory is 0 while the CPU sleeps in EM2 or EM3, and it could only be awake for 0.1 ms. The
            # CPU is never stopped to look at it. Instead, the program is called: before it sleeps the next time, it waits for up
            # to 50 ms to be found here
            self.probe.call(self.MAGIC)
        # The current has to be read too, so this can't take long
        until = host_time() + 10_000
        while host_time() < until:
            if not self.is_found:
                self.is_found = self.probe.read(self.program.trace, 1)[0] == self.MAGIC
                if self.is_found:
                    # If the program didn't need the call, it would answer it when the script is gone
                    self.probe.call(0)
                continue
            # Now the program can be asked to stay awake for longer
            self.probe.write(self.program.trace + self.READ_AT, 1)
            header = self.probe.read(self.program.trace, 8)
            if header[0] == self.MAGIC and header[7] in (1, 0xFFFFFFFF) and header == self.probe.read(self.program.trace, 8):
                _, self.events, self.capacity, _, self.tick_hz, _, self.counter, self.direction = self.header = header
                self.usarts = self.probe.read(self.program.trace + self.USARTS, 1)[0]
                self.expected = self.next_read = host_time()
                # Almost every change of the program moves them
                handlers = self.program.handlers(0, 32)
                if self.capacity == 0:
                    self.give_up("The TraceBuffer of the program has no room for events: use one such as TraceBuffer<1024>")
                elif handlers and self.probe.read(self.program.vectors, 32) != handlers:
                    self.give_up("The program on the chip is another version than the ELF file: use --flash")
                break
        self.powered.append((since, host_time()))
        if self.started and host_time() - self.started > 5e6:
            self.started = None
            self.recording.add({"status": "No events yet: is this the program on the chip, and does it call start_trace?"})

    def give_up(self, status):
        """The trace of this program can't be read: leave the program alone from now on, and say why"""
        self.probe.write(self.program.trace + self.READ_AT, 0)
        self.probe.power(False)
        self.program.trace = None
        self.recording.add({"status": status})

    def read_events(self):
        """Returns whether the CPU was awake"""
        self.began, self.began_spent = host_time(), self.probe.spent
        # If the CPU just woke up, then it waits before it sleeps again. At the expected time, it does that anyway
        if not 0 < host_time() - self.expected < 10_000:
            self.probe.write(self.program.trace + self.READ_AT, 1)
            if self.ticks:
                self.due = min(self.due, (host_time() - self.tick_zero) / self.tick_length - 2)
        self.show_reading(0)
        # While the CPU sleeps, the tick is 0 on the EFM32GG11B, and the memory is 0 on the EFM32PG1B
        is_awake = self.probe.read(self.counter, 1)[0] != 0
        header = self.probe.read(self.program.trace, 11) if is_awake else [0] * 11
        self.was_deep = header[0] == 0
        magic, _, _, written, _, core_clock, _, _, alarm, _, is_new = header
        if [header[n] for n in (0, 1, 2, 4, 6, 7)] != [self.header[n] for n in (0, 1, 2, 4, 6, 7)]:
            # The program was started again, and has no trace yet
            return False
        if self.read is None or is_new:
            if self.read is not None:
                self.cut()
                self.restart()
            self.probe.write(self.program.trace + self.IS_NEW, 0)
            # What was before isn't interesting, since there are no samples of the current from that time. The last event tells
            # whether the CPU sleeps
            self.read, self.open = max(written - 1, 0), None
        if self.stamp is None:
            # The time stamp comes before the next event, which is after the ones which are read now
            self.probe.write(self.program.trace + self.SYNC, 1)
        self.core_clock = core_clock
        until, never_sleeps = host_time() + self.LONGEST, self.patience == 0
        self.looked = 0
        while True:
            finished = math.inf
            # Also wait for a task which still runs, unless the CPU didn't sleep the last time either
            while (self.read != written or not self.is_asleep) and host_time() < min(until, finished):
                # Once more the start which was the newest word, if there is one
                position = self.read if self.open is None else self.read - 1 & 0xFFFFFFFF
                start = position % self.capacity
                # The number of words is one of 32 bits, and the capacity a power of two
                count = min(written - position & 0xFFFFFFFF, self.capacity - start, self.BLOCK)
                if count >= 64 and host_time() - self.current.last_poll > 3_000:
                    # The probe only keeps the newest samples, which are 25 ms, and a block of words takes up to 15 ms
                    self.current.poll()
                # A block takes up to 15 ms
                self.show_reading(self.SIGN if count < 64 else 0)
                before = host_time()
                words = self.probe.read(self.events + 4 * start, count) if count else []
                if count >= 64:
                    self.word_time = (host_time() - before) / count
                # The next alarm is only right once the CPU has nothing else to do
                header = self.probe.read(self.program.trace, 9)
                magic, _, _, written, _, _, _, _, alarm = header
                # If the CPU falls asleep in between, the words from then on are 0, also the ones of the header
                if magic != self.MAGIC or header[4] != self.tick_hz or header[7] != self.direction or 0 in words:
                    return False
                if written - position & 0xFFFFFFFF > self.capacity:
                    # Some were overwritten meanwhile
                    self.lose(written)
                    break
                self.read = position + count & 0xFFFFFFFF
                self.decode_all(words, self.read == written)
                if self.has_new_task:
                    # While the CPU is awake. If it isn't any more, then there is the next time
                    tasks = self.probe.read(self.program.trace + self.TASKS, self.MAX_TASKS)
                    if any(tasks):
                        self.tasks, self.has_new_task = tasks, False
                if self.read == written:
                    finished = min(finished, host_time() + self.patience)
                if (self.read != written or not self.is_asleep) and host_time() - self.current.last_poll > 10_000:
                    # The probe only keeps the newest samples. After a short read, there is enough time for them later
                    self.current.poll()
            self.patience = self.WORK if self.is_asleep else 0
            # The words which the program wrote during the look before this one tell which tasks ran meanwhile
            self.keep_places()
            self.looks = self.looks or self.look(written)
            before = host_time()
            cycles = self.probe.read(self.DWT, 2)[1]
            between = host_time()
            tick = self.probe.read(self.counter, 1)[0]
            now = (between + host_time()) / 2
            # The header is 0 while the CPU sleeps, like the rest of the memory
            newest = self.probe.read(self.program.trace + self.WRITTEN, 1)[0]
            if tick == 0 or newest == 0:
                # It fell asleep meanwhile, so these aren't the real values
                self.looks, self.watched = None, 0
                return False
            if self.watched is None:
                # What the look which just ended is waiting for
                self.watched = newest - written & 0xFFFFFFFF
            self.keep_places()
            if newest == written or not self.is_waiting() or host_time() > until:
                break
            # It woke up once more while it waited to be read. The alarm from before that isn't its next one any more
            written = newest
        is_behind = self.read != written
        if is_behind or not self.is_asleep:
            # Not known
            alarm = None
        self.reference = ((before + between) / 2, cycles)
        if self.waiting and self.is_asleep:
            # It waited for this, so the cycle counter is still running, and the current isn't low yet
            self.waiting[-1]["reference"] = self.reference
        self.add_tick(now, tick * self.direction & 0xFFFF)
        if not self.ticks or not self.is_asleep and not never_sleeps and now - self.expected < 50_000:
            # It's going to wait after it has finished its work, and only then the next alarm is known
            return False
        self.schedule(now, alarm, is_behind)
        return True

    def look(self, written):
        """Read where the tasks wait which ran since that was read the last time. Returns what `keep_places` needs

        Only while the CPU sleeps, or waits to be read: then no task is in the middle of a poll. One may run while this reads,
        but that writes words, which tell which one it was. The words of the memory which told the place of a task are read at
        once the next time, since most tasks wait at the same few places.
        """
        if not self.places or not self.is_asleep or self.read != written or self.stamp is None or self.looked >= self.LOOK:
            return None
        for index in list(self.ended):
            if index < len(self.tasks) and self.tasks[index]:
                self.unread.setdefault(self.tasks[index])
                self.ended.discard(index)
        if self.has_other_ended:
            # One of the tasks which the program doesn't tell apart
            self.unread.update(dict.fromkeys(address for address in self.places if address not in self.tasks))
            self.has_other_ended = False
        self.during, self.is_unsure, self.is_first, self.watched = set(), False, True, None
        if host_time() - self.current.last_poll > 12_000:
            # The probe only keeps the newest samples
            self.current.poll()
        found, start = [], host_time()
        for address in list(self.unread):
            task = self.places.get(address)
            if task is None:
                # The debug information doesn't have it
                del self.unread[address]
                continue
            self.show_reading(self.SIGN)
            seen, used, known = {}, set(), self.reach.get(address, set())
            for first, count in spans(known):
                seen.update(zip(range(first, first + 4 * count, 4), self.probe.read(first, count)))

            def word(offset):
                at = address + offset & ~3
                if at not in seen:
                    seen[at] = self.probe.read(at, 1)[0]
                used.add(at)
                return seen[at]

            found.append((address, waits.look(task, word)))
            # Also the ones of the places where it waited before: a word more takes a tenth of what a read more does
            self.reach[address] = used | known if len(used | known) <= 16 else used
            if self.looked + host_time() - start >= self.LOOK:
                break
        self.looked += host_time() - start
        if not found:
            return None
        # The moment of these is the one at which the CPU fell asleep the last time. They go to the page with the events of that
        # time, which tell when it was once they are sent. If they were already, it's known
        moment = {"waits": [], "sent": None if self.waiting else round(self.end)}
        if self.waiting:
            self.waiting[-1]["events"].append((self.waiting[-1]["cycles"], self.PLACES, moment))
        return found, moment

    def keep_places(self):
        """Take what the last `look` read for the page, without the tasks which ran meanwhile: the words which the program
        wrote during the look tell which ones, once they are read"""
        if not self.looks or self.watched != 0:
            return
        (found, moment), self.looks = self.looks, None
        ran = {self.tasks[index] if index < len(self.tasks) else 0 for index in self.during}
        if self.is_unsure or 0 in ran:
            # Words are missing, or a task ran whose address isn't known yet
            return
        shown = []
        for address, place in found:
            if address in ran:
                continue
            self.unread.pop(address, None)
            is_new = ("task", address) not in self.lanes
            if is_new and place in (waits.ENDED, waits.NOT_SPAWNED):
                # It has no row, and needs none
                continue
            lane = self.lane("task", address, self.task_name(address))
            shown.append([lane, self.recording.add_place(self.describe(place))])
        if moment["sent"] is None:
            moment["waits"] = shown
        elif shown:
            self.recording.add({"waits": [[lane, moment["sent"], place] for lane, place in shown]})

    @staticmethod
    def describe(place):
        """A place as the page shows it: what a task does instead of waiting, as a text. Or `lines`, from its own function down to
        what it waits for, each as `[depth, file and line, type]`, and the one of them which stands for all, as `short`

        That's the innermost `.await` in the code of the program itself: the function of a task often only calls another one.
        """
        if isinstance(place, str):
            return place

        def lines(wait, depth):
            if isinstance(wait, str):
                return [[depth, wait, ""]]
            line = [depth, f"{waits.short(wait.file)}:{wait.line}", brief(wait.what) if wait.what else ""]
            return [line, *(inner for part in wait.inner for inner in lines(part, depth + 1))]

        def crate(wait):
            path = waits.short(wait.file)
            return path.rpartition("/src/")[0] if "/src/" in path else "" if path.startswith("src/") else os.path.dirname(path)

        own = place
        while len(own.inner) == 1 and isinstance(own.inner[0], waits.Wait) and crate(own.inner[0]) == crate(place):
            own = own.inner[0]
        *folders, file = waits.short(own.file).split("/")
        # Many files have this name: the folder is the one of the module
        file = "/".join([*folders[-1:], file]) if file == "mod.rs" else file
        return {"short": f"{file}:{own.line}", "lines": lines(place, 0)}

    def show_reading(self, after):
        """Tell the program that the script is still reading, if it wasn't told for this time. It stops waiting otherwise"""
        if host_time() - self.last_sign >= after:
            self.sign = self.sign + 1 & 0xFFFFFFFF
            self.probe.write(self.program.trace + self.READING, self.sign)
            self.last_sign = host_time()

    def is_waiting(self):
        """Whether the program waits to be read now, since the CPU would be in EM2 or EM3 otherwise"""
        return self.is_asleep and self.is_deep_next

    def lose(self, written):
        """The program has overwritten words which weren't read yet"""
        moment, position = self.reads[-1] if self.reads else (0, 0)
        why = "small"
        if moment:
            why, reason = self.why_lost(written - position & 0xFFFFFFFF, host_time() - moment)
            # The page has it in a few words
            words, since = written - position & 0xFFFFFFFF, (host_time() - moment) / 1e3
            text = f"the program wrote {words} words into its buffer for {self.capacity} in the {since:.0f} ms since the read before"
            lost = written - self.read & 0xFFFFFFFF
            print(f"After {self.end / 1e6:.3f} s, {lost} events are lost: {text}. {reason}", file=sys.stderr, flush=True)
        self.cut()
        self.recording.add({"lost": written - self.read & 0xFFFFFFFF, "why": why})
        self.read, self.open = written, None
        self.late, self.slow, self.asleep = (0, 0), (0, 0), 0
        self.probe.write(self.program.trace + self.SYNC, 1)

    # A read of the events doesn't take longer by itself, and the script doesn't come later for one, in us
    SLOW_READ, LATE = 100_000, 20_000

    def why_lost(self, words, since):
        """Why the program could overwrite words, of which it wrote this many in the time since the last read: as a word for
        the page, and as a sentence for the terminal

        - "fast": it writes more of them than the probe can read. A larger buffer doesn't help then
        - "probe": the J-Link's library kept the script waiting, during a read or before one
        - "busy": the script didn't get to run in time
        - "asleep": the script came in time, but the chip couldn't be read then, and didn't wait to be
        - "small": none of these, so the buffer doesn't hold what the program writes between two reads
        """
        now, spent = host_time(), self.probe.spent
        if words * self.word_time > 0.8 * since:
            return "fast", "That's more than the debug probe can read"
        # This read, or an attempt before it which didn't work
        took, inside = max((now - self.began, spent - self.began_spent), self.slow)
        late, before = self.late
        before = min(before, late)
        if took > self.SLOW_READ and inside > took / 2:
            return "probe", f"The J-Link took {inside / 1e3:.0f} ms for a read. Its USB connection may be the cause"
        if late > self.LATE and before > late / 2:
            text = f"The script came {late / 1e3:.0f} ms late, of which it waited {before / 1e3:.0f} ms for the J-Link"
            return "probe", f"{text}. Its USB connection may be the cause"
        if took > self.SLOW_READ or late > self.LATE:
            text = f"A read took {took / 1e3:.0f} ms" if took > self.SLOW_READ else f"The script came {late / 1e3:.0f} ms late"
            return "busy", f"{text}, and didn't wait for the J-Link for most of that: this computer was busy"
        planned = self.expected - (now - since)
        if self.asleep and since > 1.5 * planned + self.LATE:
            attempts = "the attempt" if self.asleep == 1 else f"each of the {self.asleep} attempts"
            text = f"The read was due after {planned / 1e3:.0f} ms, but the chip was asleep at {attempts}"
            return "asleep", f"{text}, and didn't wait to be read"
        return "small", "The buffer is too small for that"

    def schedule(self, now, alarm, is_behind=False):
        """Tell the program when to wait the next time. The alarm is the tick at which the CPU wakes up, if that's known"""
        self.late, self.slow, self.asleep = (0, 0), (0, 0), 0
        period = self.period(now)
        tick = self.ticks[-1][1]
        if is_behind:
            # The program writes faster than the probe has read: go on at once, and it waits if it ever sleeps
            self.due, self.is_skipping = tick, False
            self.probe.write(self.program.trace + self.READ_AT, 1)
            self.expected = self.next_read = self.best_read = now
            return
        due = tick + round(period / self.tick_length)
        # The time at which the CPU wakes up again is known. This saves a lot of attempts, unless it's soon
        sleep = 0 if alarm is None else 2**31 if alarm == 0xFFFFFFFF else alarm - tick & 0xFFFFFFFF
        if sleep > 2**31:
            # It was a moment ago
            sleep = 0
        if self.direction != 1:
            # The LETIMER, which counts down, also wakes up the CPU every 0x8000 ticks. With 1 kHz, that's too rare
            wake_up = 0x8000 - tick % 0x8000
            if wake_up * self.tick_length < period / 5:
                wake_up += 0x8000
            if wake_up * self.tick_length < 5 * self.PERIOD:
                sleep = min(sleep, wake_up)
        self.is_skipping = False
        is_far = period / 5 < sleep * self.tick_length < 2**31 * self.tick_length
        # After an alarm which is soon, a program which sleeps may not wake up again for a long time. To come back at this alarm
        # costs less than to try until then. Only a few times in a period: the program could also wake up all the time
        is_soon = 0 < sleep * self.tick_length <= period / 5 and self.is_waiting()
        is_soon &= len(self.soon) < self.SOON or now - self.soon[0] > self.PERIOD
        if is_soon:
            self.soon.append(now)
        if is_far or is_soon:
            due = tick + sleep
            is_possible = is_far and self.current.is_available and self.is_aligned and len(self.errors) >= 5
            is_possible &= self.skipped < self.MAX_SKIPPED and sleep * self.tick_length < self.LONG_SLEEP
            if is_possible and len(self.rises) < 3:
                # Only an undisturbed wake-up shows when the current rises. The time of the one after it isn't known. The tasks
                # may need longer than the last time
                due += round((self.WORK << self.skipped) / self.tick_length)
                self.is_skipping, self.skipped = True, self.skipped + 1
        self.due = due - 1
        # 0 and 1 mean something else
        self.probe.write(self.program.trace + self.READ_AT, max(due & 0xFFFFFFFF, 2))
        self.expected = now + (due - tick) * self.tick_length
        if not self.is_aligned or len(self.errors) < 5:
            self.next_read, self.best_read = self.expected - (self.expected - now) * 0.15, 0
            return
        if self.is_skipping:
            self.next_read = self.best_read = self.expected
            return
        # Better a moment too late than too early: then the program waits, and that's shorter than another attempt. But it doesn't
        # wait for more than 50 ms. The largest error doesn't count: this computer was probably busy
        error = max(200, sorted(self.errors)[-2] * (self.expected - now))
        self.next_read = self.best_read = self.expected + min(error, 5_000, 45_000 - error)
        if self.current.is_available and self.patience and self.expected - self.last_pulse > self.PULSE_PERIOD:
            self.next_read = self.expected - error - self.PULSE

    def period(self, now):
        """Time until the next read, from how fast the program wrote its words up to this one"""
        # Nothing is known about the program before the second read
        period = self.PERIOD if self.is_aligned and self.reads else self.FIRST_PERIOD
        # The time since the last read alone doesn't tell: that can be a few ms with hardly a word, after a read which didn't get
        # them all, or one which came before a wake-up. So the words also count since the last read which is long enough ago
        while len(self.reads) > 1 and now - self.reads[1][0] >= self.RATE_TIME:
            self.reads.popleft()
        windows = (self.reads[0], self.reads[-1]) if self.reads else ()
        rate = max(((self.read - position & 0xFFFFFFFF) / max(now - moment, 1) for moment, position in windows), default=0)
        self.reads.append((now, self.read))
        if rate:
            # The buffer should only be half full, and a program which sleeps doesn't wait for more than 50 ms
            events = min(self.capacity / 2, self.AT_ONCE if self.patience else math.inf)
            period = min(period, max(20_000, events / rate))
        return period

    def decode_all(self, words, is_newest):
        """Get the events from the next words of the buffer, after the start which was the newest word the last time, if
        there was one. `is_newest`: whether the program hasn't written more words than these"""
        if self.open is not None and words:
            again, words = words[0], words[1:]
            if again != self.open and again >> 28 in self.WHOLE and self.stamp is not None:
                # It has ended meanwhile, and nothing else was written before that
                self.stamp = self.stamp + (again >> self.TOOK & self.TOOK_BITS) & 0x0FFFFFFF
                self.add(self.stamp * self.CYCLES, self.WHOLE[again >> 28][1], again >> 20 & 0xFF)
            if not words and again == self.open:
                return
            self.open = None
        for word in words:
            self.decode(word)
        if words and is_newest and words[-1] >> 28 in (self.TASK_START, self.INTERRUPT_START):
            self.open = words[-1]

    def decode(self, word):
        """Get the event from a word of the buffer, see `src/profile/trace.rs`"""
        kind, value = word >> 28, word & 0x0FFFFFFF
        # Whether the program wrote it during the last look
        self.is_during = self.watched > 0
        self.watched -= self.is_during
        if kind in (self.SLEEP, self.SLEEP_DEEP):
            kind, self.is_deep_next = self.SLEEP, kind == self.SLEEP_DEEP
        if kind == self.STAMP:
            # Everything else starts again with it
            self.stamp, self.tick_base, self.blockers = value, None, [0] * 4
        elif kind == self.TICK:
            self.tick_base = value
        elif kind == self.BLOCKERS:
            self.blockers[value >> 26] = value & 0x03FFFFFF
        elif self.stamp is None:
            # Only this is known about the events before the first time stamp
            self.is_asleep = kind == self.SLEEP
        else:
            identifier, time = value >> 20, value & 0xFFFFF
            whole = self.WHOLE.get(kind)
            if whole:
                # Its start first, and its end below
                kind, time, took = whole[0], time & (1 << self.TOOK) - 1, time >> self.TOOK
            self.stamp = self.stamp + time & 0x0FFFFFFF
            if kind in (self.WAKE_UP, self.WAKE_UP_DEEP, self.SLEEP):
                if self.tick_base is None:
                    # This can't be: wait for the next time stamp
                    self.desynchronize()
                    return
                identifier = self.tick_base = self.tick_base + identifier & 0x0FFFFFFF
            elif kind in (self.TASK_START, self.TASK_END) and identifier < self.MAX_TASKS:
                self.has_new_task |= not self.tasks or not self.tasks[identifier]
            elif kind == self.BLOCKER:
                # The words only come with a time stamp. Of the guards, the events only tell whether there is one
                word, bit, is_on = identifier >> 5 & 3, 1 << (identifier & 31), identifier >> 7
                rest = 0 if (word, 0) == self.GUARD else self.blockers[word] & ~bit
                self.blockers[word] = rest | bit if is_on else rest
            self.add(self.stamp * self.CYCLES, kind, identifier)
            if whole:
                self.stamp = self.stamp + took & 0x0FFFFFFF
                self.add(self.stamp * self.CYCLES, whole[1], identifier)

    def add(self, cycles, kind, value):
        """Collect the events until the CPU falls asleep"""
        self.is_asleep = kind == self.SLEEP
        if self.is_first:
            self.is_first = False
            if kind == self.WAKE_UP_DEEP and self.newest.get("sleep", -math.inf) < self.due:
                # The program didn't wait to be read, so the chip slept in EM2 or EM3 during the last look, and woke up before
                # its end. The memory of an EFM32PG1B is 0 then, and so may be what the look read
                self.is_unsure = True
        if kind in (self.TASK_START, self.TASK_END):
            # It waits nowhere meanwhile, and maybe somewhere else afterwards
            if value < self.MAX_TASKS:
                self.ended.add(value)
                if self.is_during:
                    self.during.add(value)
            else:
                self.has_other_ended = True
                self.is_unsure |= self.is_during
        if kind in (self.WAKE_UP, self.WAKE_UP_DEEP, self.SLEEP):
            # 28 bits of the tick
            self.newest_tick = value if self.newest_tick is None else self.newest_tick + (value - self.newest_tick & 0x0FFFFFFF)
        if kind == self.SLEEP:
            if self.awake:
                self.newest = {**self.awake, "sleep": self.newest_tick, "cycles": cycles, "blockers": tuple(self.blockers)}
                # Which kind of sleep the program asked for. The next wake-up tells which one it was
                self.newest["is_deep_next"] = self.is_deep_next
                self.waiting.append(self.newest)
                self.awake = None
        elif kind in (self.WAKE_UP, self.WAKE_UP_DEEP):
            last = self.waiting[-1] if self.waiting else None
            if kind == self.WAKE_UP and last is not None and last is self.newest and cycles - last["cycles"] & 0xFFFFFFFF < self.SHORT:
                # It didn't sleep: the executor ran right after an interrupt, or only looked for work once more
                self.waiting.pop()
                self.awake = {key: last[key] for key in ("wake", "is_deep", "start", "events")}
                self.newest = self.waiting[-1] if self.waiting else self.sent
                return
            if self.newest:
                self.newest["until"] = self.newest_tick
                # The cycle counter runs before EM2 and EM3 as long as the program waits to be read. Later, it only does while the
                # probe is powered
                has_waited = kind == self.WAKE_UP_DEEP and self.newest["sleep"] >= self.due
                self.newest["waited"] = self.cycles_length(cycles - self.newest["cycles"]) if has_waited else 0
            # What an interrupt changed which the program doesn't count as a wake-up
            events = [(cycles, self.BLOCKER, value) for value in self.early]
            self.early.clear()
            self.awake = {"wake": self.newest_tick, "is_deep": kind == self.WAKE_UP_DEEP, "start": cycles, "events": events}
        elif self.awake:
            self.awake["events"].append((cycles, kind, value))
        elif kind == self.BLOCKER:
            self.early.append(value)

    def add_tick(self, now, low):
        """The tick of the chip at this moment, of which only the lowest 16 bits are known"""
        if self.ticks:
            expected = self.ticks[-1][1] + (now - self.ticks[-1][0]) / self.tick_length
        elif self.newest_tick is None:
            return
        else:
            # The newest event was before this, or a moment later
            expected = self.newest_tick + 0x7000
        tick = round(expected) + ((low - round(expected) + 0x8000) & 0xFFFF) - 0x8000
        if self.ticks and (length := now - self.ticks[-1][0]) > 100_000:
            self.errors.append(abs(length - (tick - self.ticks[-1][1]) * self.tick_length) / length)
        self.ticks.append((now, tick))

        # Length of a tick in us. The RC oscillators can be several percent off
        self.tick_length = 1e6 / self.tick_hz
        if self.ticks[-1][0] - self.ticks[0][0] > 200_000:
            self.tick_length = statistics.linear_regression([tick for _, tick in self.ticks], [now for now, _ in self.ticks]).slope
        # Time of the tick 0. The probe reads a tick in the middle of it, on average
        self.tick_zero = statistics.fmean(now - (tick + 0.5) * self.tick_length for now, tick in self.ticks)

    # Converting

    def from_host(self, moment):
        return self.current.from_host(moment) + self.shift

    def tick_time(self, tick):
        """Time at which this tick started, before the comparison with the current"""
        return self.from_host(self.tick_zero + tick * self.tick_length)

    def groups(self):
        """The times between two sleeps which are waiting, as lists. The cycle counter didn't stop within each of the lists"""
        group = []
        for period, following in itertools.zip_longest(list(self.waiting), list(self.waiting)[1:]):
            group.append(period)
            if following and not self.has_drop(period) and self.is_counting(period, following):
                continue
            yield group
            group = []

    def is_counting(self, period, following):
        """Whether the cycle counter was running while the CPU slept: only in EM1, or if the program waited to be read"""
        ticks = following["wake"] - period["sleep"]
        return not following["is_deep"] or (
            ticks > 1 and self.cycles_length(following["start"] - period["cycles"]) > (ticks - 1) * self.tick_length
        )

    def group_time(self, group):
        """Time at which the CPU fell asleep at the end of the group, before the comparison with the current, and how much later
        it could be"""
        end = group[-1]["cycles"]
        # The ticks can be 1 ms long. The time has to be after the start of all of them
        moment = max(
            self.tick_time(tick) + self.cycles_length(end - cycles)
            for period in group
            for tick, cycles in ((period["wake"], period["start"]), (period["sleep"], period["cycles"]))
        )
        reference = group[-1].get("reference")
        if reference and self.tick_length > self.LONG_TICK:
            # A single measurement, but still better than such long ticks
            exact = self.from_host(reference[0]) - self.cycles_length(reference[1] - end)
            if abs(exact - moment) < 3_000:
                return exact, 0
        return moment, self.tick_length

    def cycles_length(self, cycles):
        return (cycles & 0xFFFFFFFF) * 1e6 / self.core_clock

    def send(self):
        """Send the events to the page, as soon as their time is known"""
        if len(self.ticks) < 5 or self.ticks[-1][0] - self.ticks[0][0] < 1e6:
            return
        if self.current.is_available and not self.current.starts:
            return
        self.align_pulses()
        if not self.is_aligned:
            self.align_sleeps()

        for group in self.groups():
            moment, late = self.group_time(group)
            if not self.end - 1e6 < moment < self.from_host(host_time()) + 1e6:
                # This can't be right
                self.cut()
                self.restart()
                break
            if not self.current.is_known(moment + 10_000):
                break
            if self.is_aligned:
                moment += self.compare(group, moment, late)
            if host_time() - self.current.last_poll > 10_000:
                # The events of the first second are sent at once, and the probe only keeps the newest samples
                self.current.poll()
            for period in group:
                self.waiting.popleft()
                self.send_period(period, moment - self.cycles_length(group[-1]["cycles"] - period["cycles"]))
        self.send_guess()

        # A task which doesn't let the CPU sleep
        if self.awake and not self.waiting and self.awake["events"]:
            now, cycles = self.reference
            if self.cycles_length(cycles - self.awake["start"]) > 300_000:
                self.send_period({**self.awake, "cycles": cycles}, self.from_host(now), is_done=False)
                self.awake["events"] = []

    def send_guess(self):
        """Send what the probe did in the sleep which nothing is known after. The program told which kind of sleep it is"""
        if self.end and not self.waiting and not self.awake:
            self.send_powered(self.end, self.sent.get("is_deep_next", False))

    def has_drop(self, period):
        """Whether the current drops after this, and stays low for 2 ms"""
        is_long = "until" not in period or period["until"] - period["sleep"] > self.tick_hz / 500
        return is_long and "reference" not in period and period.get("waited", 0) < 200

    def align_pulses(self):
        """Find out how far off the expected times are, from the moments at which the probe was powered during a sleep"""
        while self.pulses and self.current.is_known(self.current.from_host(self.pulses[0][1]) + 5_000):
            on, off = (self.current.from_host(moment) for moment in self.pulses.popleft())
            changes = [
                (end - start, offset)
                for (offset, start), (_, end) in zip(self.current.drops(on, 3_000, 3_000), self.current.drops(off, 3_000, 3_000))
            ]
            # The current changes by the same value twice: about 3 mA with a crystal, and 1 mA without. If it only does once, then
            # the CPU woke up meanwhile
            height, offset = max(changes, default=(0, 0))
            if height < 1.4:
                continue
            self.heights.append(height)
            if height > 0.7 * statistics.median(self.heights):
                if found := self.current.fall(off + offset, 250, 250):
                    self.offsets.append(offset + found[0])
                    self.update_shift()

    def update_shift(self):
        """The edges are more exact than when the probe was powered, but there may be none"""
        if len(self.edges) >= 3 and self.end - self.last_edge < 10e6:
            self.shift = statistics.median(self.edges)
            if self.offsets:
                self.difference = self.shift - statistics.median(self.offsets)
        elif len(self.offsets) >= 3:
            self.shift, self.is_aligned = statistics.median(self.offsets) + self.difference, True

    def align_sleeps(self):
        """The same, but from the moments at which the CPU fell asleep. The program could repeat itself every few ms"""
        known = [group for group in self.groups() if "until" in group[-1] and self.has_drop(group[-1])]
        times = [moment for moment, _ in map(self.group_time, known[-40:]) if self.current.is_known(moment + 10_000)]
        if len(times) < 8 and self.ticks[-1][0] - self.ticks[0][0] < 4e6:
            return
        total = collections.Counter()
        for moment in times:
            for offset, drop in self.current.drops(moment, 7_000, 7_000):
                # A few big drops shouldn't outweigh the others
                total[round(offset)] += min(max(drop, 0), 2)
        if total:
            # Prefer the closest one
            offset, drop = max(total.items(), key=lambda item: item[1] * (1 - abs(item[0]) / 50_000))
            if drop > self.DROP * len(times):
                self.shift += offset
        self.is_aligned = True

    def compare(self, group, moment, late):
        """How far off the time of these events is, according to the current when the CPU woke up or fell asleep"""
        start = moment - self.cycles_length(group[-1]["cycles"] - group[0]["start"])
        # The CPU can wake up in the middle of a tick, and only the number of the tick is known
        tolerance = 500, 500 + late
        if self.has_drop(group[-1]) and not self.was_powered(moment - 1_000, moment + 1_000 + late):
            found = self.current.fall(moment, *tolerance)
            if found and found[1] > self.DROP:
                change = self.correct(found[0])
                if self.is_quiet(group[0], start + change):
                    rise = self.current.rise(start + change - self.RESTART / 2, self.RESTART, self.RESTART)
                    if rise is not None:
                        self.rises.append(rise - self.RESTART / 2)
                return change
        elif len(self.rises) >= 3 and self.is_quiet(group[0], start):
            # The program waited to be read, so only the wake-up is visible
            offset = self.current.rise(start + statistics.median(self.rises), *tolerance)
            if offset is not None:
                return self.correct(offset)
        return late / 2

    def is_quiet(self, period, start):
        """Whether the current was low before the CPU woke up"""
        since = start - 3_000
        return period["is_deep"] and since > self.end + self.sent.get("waited", 0) and not self.was_powered(since, start - 50)

    def was_powered(self, start, end):
        """Whether the probe was powered between these two moments"""
        offset = self.from_host(0)
        return any(on + offset < end and off + offset > start for on, off in self.recent)

    def correct(self, offset):
        """The correction for a time which is this far off"""
        shift = self.shift
        if self.tick_length > self.LONG_TICK:
            # Each one is off by another part of a tick
            if not self.offsets:
                self.shift += max(-20, min(20, offset / 10))
            return offset
        if not self.offsets or abs(shift + offset - statistics.median(self.offsets) - self.difference) < 400:
            self.edges.append(shift + offset)
            self.last_edge = self.end
            self.update_shift()
        # The median of several ones is more exact than a single one
        change = self.shift - shift
        return change if len(self.edges) >= 3 and abs(offset - change) < 250 else offset

    def send_period(self, period, moment, is_done=True):
        """Send everything since a wake-up, relative to the moment at which the CPU fell asleep"""

        def at(cycles):
            nonlocal end
            end = max(end, moment - self.cycles_length(period["cycles"] - cycles))
            return round(end)

        end = self.end
        changes, places = [], []
        if not period.get("is_sent"):
            start = at(period["start"])
            if self.end:
                changes += [[self.DEEP if period["is_deep"] else self.EM1, round(self.end), start]]
                changes += self.block(() if period["is_deep"] else self.sent.get("blockers", ()), round(self.end))
            changes += [[self.ACTIVE, start, None]]
            # Until when only the probe needed current. The crystal starts before the CPU wakes up. Without the last sample before
            # that, which could already be higher
            rise = start + (statistics.median(self.rises) if self.rises else -self.RESTART) - 1e6 / (self.current.rate or 1)
            if self.sent.get("waited", 0) > start - self.end - 100:
                # The CPU didn't sleep before. Usually it only stopped to wait then, and nothing else ran
                rise = start if period["events"] else start + self.cycles_length(period["cycles"] - period["start"]) + self.SETTLE
            # Nothing is known about the time before the first wake-up, not even where its sleep began
            self.send_powered(self.end, period["is_deep"] and bool(self.end), start, rise)
        for cycles, kind, value in period["events"]:
            if kind == self.BLOCKER:
                changes += self.set_blocking((value >> 5 & 3, value & 31), bool(value >> 7), at(cycles))
                continue
            if kind == self.PLACES:
                # Later ones of this moment are sent by themselves
                value["sent"] = at(cycles)
                places += [[lane, value["sent"], place] for lane, place in value["waits"]]
                continue
            # Each start has its word when it happens: what never ends keeps its bar open
            lane = self.task_lane(value) if kind in (self.TASK_START, self.TASK_END) else self.interrupt_lane(value)
            changes += [[lane, at(cycles), None] if kind in (self.TASK_START, self.INTERRUPT_START) else [lane, None, at(cycles)]]
        if is_done:
            changes += [[self.ACTIVE, None, at(period["cycles"])]]
        else:
            self.awake["is_sent"] = True
        self.end = end
        self.sent = period
        self.recording.add({"changes": changes, "until": round(end), **({"waits": places} if places else {})})

    def send_powered(self, asleep, is_deep, awake=math.inf, rise=math.inf):
        """Send when the probe was powered while the CPU slept, and what the current would have been without that in EM2 or EM3

        If the next wake-up isn't known yet, then only what is long enough ago: the page would have to wait for it otherwise.
        That's a guess, since the CPU may have woken up meanwhile, without waiting to be read. Its wake-up brings these times
        back: then they get what's right, and the sleeps after it their part of them.
        """
        offset = self.from_host(0)
        # Each with whether its bar is still missing
        times = [[start + offset, end + offset, not sent] for start, end, *sent in self.powered]
        if awake == math.inf:
            done = [time for time in times if self.current.is_known(time[1] + self.NOTICED)]
            rest = times[len(done) :]
            self.guessed += self.powered[: len(done)]
        else:
            times = [*([start + offset, end + offset, False] for start, end, *_ in self.guessed), *times]
            self.guessed.clear()
            done = [time for time in times if time[0] < awake]
            # This belongs to the next wake-up
            rest = [[max(start, awake), end, is_new] for start, end, is_new in times if end > awake]
        self.powered = [(start - offset, end - offset, *([] if is_new else [True])) for start, end, is_new in rest]

        # The program waited to be read, and didn't sleep yet. That can take more than one attempt
        waited = self.sent.get("waited", 0)
        if "reference" in self.sent:
            waited = max(waited, self.sent["reference"][0] + offset - asleep)
        if is_deep and waited > 200 and (awake < math.inf or any(time[1] > asleep + waited for time in done)):
            done = sorted([*done, [asleep, asleep + waited, False]])
        parts = []
        for start, end, is_new in done:
            end = min(end, awake)
            if parts and start <= parts[-1][1]:
                parts[-1][1:] = max(parts[-1][1], end), parts[-1][2] or is_new
            elif start < end:
                parts.append([start, end, is_new])

        if is_deep and not parts and awake < math.inf:
            # A sleep which the probe left alone tells best what a sleeping chip needs
            self.learn(self.current.level(asleep + self.SETTLED, rise))
        is_whole = False
        for start, end, is_new in parts:
            # Until when the chip slept on after this. Without a wake-up, the current tells: it rises with it
            until = rise if awake < math.inf else self.current.rise_after(end, end + self.SETTLED + 5_000)
            if is_deep and start <= asleep + self.SETTLE and asleep - self.SETTLE < end < awake and waited <= 200:
                # The probe was powered when the CPU fell asleep, as exactly as the clock of this computer tells, and the program
                # didn't wait for it: it fell asleep in the middle of a read. After waiting, this was never seen
                start = min(start, asleep)
                stays_up = self.stays_up(max(end, asleep), until)
                # Nothing in such a sleep tells how much current a sleeping chip needs
                self.doubtful = None if stays_up is False else asleep
                if stays_up and awake < math.inf:
                    # The rest of the sleep belongs to it
                    end, is_new, is_whole = awake, True, True
            # The bar, unless it was sent before the wake-up was known, or a part of it
            first, is_new = max(start, self.last_powered), is_new and end > self.last_powered
            if is_new:
                self.last_powered = end
            message = {}
            if is_deep and end > asleep and (found := self.without_probe(max(start, asleep), end, asleep, awake, until)):
                *message["without"], end = found
            if is_new:
                message["probe"] = [round(first), round(max(first, end))]
            if message:
                self.recording.add(message)
            if is_whole:
                break

    def learn(self, level):
        """Remember what the chip needed in a sleep in EM2 or EM3 which told it, for the sleeps which the probe covers

        Not from one sleep alone, which may be an unusual one: a sensor of the board which measures meanwhile.
        """
        if level is not None:
            self.levels.append(level)
            self.deep_current = statistics.median(self.levels)

    def stays_up(self, end, until):
        """Whether the chip went on like with the probe after that was turned off at this moment, until the CPU woke up

        If the probe is powered when the CPU falls asleep, a chip with a crystal keeps it running for this whole sleep.
        """
        after = self.current.level(end + 1_000, min(end + 6_000, until))
        if None in (after, self.deep_current):
            # Not known
            return None
        # More than a chip needs while it settles
        return after > self.deep_current + self.STAYS_UP

    def without_probe(self, start, end, asleep, awake, until):
        """What the current would have been in a sleep in EM2 or EM3: as high as next to the time at which the probe was powered

        The current itself shows when that was, more exactly than the clock of this computer. Returns the first and the last
        moment of the samples which are too high, the current in mA which replaces them, and when the probe was turned off.
        """
        current = self.current
        if not current.starts:
            return None
        # For the first milliseconds of a sleep, and after the probe was turned off, the chip needs more current than later
        before = current.level(max(start - 6_000, asleep + self.SETTLED), start - 1_000)
        after = current.level(end + self.SETTLED, min(end + self.SETTLED + 5_000, until)) if end < awake else None
        # There may be too little time on one of the sides, or on both
        level = before if after is None else after
        if self.doubtful == asleep:
            # The probe may have changed this sleep as a whole, see `stays_up`. Then the current next to it isn't the one of a
            # sleeping chip
            level = self.deep_current
        elif level is None:
            level = self.deep_current
            if level is None and end < awake:
                # No sleep has told yet. Right after the probe was turned off, a chip may need more than later
                level = current.level(end + 1_000, min(end + 6_000, until))
        elif awake < math.inf:
            # Not from a guess, which may be about another sleep, or none
            self.learn(level)
        if level is None:
            return None

        def edge(n, step):
            """The samples change slower than the current"""
            for _ in range(20):
                if not 0 <= n + step < len(current.samples) or current.samples[n + step] < level + 0.02:
                    break
                n += step
            return current.time_of(n)

        # Not what the chip needs for itself, before and after this sleep
        first, last = asleep + self.SETTLE, until
        if start > asleep:
            if not (high := current.high(max(start - 1_000, first), min(end, awake), level)):
                return None
            first = max(first, edge(high[0], -1))
        if end < awake:
            if not (high := current.high(start, min(end + 1_000, until), level)):
                # It didn't change the current
                return None
            last, end = min(last, edge(high[-1], 1)), current.time_of(high[-1])
        if last <= first:
            return None
        return round(first), round(last), round(level, 5), end

    def cut(self):
        """Some events are missing: nothing is known about what runs"""
        self.desynchronize()
        self.blocking.clear()
        self.early.clear()
        self.waiting.clear()
        self.awake, self.newest, self.sent = None, {}, {}
        self.end = 0
        self.recording.add({"cut": True})

    def block(self, blockers, asleep):
        """The changes of the rows which show what keeps the chip in EM1, for the moment at which the CPU fell asleep

        The program tells when each of them starts and ends. So this is only for the ones from before the first event, or from
        before some events were lost. The words are the ones of `emu::blockers`.
        """
        sources = {(word, bit) for word, bits in enumerate(blockers[:3]) for bit in range(26) if bits >> bit & 1}
        if blockers[3:] and blockers[3]:
            sources.add(self.GUARD)
        changes = []
        for source in sorted(self.blocking - sources):
            changes += self.set_blocking(source, False, asleep)
        for source in sorted(sources):
            changes += self.set_blocking(source, True, asleep)
        return changes

    def set_blocking(self, source, is_on, moment):
        """The change of a row of what keeps the chip in EM1, if it starts or ends with this word and bit of `emu::blockers`

        A row can have more than one of them: the transmitter and the receiver of a LEUART share theirs, which is on as long as
        one of the two is.
        """
        name = self.blocker(*source)
        was_on = any(self.blocker(*other) == name for other in self.blocking)
        self.blocking.add(source) if is_on else self.blocking.discard(source)
        if was_on == any(self.blocker(*other) == name for other in self.blocking):
            return []
        lane = self.lane("blocker", name, name)
        return [[lane, None, moment] if was_on else [lane, moment, None]]

    def blocker(self, word, bit):
        """Name of a bit of `REASONS` in `src/emu/mod.rs`, which is the one of its row"""
        if word == self.GUARD[0]:
            return "WakeGuard"
        if word == 0:
            return f"DMA channel {bit}"
        if word == 2:
            if bit == 24:
                return "CSEN"
            number = bit % 12
            name = f"USART{number}" if number < self.usarts else f"UART{number - self.usarts}"
            return name if bit < 12 else f"{name} receiver"
        for first, count, name in ((0, 16, "TIMER"), (16, 4, "I2C"), (20, 2, "LEUART"), (22, 2, "LEUART")):
            if first <= bit < first + count:
                return f"{name}{bit - first}"
        return {24: "Slow CPU clock", 25: "Deep sleep is off"}.get(bit, f"Bit {bit}")

    def task_lane(self, index):
        """The row of the page for the task with this number in the events"""
        address = self.tasks[index] if index < len(self.tasks) else 0
        if not address:
            # The program only knows its first ones
            name = "Other tasks" if index == self.OTHER_TASKS else f"Task {index}"
            return self.lane("task", name, name)
        if ("task", address) in self.lanes:
            return self.lanes["task", address]["id"]
        return self.lane("task", address, self.task_name(address))

    def task_name(self, address):
        """The name of the task at this address. The copies of a task are numbered"""
        name, pool = self.program.task(address)
        if address in self.places:
            # As they are in the memory, which is the order in which they were spawned
            copy = self.places[address].copy
            return name if copy is None else f"{name} ({copy + 1})"
        # Without the debug information, in the order in which they ran first
        same = [other for other in self.tasks if other and self.program.task(other)[1] == pool]
        return f"{name} ({same.index(address) + 1})" if len(same) > 1 and address in same else name

    def interrupt_lane(self, number):
        """The row of the page for an interrupt"""
        if ("interrupt", number) in self.lanes:
            return self.lanes["interrupt", number]["id"]
        return self.lane("interrupt", number, self.program.interrupt(number))

    def lane(self, group, key, name):
        """The row of the page for something of a group, which is new if it has none yet"""
        if (group, key) not in self.lanes:
            lane = {"id": len(self.lanes) + 4, "name": name, "group": group}
            self.lanes[group, key] = lane
            self.recording.add_lane(lane)
        return self.lanes[group, key]["id"]


# ---------------------------------------------------------------------------------------------------------------------------------
# The page


class Recording:
    """The messages for the page, as JSON"""

    def __init__(self):
        self.changed = threading.Condition()
        self.lanes = []
        self.messages = collections.deque()
        # Number of the first message which wasn't deleted yet
        self.first = 0
        # Whether the chip is being read. The page can turn that off
        self.is_on = True
        # The bars which have no end yet, by their row: the number of the message with their start, and the start
        self.open = {}
        # End of the events so far
        self.until = 0
        # The places at which tasks wait, which the messages have as their numbers here. And the last one of each row: the
        # number of its message, the time, and the place
        self.places, self.waits = [], {}

    def add(self, message):
        with self.changed:
            now = time.monotonic()
            number = self.first + len(self.messages)
            for lane, moment, place in message.get("waits", ()):
                self.waits[lane] = number, moment, place
            for lane, start, end in message.get("changes", ()):
                if start is None:
                    self.open.pop(lane, None)
                elif end is None:
                    self.open[lane] = number, start
            if "cut" in message:
                self.open.clear()
            self.until = message.get("until", self.until)
            self.messages.append((now, json.dumps(message, separators=(",", ":"))))
            while self.messages[0][0] < now - HISTORY:
                self.messages.popleft()
                self.first += 1
            self.changed.notify_all()

    def add_lane(self, lane):
        self.lanes.append(lane)
        self.add({"lane": lane})

    def add_place(self, place):
        """The number of a place at which a task waits. The page gets each of them once"""
        with self.changed:
            if place not in self.places:
                self.places.append(place)
                self.add({"place": [len(self.places) - 1, place]})
            return self.places.index(place)

    def record(self, is_on):
        """Start or stop reading the chip, for all the pages"""
        with self.changed:
            if self.is_on != is_on:
                self.is_on = is_on
                self.add({"record": is_on})

    def clear(self):
        """Forget everything so far, in all the pages, and for the ones which are opened later"""
        with self.changed:
            self.first += len(self.messages)
            self.messages.clear()
            # These go on from here
            self.open = {lane: (-1, max(start, self.until)) for lane, (_, start) in self.open.items()}
            self.waits = {lane: (-1, moment, place) for lane, (_, moment, place) in self.waits.items()}
            self.add({"clear": True})

    def follow(self):
        """All of the messages, in lists, and an empty list if there are no new ones for a while"""
        with self.changed:
            position = self.first
            # The start of these was deleted, or is too long ago
            bars = [[lane, start] for lane, (number, start) in self.open.items() if number < position]
            waits = [[lane, moment, place] for lane, (number, moment, place) in self.waits.items() if number < position]
            start = json.dumps({"start": self.lanes, "record": self.is_on, "open": bars, "places": self.places, "waits": waits})
        yield [start]
        while True:
            with self.changed:
                self.changed.wait_for(lambda: self.first + len(self.messages) > position, timeout=2)
                position = max(position, self.first)
                new = [message for _, message in itertools.islice(self.messages, position - self.first, None)]
                position += len(new)
            yield from itertools.batched(new, 500) if new else [[]]


def start_server(recording, port):
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            # Other pages in the browser can't get here with a name which they control
            if self.headers.get("Host", "").split(":")[0] not in ("localhost", "127.0.0.1"):
                self.send_error(403)
            elif self.path == "/":
                page = pathlib.Path(__file__).with_suffix(".html").read_bytes()
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(page)))
                self.end_headers()
                self.wfile.write(page)
            elif self.path == "/events":
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                try:
                    for messages in recording.follow():
                        self.wfile.write(f"data: [{','.join(messages)}]\n\n".encode())
                except OSError:
                    # The page was closed
                    pass
            else:
                self.send_error(404)

        def do_POST(self):
            # Only this page may change something
            host = self.headers.get("Host", "")
            if host.split(":")[0] not in ("localhost", "127.0.0.1") or self.headers.get("Origin") != f"http://{host}":
                self.send_error(403)
                return
            if self.path != "/control":
                self.send_error(404)
                return
            try:
                command = json.loads(self.rfile.read(min(int(self.headers.get("Content-Length", "0")), 1000)))
                is_on, is_clear = command.get("record"), command.get("clear")
            except (ValueError, AttributeError):
                self.send_error(400)
                return
            if isinstance(is_on, bool):
                recording.record(is_on)
            if is_clear is True:
                recording.clear()
            self.send_response(204)
            self.end_headers()

        def log_message(self, *_):
            pass

    try:
        server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)
    except OSError as error:
        sys.exit(f"Can't use port {port} ({error.strerror}): choose another one with --port")
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"{error}")
