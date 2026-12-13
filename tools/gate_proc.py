"""tools/gate_proc.py - Linux /proc helpers retained for tools/gate.py (#887).

Kept as a gate-only module while `tools/gate.py` remains in Python; the
standalone process-tree measurement CLI lives in `rust/psiv-gate/`
(`psiv-gate tree-rss`).

Linux only (it reads /proc). Stdlib only, Python 3.
"""

from __future__ import annotations

import os
from pathlib import Path


def core_clocks(cpuinfo=Path("/proc/cpuinfo")):
    """Every core's current clock in MHz, from `cpuinfo`; [] where it has none."""
    try:
        return [float(line.split(":", 1)[1]) for line in cpuinfo.read_text().splitlines()
                if line.startswith("cpu MHz")]
    except (OSError, ValueError, IndexError):
        return []


def cpu_mhz(cpuinfo=Path("/proc/cpuinfo")):
    """The mean current clock over every core, in MHz, or None where the file has none.

    Cargo's default jobs and test threads scale with the cores and the clock,
    so a timing is read beside the clock it ran at (the host boosts above its
    base clock under load; DEVELOPMENT.md's measurement table).
    """
    values = core_clocks(cpuinfo)
    return sum(values) / len(values) if values else None


def load_1m(loadavg=Path("/proc/loadavg")):
    """The 1-minute load average, or None where the file is absent.

    The heavy lock excludes locked jobs only; an unlocked headless run (a
    resume check's parallel `psiv-campaign` resumes) still competes for the
    cores, and a timing taken beside one is read with its load.
    """
    try:
        return float(loadavg.read_text().split()[0])
    except (OSError, ValueError, IndexError):
        return None


def _table(proc):
    """{pid: (parent pid, state)} for every process `proc` lists now (state is
    `/proc/<pid>/stat`'s letter: Z for a zombie, which has exited)."""
    table = {}
    for entry in os.listdir(proc):
        if not entry.isdigit():
            continue
        try:
            stat = (proc / entry / "stat").read_bytes()
        except OSError:  # it exited between the listing and the read
            continue
        # comm can contain parentheses and arbitrary bytes, including a
        # truncated UTF-8 character. Only the fields after it are ASCII.
        fields = stat.rpartition(b")")[2].split()
        if len(fields) > 1 and fields[1].isdigit():
            table[int(entry)] = (int(fields[1]), fields[0].decode("ascii"))
    return table


def _children(proc, table=None):
    """{parent pid: [child pids]} for every process `proc` (or `table`, a
    `_table`) lists."""
    children = {}
    for pid, (parent, _state) in (_table(proc) if table is None else table).items():
        children.setdefault(parent, []).append(pid)
    return children


def below(root, proc=Path("/proc")):
    """{pid: (parent pid, state)} for every process descended from `root`, not
    `root` itself, as `proc` lists them now."""
    table = _table(proc)
    children = _children(proc, table)
    found, stack = {}, list(children.get(root, ()))
    while stack:
        pid = stack.pop()
        if pid in found or pid == root:
            continue
        found[pid] = table[pid]
        stack.extend(children.get(pid, ()))
    return found
