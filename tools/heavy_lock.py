#!/usr/bin/env python3
"""Thin Python client and CLI adapter for the Rust `psiv-gate lock` command.

    python3 tools/heavy_lock.py [--gate]
    python3 tools/heavy_lock.py status
    python3 tools/heavy_lock.py check-parent
    python3 tools/heavy_lock.py run [--priority] --class CLASS [--slots N] [--log FILE] -- <cmd...>

All lock paths, classes, queueing, wait reporting, parent checks, and slot/unit
caps are owned by `psiv-gate lock`. This module only delegates CLI invocations
via `os.execv`, queries paths and slot caps from `psiv-gate lock`, and acquires
live lock descriptors for Python callers over `tools/lock_transport.py`.

Stdlib only, Python 3, Linux.
"""

from __future__ import annotations

import codecs
import os
import subprocess
import sys
import threading
from collections.abc import Iterator, Mapping, MutableMapping, Sequence
from contextlib import contextmanager, suppress
from dataclasses import dataclass
from pathlib import Path
from typing import Any

if __package__:
    from .gate_binary import gate_binary
    from .lock_transport import (
        ChildExitError,
        LockGrant,
        ProtocolError,
        acquire_grant,
        close_handles,
    )
else:
    # Executing the script through an absolute path can put another
    # checkout's "tools" package on PYTHONPATH. Use our own siblings.
    from gate_binary import gate_binary
    from lock_transport import (
        ChildExitError,
        LockGrant,
        ProtocolError,
        acquire_grant,
        close_handles,
    )

HEAVY_LOCK_ENV = "PSIV_HEAVY_LOCK"
HELD_ENV = "PSIV_HEAVY_LOCK_HELD"
HELD_CLASS_ENV = "PSIV_HEAVY_LOCK_CLASS"
HELD_SLOTS_ENV = "PSIV_HEAVY_LOCK_SLOTS"
PRIORITY_ENV = "PSIV_LOCK_PRIORITY"
GODOT_SLOTS_ENV = "PSIV_GODOT_SLOTS"
UNITS_ENV = "PSIV_LOCK_UNITS"
RUNNER_WAIT_ENV = "PROJ_WAIT_DIR"
EXIT_HELD_BY_PARENT = 2

EXCLUSIVE = "exclusive"
GODOT = "godot"
BUILD = "build"
EXTENSION = "extension"
PYTHON = "python"
PACK = "pack"
LOCK_CLASSES = (EXCLUSIVE, GODOT, BUILD, EXTENSION, PYTHON, PACK)


@dataclass(frozen=True)
class Hold:
    """What a `hold_heavy_lock` block holds: its class and godot slots (an
    exclusive hold covers every slot), and whether an ancestor holds it."""

    path: Path
    lock_class: str
    slots: int
    nested: bool
    # The owning process may pass these through exec. Nested holds own no files.
    handles: tuple[int, ...] = ()


def _execution(environ: Mapping[str, str] | None) -> tuple[Path, dict[str, str]]:
    """Resolve the tool in the host environment and keep lock policy local."""
    if environ is None or environ is os.environ:
        return gate_binary(), dict(os.environ)
    env = dict(environ)
    env.setdefault("PATH", os.environ.get("PATH", os.defpath))
    # A caller may supply just the lock overrides. Cargo needs the host
    # toolchain, but host markers and budgets must never reach the request.
    return gate_binary({**os.environ, **env}), env


def _query_lock(
    args: tuple[str, ...],
    *,
    start: str | os.PathLike[str] | None = None,
    environ: Mapping[str, str] | None = None,
) -> bytes:
    binary, env = _execution(environ)
    try:
        completed = subprocess.run(
            [os.fspath(binary), "lock", *args],
            cwd=None if start is None else os.fspath(start),
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
        )
    except OSError as exc:
        raise ValueError(f"failed to run lock helper {binary}: {exc}") from exc
    if completed.returncode != 0:
        detail = completed.stderr.decode("utf-8", errors="replace").strip()
        if detail:
            raise ValueError(detail)
        raise ValueError(
            f"lock helper {binary} exited with status {completed.returncode}"
        )
    return completed.stdout


def _parse_path_output(raw: bytes, label: str) -> Path:
    if not raw.endswith(b"\n"):
        raise ValueError(f"malformed {label} output from lock helper: {raw!r}")
    payload = raw[:-1]
    if not payload or b"\x00" in payload or b"\n" in payload:
        raise ValueError(f"malformed {label} output from lock helper: {raw!r}")
    return Path(os.fsdecode(payload))


def heavy_lock_path(
    start: str | os.PathLike[str] | None = None,
    environ: Mapping[str, str] | None = None,
) -> Path:
    """Return the repository-wide heavy-run lock path via `psiv-gate lock`."""
    return _parse_path_output(
        _query_lock((), start=start, environ=environ),
        "heavy lock path",
    )


def gate_lock_path(
    start: str | os.PathLike[str] | None = None,
    environ: Mapping[str, str] | None = None,
) -> Path:
    """Return the repository-wide gate lock path via `psiv-gate lock --gate`."""
    return _parse_path_output(
        _query_lock(("--gate",), start=start, environ=environ),
        "gate lock path",
    )


def godot_slots(environ: Mapping[str, str] | None = None) -> int:
    """Return the configured Godot slot cap via `psiv-gate lock slots`."""
    raw = _query_lock(("slots",), environ=environ)
    if not raw.endswith(b"\n"):
        raise ValueError(f"malformed godot slots output from lock helper: {raw!r}")
    payload = raw[:-1]
    if not payload or not payload.isascii():
        raise ValueError(f"malformed godot slots output from lock helper: {raw!r}")
    text = payload.decode("ascii")
    if not text.isdigit():
        raise ValueError(f"malformed godot slots output from lock helper: {raw!r}")
    value = int(text)
    if value < 1:
        raise ValueError(f"malformed godot slots output from lock helper: {raw!r}")
    return value


def _helper_env(
    environ: Mapping[str, str],
    *,
    path: str | os.PathLike[str] | None,
    priority: bool | None,
) -> dict[str, str]:
    env = dict(environ)
    if path is not None:
        raw_path = os.fspath(path)
        if raw_path:
            env[HEAVY_LOCK_ENV] = raw_path
    if priority is not None and not priority:
        env.pop(PRIORITY_ENV, None)
    return env


def _acquire_argv(
    binary: Path,
    *,
    lock_class: str,
    slots: int,
    priority: bool | None,
    gate: bool,
) -> list[str]:
    argv = [os.fspath(binary), "lock", "acquire", "--class", str(lock_class)]
    if lock_class == GODOT:
        argv.extend(("--slots", str(slots)))
    if priority:
        argv.append("--priority")
    if gate:
        argv.append("--gate")
    return argv


@contextmanager
def report_stream(report: Any) -> Iterator[Any]:
    """Route helper stderr directly to `report` (inheriting fd 2 by default)."""
    stream = sys.stderr if report is None else report
    if stream is None:
        yield None
        return
    try:
        fd = stream.fileno()
    except (AttributeError, OSError, ValueError):
        if report is None and getattr(stream, "closed", False):
            yield None
            return
        fd = None
    if isinstance(fd, int) and fd >= 0:
        with suppress(AttributeError, OSError, ValueError):
            stream.flush()
        yield None if (report is None and fd == 2) else stream
        return

    read_fd, write_fd = os.pipe()
    decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")

    def _drain() -> None:
        try:
            while True:
                chunk = os.read(read_fd, 4096)
                if not chunk:
                    break
                text = decoder.decode(chunk)
                if text:
                    stream.write(text)
                    with suppress(AttributeError, OSError, ValueError):
                        stream.flush()
            tail = decoder.decode(b"", final=True)
            if tail:
                stream.write(tail)
                with suppress(AttributeError, OSError, ValueError):
                    stream.flush()
        finally:
            with suppress(OSError):
                os.close(read_fd)

    thread = threading.Thread(target=_drain, daemon=True)
    try:
        thread.start()
    except BaseException:
        with suppress(OSError):
            os.close(read_fd)
        with suppress(OSError):
            os.close(write_fd)
        raise
    try:
        yield write_fd
    finally:
        with suppress(OSError):
            os.close(write_fd)
        thread.join()


def _hold_from_grant(grant: LockGrant) -> Hold:
    if grant.lock_class not in LOCK_CLASSES:
        raise ProtocolError(f"unexpected heavy lock class in grant: {grant.lock_class!r}")
    if grant.nested:
        if grant.handles:
            raise ProtocolError(
                f"nested heavy lock grant carried {len(grant.handles)} descriptor(s)"
            )
    elif not grant.handles:
        raise ProtocolError("non-nested heavy lock grant carried 0 descriptors")
    return Hold(
        path=grant.path,
        lock_class=grant.lock_class,
        slots=grant.slots,
        nested=grant.nested,
        handles=grant.handles,
    )


@contextmanager
def hold_heavy_lock(
    path: str | os.PathLike[str] | None = None,
    environ: MutableMapping[str, str] | None = None,
    report: Any = None,
    lock_class: str = EXCLUSIVE,
    slots: int = 1,
    priority: bool | None = None,
    gate: bool = False,
) -> Iterator[Hold]:
    """Acquire and hold the heavy lock via `psiv-gate lock acquire`, yielding a `Hold`.

    A nested hold under a matching `PSIV_HEAVY_LOCK_HELD` marker owns no file
    descriptors and leaves the caller's environment markers untouched. A fresh
    hold keeps the transferred lock descriptors open in this process, exports
    the held markers in `environ` (default `os.environ`) for the block, and
    restores the markers and closes every descriptor on normal or exceptional
    exit without mutating any caller `PSIV_HEAVY_LOCK` override.
    """
    target_env: MutableMapping[str, str] = os.environ if environ is None else environ
    binary, env = _execution(target_env)
    helper_env = _helper_env(env, path=path, priority=priority)
    argv = _acquire_argv(
        binary,
        lock_class=lock_class,
        slots=slots,
        priority=priority,
        gate=gate,
    )
    grant: LockGrant | None = None
    try:
        with report_stream(report) as helper_stderr:
            try:
                grant = acquire_grant(
                    argv, env=helper_env, stderr=helper_stderr,
                    stdout=helper_stderr if gate else subprocess.DEVNULL,
                )
            except ChildExitError as error:
                if error.before_grant and error.returncode == EXIT_HELD_BY_PARENT:
                    raise SystemExit(EXIT_HELD_BY_PARENT) from None
                raise

        hold = _hold_from_grant(grant)
        if hold.nested:
            yield hold
            return
        markers = {
            HELD_ENV: os.fspath(hold.path),
            HELD_CLASS_ENV: hold.lock_class,
            HELD_SLOTS_ENV: str(hold.slots),
        }
        previous = {key: target_env.get(key) for key in markers}
        try:
            target_env.update(markers)
            yield hold
        finally:
            for key, value in previous.items():
                if value is None:
                    target_env.pop(key, None)
                else:
                    target_env[key] = value
    finally:
        if grant is not None:
            close_handles(grant.handles)


def main(argv: Sequence[str] | None = None) -> int:
    """Replace this process with `psiv-gate lock <argv...>`."""
    args = list(sys.argv[1:] if argv is None else argv)
    try:
        binary = gate_binary()
    except ValueError as exc:
        print(f"heavy_lock.py: {exc}", file=sys.stderr, flush=True)
        return EXIT_HELD_BY_PARENT
    with suppress(OSError, ValueError):
        sys.stdout.flush()
    with suppress(OSError, ValueError):
        sys.stderr.flush()
    try:
        os.execv(os.fspath(binary), [os.fspath(binary), "lock", *args])
    except OSError as exc:
        print(f"heavy_lock.py: failed to exec {binary}: {exc}", file=sys.stderr, flush=True)
        return EXIT_HELD_BY_PARENT


if __name__ == "__main__":
    sys.exit(main())
