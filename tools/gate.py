#!/usr/bin/env python3
"""Launch the native gate and keep its command list available without Cargo."""

from __future__ import annotations

import json
import os
import signal
import sys
import threading
from collections.abc import Sequence
from contextlib import contextmanager, suppress

if __package__:
    from .gate_binary import GATE_BINARY_ENV, ROOT, STOPS, tool_usable, gate_binary
else:
    # Executing the script through an absolute path can put another
    # checkout's "tools" package on PYTHONPATH. Use our own sibling.
    from gate_binary import GATE_BINARY_ENV, ROOT, STOPS, tool_usable, gate_binary

EXIT_FAILED = 1
#: The environment lacks the gate's toolchain, so nothing ran: the 126 a shell
#: gives a command it can't execute, which tools/pr_gate.py and its runners
#: read as the machine failing, never as a verdict on the commit.
EXIT_UNEQUIPPED = 126


class _GateStopped(BaseException):
    """The launcher was stopped by `signum` (one of STOPS) during bootstrap."""

    def __init__(self, signum: int) -> None:
        super().__init__(f"stopped by signal {signum}")
        self.signum = signum


@contextmanager
def _stop_on_signals():
    if threading.current_thread() is not threading.main_thread():
        yield
        return
    previous = {}
    first_signal: int | None = None

    def _raise(signum: int, _frame: object) -> None:
        nonlocal first_signal
        if first_signal is None:
            first_signal = signum
            raise _GateStopped(signum)

    for signum in STOPS:
        previous[signum] = signal.signal(signum, _raise)
    try:
        yield
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)


def _cold_cli(args: list[str]) -> int | None:
    """Answer non-running requests before a compiler is available."""
    usage = "usage: psiv-gate gate [--fast] [--wait] [--list]"
    for arg in args:
        if arg in ("-h", "--help"):
            print(usage)
            return 0
        if arg not in ("--fast", "--wait", "--list"):
            print(f"psiv-gate gate: unknown argument {arg}", usage, sep="\n", file=sys.stderr)
            return 2
    if "--list" not in args:
        return None
    inventory = json.loads((ROOT / "rust/psiv-gate/commands.json").read_text())
    for name in inventory["fast" if "--fast" in args else "full"]:
        print(inventory["commands"][name])
    return 0


def _unequipped(tool: str) -> int:
    print(
        f"gate: this environment can't run the gate, nothing was run: no {tool} "
        '(docs/DEVELOPMENT.md, "Current environment"; `nix develop` has all of it)',
        file=sys.stderr,
        flush=True,
    )
    return EXIT_UNEQUIPPED


def main(argv: Sequence[str] | None = None) -> int:
    """Replace this process with `psiv-gate gate <argv...>`."""
    args = list(sys.argv[1:] if argv is None else argv)
    cold = GATE_BINARY_ENV not in os.environ
    if cold and (status := _cold_cli(args)) is not None:
        return status
    try:
        with _stop_on_signals():
            build = cold and (ROOT / "rust/Cargo.toml").is_file()
            if build and not tool_usable("cargo", ROOT, os.environ):
                return _unequipped("cargo")
            try:
                binary = gate_binary()
            except ValueError:
                # Cargo may select its own compiler. Only diagnose a missing
                # executable if the bootstrap actually failed.
                compiler = os.environ.get("RUSTC") or "rustc"
                if build and not tool_usable(compiler, ROOT, os.environ):
                    return _unequipped("rustc")
                raise
            for stream in (sys.stdout, sys.stderr):
                with suppress(OSError, ValueError):
                    stream.flush()
            # exec resets handlers but preserves the mask. The native runner
            # unblocks these signals once its own handlers are installed.
            previous = signal.pthread_sigmask(signal.SIG_BLOCK, STOPS)
            try:
                os.execv(os.fspath(binary), [os.fspath(binary), "gate", *args])
            except OSError as error:
                print(f"gate: failed to exec {binary}: {error}", file=sys.stderr, flush=True)
                return EXIT_FAILED
            finally:
                signal.pthread_sigmask(signal.SIG_SETMASK, previous)
    except _GateStopped as stopped:
        print(
            f"gate: {stopped}; every command it started was stopped, no receipt",
            file=sys.stderr,
            flush=True,
        )
        return 128 + stopped.signum
    except ValueError as error:
        print(f"gate: {error}", file=sys.stderr, flush=True)
        return EXIT_FAILED


if __name__ == "__main__":
    sys.exit(main())
