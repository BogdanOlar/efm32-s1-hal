#!/usr/bin/env python3
"""Shows in which functions the CPU spends its time, by sampling its program counter while the program runs.

    tools/sample.py [--flash] [--samples N] [--top N] <elf>

The debug probe reads the DWT_PCSR register of the core, about 1500 times per second. This doesn't slow the program down,
which needs no changes. A function which was inlined counts as part of its caller. At the end the probe switches the cycle
counter of the core (DWT_CYCCNT) off, so a program which waits for it hangs until it's enabled again.

It needs a J-Link, such as the one of the kits, with the J-Link tools (JLinkExe), and nm. `probe-rs profile` would do the
same, but can't be used with probe-rs 0.32.0, which rejects all of its arguments.

The probe and the chip are selected with the same environment variables as for the tests: PROBE_RS_PROBE, PROBE_RS_CHIP and
PROBE_RS_SPEED. With --flash, the program is flashed and started first. Otherwise it has to be running already.
"""

import argparse
import collections
import os
import re
import struct
import subprocess
import sys
import tempfile
import time

DEMCR, TRCENA = 0xE000EDFC, 1 << 24
DWT_PCSR = 0xE000101C
# What the register contains while the core is halted, and until it executes an instruction after TRCENA was set
HALTED, NOTHING_EXECUTED = 0xFFFFFFFF, 0
WFE, WFI = 0xBF20, 0xBF30


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("elf", help="the program which runs on the chip")
    parser.add_argument("--flash", action="store_true", help="flash and start the program first")
    parser.add_argument("--samples", type=int, default=5000, help="number of samples (default: %(default)s)")
    parser.add_argument("--top", type=int, default=20, help="number of functions to show (default: %(default)s)")
    args = parser.parse_args()

    code = read_code(args.elf)
    functions = read_functions(args.elf)
    chip = os.environ.get("PROBE_RS_CHIP", "EFM32PG1B200F256GM48")
    if args.flash:
        os.environ["PROBE_RS_CHIP"] = chip
        subprocess.run(["probe-rs", "download", args.elf], check=True)
        subprocess.run(["probe-rs", "reset"], check=True)
        # The start of the program isn't representative
        time.sleep(2)

    asleep = 0
    counts = collections.Counter()
    samples = [pc for pc in sample(chip, args.samples) if pc != HALTED]
    if not samples:
        sys.exit("The core is halted")
    for pc in samples:
        if pc == NOTHING_EXECUTED or code(pc) in (WFE, WFI):
            asleep += 1
        else:
            counts[functions(pc)] += 1

    active = len(samples) - asleep
    print(f"{len(samples)} samples: active {percent(active, len(samples))}, asleep {percent(asleep, len(samples))}\n")
    print("   total   active  function")
    for name, count in counts.most_common(args.top):
        print(f"{percent(count, len(samples))} {percent(count, active)}  {name}")
    if len(counts) > args.top:
        print(f"... and {len(counts) - args.top} more functions")


def percent(part, total):
    return f"{100 * part / total:6.1f} %"


def sample(chip, count):
    """Program counters of the running core"""
    # Only the core matters, and not all the versions of the J-Link tools know all the parts
    core = "Cortex-M3" if re.match("efm32jg", chip, re.IGNORECASE) else "Cortex-M4"
    command = ["JLinkExe", "-NoGui", "1", "-ExitOnError", "1", "-device", core, "-if", "SWD", "-autoconnect", "1"]
    command += ["-speed", os.environ.get("PROBE_RS_SPEED", "2500")]
    if probe := os.environ.get("PROBE_RS_PROBE"):
        # VID:PID:serial number
        command += ["-SelectEmuBySN", probe.split(":")[-1].lstrip("0")]

    with tempfile.NamedTemporaryFile("w", suffix=".jlink") as script:
        script.write(f"w4 {DEMCR:X} {TRCENA:X}\n" + f"mem32 {DWT_PCSR:X} 1\n" * count + "q\n")
        script.flush()
        output = subprocess.run(command + ["-CommandFile", script.name], stdin=subprocess.DEVNULL, capture_output=True, text=True)
    samples = [int(pc, 16) for pc in re.findall(rf"{DWT_PCSR:X} = ([0-9A-F]{{8}})", output.stdout)]
    if output.returncode != 0 or len(samples) != count:
        sys.exit(f"{output.stdout[-2000:]}{output.stderr}\nJLinkExe failed after {len(samples)} samples")
    return samples


def read_functions(elf):
    """Function which returns the name of the function at an address"""
    nm = subprocess.run(["nm", "--demangle", "--print-size", "--defined-only", elf], check=True, capture_output=True, text=True)
    functions = []
    for line in nm.stdout.splitlines():
        fields = line.split(maxsplit=3)
        if len(fields) == 4 and fields[2] in "tTwW":
            # The lowest bit marks Thumb code
            start = int(fields[0], 16) & ~1
            functions.append((start, start + int(fields[1], 16), fields[3]))
    return lambda pc: next((name for start, end, name in functions if start <= pc < end), f"{pc:#010x}")


def read_code(elf):
    """Function which returns the 16 bit instruction at an address"""
    with open(elf, "rb") as file:
        data = file.read()
    if data[:6] != b"\x7fELF\x01\x01":
        sys.exit(f"{elf} isn't a program for the chip")
    offset, size, count = struct.unpack_from("<I", data, 28)[0], *struct.unpack_from("<HH", data, 42)
    segments = []
    for n in range(count):
        kind, start, address, _, length = struct.unpack_from("<5I", data, offset + n * size)
        # PT_LOAD
        if kind == 1:
            segments.append((address, data[start : start + length]))

    def code(pc):
        for address, segment in segments:
            if address <= pc and pc + 2 <= address + len(segment):
                return struct.unpack_from("<H", segment, pc - address)[0]

    return code


if __name__ == "__main__":
    try:
        main()
    except (OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"{error}")
