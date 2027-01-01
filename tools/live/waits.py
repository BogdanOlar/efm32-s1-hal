#!/usr/bin/env python3
"""Tells where each Embassy task of the program on the chip waits: the files and lines of its `.await`s.

    tools/live/waits.py [--timeout S] <elf>

For any program with Embassy tasks which was built with its debug information (`debug = 2`, as a dev build has it). It needs
nothing of the profiler, and adds nothing to the program: the debug information has each `.await` of an `async fn` with its file
and line, and one byte of the RAM tells at which one of them it is.

The CPU is never stopped for this: the script reads while the program runs. The EFM32PG1B and EFM32JG1B can't be read while they
sleep in EM2 or EM3. There the script waits for the moments at which the chip is awake, and says so if it found none. A program
with a trace of the profiler (the feature `profile-trace`, and `profile::start_trace`) waits for the script before it sleeps, as
it does for the live view, and then every task can be read.

It needs a J-Link with its tools, readelf, and Python 3.12. The probe and the chip are selected with the same environment
variables as for the tests: PROBE_RS_PROBE, PROBE_RS_CHIP and PROBE_RS_SPEED.

See the README.md next to this file for the details.
"""

import argparse
import collections
import os
import re
import subprocess
import sys
import time

# No cache files next to the script, which would get into the package
sys.dont_write_bytecode = True


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("elf", help="the program which runs on the chip")
    parser.add_argument("--timeout", type=float, default=5, help="how long to wait for a chip which sleeps, in s (default: 5)")
    args = parser.parse_args()

    try:
        tasks = Debug.of(args.elf).tasks()
    except Unreadable as error:
        sys.exit(f"{error}")
    if not tasks:
        sys.exit(f"{args.elf} has no Embassy tasks in its debug information: build it with `debug = 2`")

    import live

    program = live.Program(args.elf)
    probe = live.Probe()
    try:
        probe.connect()
        probe.power(True)
        memory = Memory(probe, time.monotonic() + args.timeout, program.trace, live.Trace)
        try:
            is_complete = report(tasks, memory, program.vectors, program.handlers(0, 32))
        finally:
            memory.release()
    finally:
        probe.close()
    sys.exit(0 if is_complete else 1)


def report(tasks, memory, vectors=None, handlers=(), out=sys.stdout):
    """Print where each of these tasks waits. Returns whether all of them could be read

    `handlers` is the start of the vector table at `vectors`, which almost every change of a program moves.
    """
    try:
        memory.find([task.address + task.spawned for task in tasks])
        if handlers and memory.words(vectors, len(handlers)) != list(handlers):
            print("The program on the chip is another one than this file, or another build of it: flash this one", file=out)
            return False
    except Asleep:
        print(
            "The chip can't be read: it slept whenever the script looked (an EFM32PG1B or EFM32JG1B answers with zeros in EM2\n"
            "and EM3), or none of the tasks was spawned yet, or the program on the chip is another one than this file.\n"
            + memory.advice(),
            file=out,
        )
        return False
    missing = 0
    for task in tasks:
        try:
            show(task.name, where(task, memory), out)
        except Asleep:
            missing += 1
            print(f"{task.name}  couldn't be read", file=out)
    if missing:
        print(f"\nThe chip slept too much of the time to read {missing} of {len(tasks)} tasks.\n" + memory.advice(), file=out)
    return not missing


def show(name, found, out):
    if isinstance(found, str):
        print(f"{name}  {found}", file=out)
        return
    wait, is_sure = found
    print(name if is_sure else f"{name}  (it ran meanwhile: this may be a mix of two moments)", file=out)
    show_wait(wait, 1, out)


def show_wait(wait, level, out):
    indent = "   " * level
    if isinstance(wait, str):
        print(f"{indent}{wait}", file=out)
        return
    print(f"{indent}{short(wait.file)}:{wait.line}" + (f"  for {wait.what}" if wait.what else ""), file=out)
    for inner in wait.inner:
        show_wait(inner, level + 1, out)


def short(path):
    """A path as somebody would write it: from this folder, or from the crate or the library which the file belongs to"""
    for pattern in (r"/registry/src/[^/]+/(.+)", r"/git/checkouts/[^/]+/[^/]+/(.+)", r"/rustlib/src/rust/library/(.+)"):
        if match := re.search(pattern, path):
            return match[1]
    relative = os.path.relpath(path)
    return relative if not relative.startswith(os.path.join("..", "..")) else path


# ---------------------------------------------------------------------------------------------------------------------------------
# The chip


class Asleep(Exception):
    """The chip wasn't awake in time"""


class Memory:
    """The RAM of a chip which runs, read word by word, and only while the chip is awake

    An EFM32PG1B answers with zeros while it sleeps in EM2 or EM3, also from the middle of a read on. So one word which is never
    0 as long as the chip is awake, the anchor, is read before and after each other word. That one only counts if the anchor
    wasn't 0 both times. A chip which was asleep in between for less time than a read takes would still get through, see `where`.

    A program with a trace of the profiler helps: it's called as the live view calls it, and then waits before it sleeps, for as
    long as it gets a sign of the script every few ms. `header` is the address of its trace, and `layout` the class which knows
    what's in it, `live.Trace`.
    """

    # Time between two signs for a program which waits, in s. It waits for 50 ms
    SIGN = 0.01
    # A word which is 0 is only taken after this many reads in a row, since a sleep between two looks at the anchor gives one too
    ZEROS = 3

    def __init__(self, probe, deadline, header=None, layout=None):
        self.probe, self.deadline, self.header, self.layout = probe, deadline, header, layout
        self.anchor, self.is_awake = None, False
        # Whether the program with the trace is the one on the chip, and the last sign for it
        self.is_waiting, self.sign, self.last_sign = False, 0, 0
        if header is not None:
            probe.call(layout.MAGIC)

    def read(self, address):
        if time.monotonic() > self.deadline:
            raise Asleep
        if self.is_waiting and time.monotonic() - self.last_sign > self.SIGN:
            self.sign, self.last_sign = self.sign + 1, time.monotonic()
            self.probe.write(self.header + self.layout.READING, self.sign)
        return self.probe.read(address, 1)[0]

    def find(self, candidates):
        """Take the first one of these addresses which has something else than 0 as the anchor"""
        while self.anchor is None:
            self.anchor = next((address for address in candidates if self.read(address)), None)
        if self.header is not None and self.word(self.header) == self.layout.MAGIC:
            # Nothing was written to the memory before, since it could be another program. It may not have seen the call yet
            self.probe.write(self.header + self.layout.READ_AT, 1)
            self.probe.call(0)
            self.is_waiting = True

    def release(self):
        """Let a program which waits for the script sleep again. If that doesn't arrive, it gives up by itself after 50 ms"""
        if self.is_waiting:
            self.is_waiting = False
            self.probe.write(self.header + self.layout.READ_AT, 0)

    def advice(self):
        if self.header is None:
            return (
                "A program with the feature `profile-trace` of the HAL which calls `profile::start_trace` waits for this script\n"
                "before it sleeps. Without it, try again, or with a longer --timeout."
            )
        return "Try it with a --timeout which is longer than the program sleeps, and check that it calls `profile::start_trace`."

    def words(self, address, count):
        """Words which are never all 0, such as the ones of the flash"""
        while True:
            values = [self.read(self.anchor), *self.probe.read(address, count), self.read(self.anchor)]
            if values[0] and values[-1] and any(values[1:-1]):
                self.is_awake = True
                return values[1:-1]

    def word(self, address):
        zeros = 0
        while True:
            if not self.is_awake:
                self.is_awake, zeros = self.read(self.anchor) != 0, 0
                continue
            value = self.read(address)
            self.is_awake = self.read(self.anchor) != 0
            zeros = zeros + 1 if self.is_awake and not value else 0
            if self.is_awake and (value or zeros == self.ZEROS):
                return value


# How often a task is read again if it has changed meanwhile
ATTEMPTS = 5


def where(task, memory):
    """Where a task waits: a `Wait` and whether it's from one moment, or what the task does instead, as a text

    Everything is read twice. A task which runs meanwhile could give places from two different moments otherwise, and a chip
    which fell asleep and woke up again within one read a state of 0.
    """
    for _ in range(ATTEMPTS):
        seen = {}

        def word(offset):
            address = task.address + offset & ~3
            if address not in seen:
                seen[address] = memory.word(address)
            return seen[address]

        found = look(task, word)
        is_sure = all(memory.word(address) == value for address, value in seen.items())
        if is_sure:
            break
    return found if isinstance(found, str) else (found, is_sure)


def look(task, word):
    """Where a task waits, as a `Wait`, or what it does instead, as a text. `word` reads the word at an offset in the task

    That's only right if the task didn't run meanwhile, and if the chip was awake: the caller has to know.
    """

    def byte(offset):
        return word(offset) >> 8 * (task.address + offset & 3) & 0xFF

    found = task.debug.wait(task.future, task.offset, byte)
    # Memory which no task ever used is 0, like a future which hasn't run. A task which was spawned has the function which polls it
    if found == UNRESUMED and not word(task.spawned):
        return NOT_SPAWNED
    return STARTS.get(found, found) if isinstance(found, str) else found


# ---------------------------------------------------------------------------------------------------------------------------------
# The debug information

# One `.await` at which a future waits: its file and line, the type which it waits for unless that's an `async fn` itself, and
# where the futures inside that one wait, each as a `Wait`, or as a text if it doesn't wait
Wait = collections.namedtuple("Wait", "file line what inner")

# The states of the future of an `async fn` which are no `.await`
UNRESUMED, RETURNED, PANICKED = "hasn't run yet", "has returned", "has panicked"
STATES = {0: UNRESUMED, 1: RETURNED, 2: PANICKED}
# The same for a task as a whole
NOT_STARTED, ENDED, NOT_SPAWNED = "was spawned, and hasn't run yet", "has ended", "wasn't spawned"
STARTS = {UNRESUMED: NOT_STARTED, RETURNED: ENDED}

# A task: its name, the address of its memory, where its future and the function which polls it are in there, and its number
# among the tasks of the same function if there are several
Task = collections.namedtuple("Task", "name address debug future offset spawned copy")


class Unreadable(Exception):
    """The debug information of the program can't be read"""


class Entry:
    """An entry of the debug information"""

    __slots__ = ("tag", "attributes", "children", "parent", "unit")

    def __init__(self, tag, parent, unit):
        self.tag, self.attributes, self.children, self.parent, self.unit = tag, {}, [], parent, unit or self

    @property
    def name(self):
        return self.attributes.get("DW_AT_name", "")

    def number(self, key, default=0):
        value = self.attributes.get(key)
        return default if value is None else int(value.split()[0], 0)

    def members(self, tag="DW_TAG_member"):
        return [child for child in self.children if child.tag == tag]

    def member(self, name):
        return next((child for child in self.members() if child.name == name), None)

    @property
    def offset(self):
        """Where a member is in its type"""
        return self.number("DW_AT_data_member_location")

    @property
    def path(self):
        """The names of the modules and functions which it's in, and its own"""
        entry, parts = self, []
        while entry is not None and entry.tag != "DW_TAG_compile_unit":
            if entry.name:
                parts.append(entry.name)
            entry = entry.parent
        return parts[::-1]


class Debug:
    """The debug information of a program (DWARF 4), as `readelf` prints it

    This relies on what the compiler and Embassy happen to write there, which no document promises: the future of an `async fn`
    is a type with a variant for each `.await`, and the memory of the tasks of a function is a static `POOL` of `TaskStorage`s.
    """

    # The attributes of the entries which the script uses
    ATTRIBUTES = frozenset(
        "DW_AT_" + name
        for name in (
            "name type byte_size data_member_location decl_file decl_line discr discr_value location stmt_list comp_dir".split()
        )
    )

    def __init__(self, info, lines):
        """From the output of `readelf --debug-dump=info` and of `readelf --debug-dump=rawline`"""
        self.entries = {}
        stack = []
        head = re.compile(r" <(\d+)><([0-9a-f]+)>: Abbrev Number: \d+ \((\w+)\)")
        # A program has about a million of these lines, so only what's needed of them is looked at
        for line in info.splitlines():
            if line.startswith("    <"):
                key, _, value = line[line.index(">") + 1 :].partition(":")
                if stack and (key := key.strip()) in self.ATTRIBUTES:
                    # `(indirect string, offset: 0x1234): name`
                    stack[-1].attributes[key] = value.partition("): ")[2] if value.startswith(" (indirect") else value.strip()
            elif match := head.match(line):
                depth = int(match[1])
                del stack[depth:]
                entry = Entry(match[3], stack[-1] if stack else None, stack[0] if stack else None)
                if stack:
                    stack[-1].children.append(entry)
                stack.append(entry)
                self.entries[int(match[2], 16)] = entry
        self.files = self.file_names(lines)
        self.places = {}

    @classmethod
    def of(cls, elf):
        dumps = []
        for section in ("info", "rawline"):
            try:
                command = ["readelf", f"--debug-dump={section}", elf]
                dumps.append(subprocess.run(command, check=True, capture_output=True, text=True).stdout)
            except FileNotFoundError:
                raise Unreadable("readelf isn't in the PATH: it's part of the binutils") from None
            except subprocess.CalledProcessError as error:
                raise Unreadable(f"readelf can't read {elf}: {error.stderr.strip()}") from None
        return cls(*dumps)

    @staticmethod
    def file_names(lines):
        """The files of each line table, by the offset of the table and the number of the file"""
        tables, table, directories, names = {}, {}, {}, None
        for line in lines.splitlines():
            if line.startswith("  ["):
                # One of the statements, which are most of the lines
                continue
            if match := re.match(r"\s+Offset:\s+(\w+)", line):
                table, directories, names = tables.setdefault(int(match[1], 0), {}), {}, None
            elif "Directory Table" in line:
                names = directories
            elif "File Name Table" in line:
                names = table
            elif "Line Number Statements" in line:
                names = None
            elif names is directories and (match := re.match(r"\s+(\d+)\s+(.*)", line)):
                directories[int(match[1])] = match[2]
            elif names is table and (match := re.match(r"\s+(\d+)\s+(\d+)\s+\d+\s+\d+\s+(.*)", line)):
                table[int(match[1])] = os.path.join(directories.get(int(match[2]), ""), match[3])
        return tables

    def type_of(self, entry, key="DW_AT_type"):
        """The entry which an attribute of this one refers to: its type, unless another one is asked for"""
        reference = entry.attributes.get(key) if entry is not None else None
        return self.entries.get(int(reference.strip("<>"), 16)) if reference else None

    def place(self, entry):
        """File and line of a declaration"""
        file = self.files.get(entry.unit.number("DW_AT_stmt_list"), {}).get(entry.number("DW_AT_decl_file"), "?")
        return os.path.normpath(os.path.join(entry.unit.attributes.get("DW_AT_comp_dir", ""), file)), entry.number("DW_AT_decl_line")

    @staticmethod
    def state_of(entry):
        """The member of the future of an `async fn` which tells where it is, or `None` for every other type"""
        for part in entry.members("DW_TAG_variant_part"):
            if state := part.member("__state"):
                return state
        return None

    def futures(self, entry, offset, byte=None, depth=0):
        """The futures of `async fn`s in a value of this type: the type and the offset of each

        `byte` reads the memory of the value, which tells the variant of an enum, such as the two of a `join`. Without it, an enum
        has none.
        """
        if entry is None or depth > 12 or entry.tag not in ("DW_TAG_structure_type", "DW_TAG_union_type"):
            return []
        if self.state_of(entry):
            return [(entry, offset)]
        members = entry.members()
        for part in entry.members("DW_TAG_variant_part"):
            # An enum: the variant whose value the discriminant has, or else the one without a value
            discriminant, variants, members = self.type_of(part, "DW_AT_discr"), part.members("DW_TAG_variant"), []
            if byte is None or discriminant is None:
                continue
            size = self.type_of(discriminant).number("DW_AT_byte_size", 1) if self.type_of(discriminant) else 1
            value = sum(byte(offset + discriminant.offset + n) << 8 * n for n in range(size))
            valued = [variant for variant in variants if "DW_AT_discr_value" in variant.attributes]
            chosen = [variant for variant in valued if variant.number("DW_AT_discr_value") & (1 << 8 * size) - 1 == value]
            members = (chosen or [variant for variant in variants if variant not in valued])[0:1]
            members = members[0].members() if members else []
        return [
            found
            for member in members
            for found in self.futures(self.type_of(member), offset + member.offset, byte, depth + 1)
        ]

    def awaits(self, future):
        """The `.await`s of an `async fn`, by the state of its future: the file, the line, and the member which it waits for"""
        if (found := self.places.get(id(future))) is None:
            found = self.places[id(future)] = {}
            for part in future.members("DW_TAG_variant_part"):
                for variant in part.members("DW_TAG_variant"):
                    for member in variant.members():
                        suspended = self.type_of(member)
                        if suspended is not None and suspended.name.startswith("Suspend"):
                            found[variant.number("DW_AT_discr_value")] = (*self.place(member), suspended.member("__awaitee"))
        return found

    def wait(self, future, offset, byte):
        """Where the future of an `async fn` waits. `byte` reads the memory of its task"""
        value = byte(offset + self.state_of(future).offset)
        if value not in (awaits := self.awaits(future)):
            return STATES.get(value, f"is in the state {value}, which this file doesn't have: is it the program on the chip?")
        file, line, awaitee = awaits[value]
        awaited = self.type_of(awaitee)
        if awaited is None:
            return Wait(file, line, None, [])
        inner = [self.wait(*found, byte) for found in self.futures(awaited, offset + awaitee.offset, byte)]
        # What the type is generic over is only needed if nothing below tells it
        name = plain("::".join(awaited.path), 0 if inner else 1)
        return Wait(file, line, None if self.state_of(awaited) else name, inner)

    def tasks(self):
        """The tasks of the program, by their names"""
        # The future of a task function `name` is the one of `__name_task::__name_task_inner_function`, which the task macro makes
        storages = {}
        for entry in self.entries.values():
            if entry.tag == "DW_TAG_structure_type" and entry.name.startswith("TaskStorage<") and entry.number("DW_AT_byte_size"):
                future = self.type_of(next(iter(entry.members("DW_TAG_template_type_param")), None))
                header = self.type_of(entry.member("raw"))
                found = self.futures(entry, 0)
                if future is not None and len(future.path) > 2 and found and header is not None and header.member("poll_fn"):
                    storages[tuple(future.path[:-2])] = (entry.number("DW_AT_byte_size"), *found[0], header.member("poll_fn").offset)
        pools = []
        for entry in self.entries.values():
            location = re.search(r"DW_OP_addr: ([0-9a-f]+)", entry.attributes.get("DW_AT_location", ""))
            if entry.tag == "DW_TAG_variable" and entry.name == "POOL" and location and entry.parent is not None:
                *modules, function = entry.parent.path
                if storage := storages.get((*modules, f"__{function}_task")):
                    # The task of `#[embassy_executor::main]`
                    path = (*modules, re.sub("^__embassy_", "", function))
                    pools.append((path, int(location[1], 16), self.type_of(entry).number("DW_AT_byte_size"), storage))
        tasks = []
        for name, (_, address, length, (size, future, offset, spawned)) in zip(distinct([path for path, *_ in pools]), pools):
            for number in range(max(length // size, 1)):
                copy = None if length < 2 * size else number
                numbered = name if copy is None else f"{name} #{number}"
                tasks.append(Task(numbered, address + number * size, self, future, offset, spawned, copy))
        return sorted(tasks, key=lambda task: task.name)


def plain(name, depth):
    """The name of a type with this many levels of what it's generic over: `Join<A<B>, C>` is `Join<A, C>` with one"""
    result, level = "", 0
    for part in re.split("([<>])", name):
        level -= part == ">"
        if level < depth or level == depth and part not in "<>":
            result += part
        level += part == "<"
    return result


def distinct(paths):
    """Each of these paths as a name, with as many of its modules as it takes to tell it from the other ones

    `buttons::task` and `display::task`, but `blink` if there is no other one.
    """
    names = []
    for path in paths:
        others = [other for other in paths if other != path]
        count = next((n for n in range(1, len(path)) if all(other[-n:] != path[-n:] for other in others)), len(path))
        names.append("::".join(path[-count:]))
    return names


if __name__ == "__main__":
    main()
