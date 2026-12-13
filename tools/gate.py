#!/usr/bin/env python3
"""Gate admission and exec, shared by local, candidate and steward callers.

--list and toolchain probes work before Rust is available. Take the gate lock
before the heavy lock (never wait for the former under a heavy holder), then
build the executor under the same exclusive grant. Exec keeps the holder PID,
the caller's streams and both locks. psiv-gate owns the lanes, process tree,
logs, progress, receipt and verdict from there.
"""

from __future__ import annotations

import argparse
import ctypes
import fcntl
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from flock_holders import WHEN_UNSEEN  # noqa: E402
from heavy_lock import (EXCLUSIVE, HELD_ENV, RUNNER_WAIT_ENV, gate_lock_path,  # noqa: E402
                        heavy_lock_path, hold_heavy_lock, lock_holders, wait_reporting)
from rust_helper import built_executables, target_dir  # noqa: E402
#: The cores this process may run on (what cargo's defaults count), at least 1.
from py_suite import available_cores  # noqa: E402

EXIT_OK = 0
EXIT_FAILED = 1
EXIT_REFUSED = 2
#: The environment lacks the gate's toolchain, so nothing ran: the 126 a shell
#: gives a command it can't execute, which tools/pr_gate.py and its runners
#: read as the machine failing, never as a verdict on the commit.
EXIT_UNEQUIPPED = 126

# --list must stay available without a compiler or either lock.
_inventory = json.loads((Path(__file__).resolve().parents[1] /
                         "rust/psiv-gate/commands.json").read_text())
GATE_COMMANDS = [_inventory["commands"][key] for key in _inventory["full"]]
FAST_COMMANDS = [_inventory["commands"][key] for key in _inventory["fast"]]

#: What the gate's commands need from the environment they run in, beyond the
#: standard library (docs/DEVELOPMENT.md, "Current environment", whose
#: `nix develop` shell has all of it). Each Python module the commands import,
#: as the entry point that loads its native extension (Pillow's `PIL.Image`
#: loads `_imaging`; `numpy` its core), with the name it is installed as; and
#: what `cargo fmt`, `cargo test` and `cargo clippy` need, each as a command
#: that runs the toolchain they would get, rustup's shims and
#: rust-toolchain.toml included: a shim is on PATH whether or not its
#: toolchain or component is installed.
GATE_PYTHON_MODULES = {"PIL.Image": "Pillow", "numpy": "NumPy"}
GATE_RUST_PROBES = {"cargo": ("cargo", "--version"), "rustfmt": ("cargo", "fmt", "--version"),
                    "clippy": ("cargo", "clippy", "--version")}

#: Imports each module named on its command line and prints the ones that fail.
_IMPORT_PROBE = ("import importlib, sys\n"
                 "for name in sys.argv[1:]:\n"
                 "    try:\n"
                 "        importlib.import_module(name)\n"
                 "    except Exception:\n"
                 "        print(name)\n")

#: Where a caller asks for this run's receipt: a directory only this run
#: writes, which the caller names (tools/pr_gate.py, so it judges this run's
#: receipt and no other in the shared `build/gate/`). Unset, the receipt goes
#: under GATE_DIR, named for the stamp and the candidate. The commands never
#: see it.
RECEIPT_ENV = "PSIV_GATE_RECEIPT"

#: The heavy-lock class every gate command runs under. The gate's receipt is a
#: timed, reproducible run, so it holds the machine for the whole run: the one
#: exclusive job (docs/DEVELOPMENT.md, "Heavy-run lock").
GATE_LOCK_CLASS = EXCLUSIVE

#: The most build jobs and test threads the gate gives cargo: the configuration
#: measured to fit the exclusive class, cargo's default on the 8-core host (#157,
#: 2026-10-18: a cold `cargo test --workspace --no-run` at 8 jobs peaked at
#: 4,979 MB tree RSS, 39% under the class's 8,192 MB; the built suite at 8
#: threads at 364 MB; docs/DEVELOPMENT.md, "Heavy-run lock"). Cargo's defaults
#: grow with the cores and the budget does not, so a host with more cores still
#: runs 8 until the peak is measured again at a higher count and this is raised.
GATE_MEASURED_PARALLELISM = 8

#: Where receipts go, relative to the root. The lock is shared: see heavy_lock.
GATE_DIR = Path("build") / "gate"


class GateRefused(Exception):
    """The gate declined to start; `exit_code` is what the command line returns."""

    exit_code = EXIT_REFUSED


def utc_stamp(when):
    """`YYYYmmddTHHMMSSZ`, the UTC stamp a receipt directory is named with."""
    return when.strftime("%Y%m%dT%H%M%SZ")


def display_path(path, root):
    """`path` relative to `root` when it is inside, else the path itself."""
    path, root = Path(path), Path(root)
    return str(path.relative_to(root)) if path.is_relative_to(root) else str(path)


def _git(root, *args):
    """(exit code, stdout, stderr) of a git command run in `root`."""
    completed = subprocess.run(["git", *args], cwd=str(root), stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, text=True)
    return completed.returncode, completed.stdout.strip(), completed.stderr.strip()


def git_info(root):
    """The candidate SHA, dirty flag and `git status --porcelain` paths of `root`.

    A root git cannot describe (a test fixture, an exported tree) still yields a
    receipt: sha null, dirty null, no paths, and the reason in `git_error`.
    """
    code, head, err = _git(root, "rev-parse", "HEAD")
    if code != 0 or not head:
        return {"candidate_sha": None, "short_sha": "nogit", "dirty": None,
                "dirty_paths": [], "git_error": err or "git cannot describe this tree"}
    _, short, _ = _git(root, "rev-parse", "--short", "HEAD")
    code, status, err = _git(root, "status", "--porcelain")
    if code != 0:
        return {"candidate_sha": head, "short_sha": short or head[:7], "dirty": None,
                "dirty_paths": [], "git_error": err or "git status failed"}
    paths = status.splitlines()
    return {"candidate_sha": head, "short_sha": short or head[:7],
            "dirty": bool(paths), "dirty_paths": paths}


@contextmanager
def gate_lock(lock_file, wait=False):
    """Hold `lock_file` exclusively for the run.

    When someone else holds it: refuse (GateRefused), or with `wait` print a
    pending notice and block until it is free. Completed background observations
    report elapsed time and holder details every `WAIT_REPORT_S` (`wait_reporting`).
    """
    lock_file = Path(lock_file)
    lock_file.parent.mkdir(parents=True, exist_ok=True)
    handle = os.open(lock_file, os.O_RDWR | os.O_CREAT, 0o644)
    try:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as exc:
            if not wait:
                holders = ", ".join(str(pid) for pid in lock_holders(lock_file, read=WHEN_UNSEEN)) \
                    or "unknown"
                raise GateRefused(
                    f"gate refuses to start: another gate (pid {holders}) holds {lock_file} "
                    f"({exc.strerror or exc}); heavy runs are serialized one at a time"
                ) from exc
            # Holder discovery belongs to wait_reporting's advisory snapshot,
            # so the kernel waiter starts even while /proc is unresponsive.
            print(f"gate: waiting for {lock_file}; holder diagnostics pending", flush=True)
            os.close(handle)
            handle = None
            handle = wait_reporting(lock_file, fcntl.LOCK_EX, sys.stdout,
                                    "PSIV's gate lock, while another gate runs")
        yield handle
    finally:
        if handle is not None:
            os.close(handle)


def cargo_parallelism(cores):
    """Build jobs and test threads for `cores` cores: cargo's default, capped at the measurement."""
    return max(1, min(cores, GATE_MEASURED_PARALLELISM))


def gate_environment(environ, cores):
    """`environ` with `CARGO_BUILD_JOBS` and `RUST_TEST_THREADS` set to `cargo_parallelism`,
    and without a job runner's wait directory (`RUNNER_WAIT_ENV`) or the receipt
    a caller asked for (`RECEIPT_ENV`), which is this run's alone.

    Set, not defaulted: a caller's own `CARGO_BUILD_JOBS=1` would make the run
    a different measurement from the one the receipt describes. The gate's
    commands run under its locks, so any wait in them (a test's own holder)
    is the gate's work, never a wait in line its runner should stop counting.
    """
    count = str(cargo_parallelism(cores))
    kept = {key: value for key, value in environ.items() if key not in (RUNNER_WAIT_ENV, RECEIPT_ENV)}
    return {**kept, "CARGO_BUILD_JOBS": count, "RUST_TEST_THREADS": count}


def _probe(argv, env, root):
    """`argv` run from env's PATH in `root`, or None when it isn't there or won't start
    (a missing interpreter or loader, a file the kernel can't execute)."""
    program = shutil.which(argv[0], path=env.get("PATH", ""))
    if program is None:
        return None
    try:
        return subprocess.run([program, *argv[1:]], cwd=root, env=env,
                              stdin=subprocess.DEVNULL, capture_output=True, text=True)
    except OSError:
        return None


def toolchain_missing(env, root, modules=None, rust=None):
    """What of the gate's toolchain its commands couldn't use in `env`, run from
    `root`, by name, in the order it is checked: `python3` when it isn't on
    env's PATH or won't start, else each of `modules` (default
    `GATE_PYTHON_MODULES`) it can't import, by its installed name; then each of
    `rust` (default `GATE_RUST_PROBES`) whose command doesn't exit 0. Empty
    when nothing is missing.

    Everything is run, not only found, by the programs the commands get, with
    the same environment and directory: a package built for another
    interpreter is found and still fails its import, and a rustup shim is
    found and still fails without its toolchain or component.
    """
    modules = GATE_PYTHON_MODULES if modules is None else modules
    rust = GATE_RUST_PROBES if rust is None else rust
    imported = _probe(["python3", "-c", _IMPORT_PROBE, *modules], env, root)
    if imported is None:
        missing = ["python3"]
    else:
        # A probe that dies (an extension that crashes the interpreter)
        # couldn't say which import failed, so none of them counts.
        failed = set(imported.stdout.split()) if imported.returncode == 0 else set(modules)
        missing = [installed for name, installed in modules.items() if name in failed]
    for name, argv in rust.items():
        ran = _probe(list(argv), env, root)
        if ran is None or ran.returncode != 0:
            missing.append(name)
    return missing


#: prctl's option that makes this process the reaper of its orphaned descendants.
PR_SET_CHILD_SUBREAPER = 36


def become_subreaper():
    """Adopt orphaned build processes so an interrupted bootstrap can reap them."""
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0:
        errno = ctypes.get_errno()
        raise OSError(errno, f"prctl(PR_SET_CHILD_SUBREAPER): {os.strerror(errno)}")


#: The signals that stop a gate run: everything below it is stopped first.
STOPS = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)


class GateStopped(BaseException):
    """The gate was stopped by `signum` (one of STOPS) while it ran."""

    def __init__(self, signum):
        super().__init__(f"stopped by signal {signum}")
        self.signum = signum


def _raise_stopped(signum, _frame):
    raise GateStopped(signum)


def _build(root, env):
    """Build only after admission. Keep Cargo diagnostics live on stderr."""
    args = ["cargo", "build", "--locked", "--quiet", "--manifest-path", "rust/Cargo.toml",
            "--target-dir", str(target_dir(root) / "psiv-gate"), "-p", "psiv-gate",
            "--message-format=json-render-diagnostics"]
    process = subprocess.Popen(args, cwd=root, env=env, stdout=subprocess.PIPE,
                               text=True, start_new_session=True)
    output, _ = process.communicate()
    if process.returncode:
        raise ValueError(f"cannot build psiv-gate (cargo exit {process.returncode})")
    return built_executables(output, ["psiv-gate"], "psiv-gate")["psiv-gate"]


def _handoff(binary, request, env):
    # A dirty tree can exceed the argv limit. Pass the snapshot anonymously
    # and keep stdin, stdout and stderr intact for the caller and commands.
    with tempfile.TemporaryFile(mode="w+") as snapshot:
        json.dump(request, snapshot)
        snapshot.flush()
        for fd in [snapshot.fileno(), *request["locks"]]:
            os.set_inheritable(fd, True)
        sys.stdout.flush()
        sys.stderr.flush()
        # The executor installs its handlers before unblocking these.
        signal.pthread_sigmask(signal.SIG_BLOCK, STOPS)
        os.execve(binary, [str(binary), "run-admitted", str(snapshot.fileno())], env)


@contextmanager
def admission(root, tier="full", wait=False, heavy_lock=None):
    """Yield the locks that must survive exec, gate first."""
    root = Path(root).resolve()
    lock_file = gate_lock_path(root)
    heavy_lock = heavy_lock or heavy_lock_path(root)
    # Under a heavy holder (`heavy_lock.py run --class ...`) the heavy lock
    # is already taken, so waiting here for the gate lock would invert the one
    # lock order (heavy_lock's docstring) and can deadlock: refuse instead.
    nested = os.environ.get(HELD_ENV) == str(Path(heavy_lock).resolve())
    with gate_lock(lock_file, wait and not nested) as gate, \
            hold_heavy_lock(heavy_lock, report=sys.stdout, lock_class=GATE_LOCK_CLASS,
                            gate=tier == "full") as hold:
        yield [gate, *hold.handles]


def run_gate(root, receipt_dir, tier="full", wait=False):
    """Replace this process with its Rust executor after admission."""
    with admission(root, tier, wait) as locks:
        cores = available_cores()
        env = gate_environment(os.environ, cores)
        info = git_info(root)
        # Cargo can leave orphan compilers behind even on success. Keep
        # cleanup inside both reservations until the executor takes over.
        become_subreaper()
        try:
            binary = _build(root, env)
            return _handoff(binary, {
                "locks": locks,
                "git": info,
                "receipt_dir": str(receipt_dir.resolve()),
                "tier": tier,
                "cpu_count": cores,
                "lock_class": GATE_LOCK_CLASS,
            }, env)
        except BaseException:
            signal.pthread_sigmask(signal.SIG_BLOCK, STOPS)
            while True:
                try:
                    pid, _ = os.waitpid(-1, os.WNOHANG)
                except ChildProcessError:
                    break
                if pid == 0:
                    for child in Path("/proc/thread-self/children").read_text().split():
                        try:
                            os.kill(int(child), signal.SIGKILL)
                        except ProcessLookupError:
                            pass
                    time.sleep(0.01)
            raise


def receipt_dir_for(root, fast, environ):
    """Where this run's receipt goes: the directory `RECEIPT_ENV` names (relative to
    the root), else one under GATE_DIR named for the stamp and the candidate
    (read again after admission)."""
    if environ.get(RECEIPT_ENV):
        return Path(root) / environ[RECEIPT_ENV]
    stamp = utc_stamp(datetime.now(timezone.utc))
    suffix = "-fast" if fast else ""
    return Path(root) / GATE_DIR / f"{stamp}-{git_info(root)['short_sha']}{suffix}"


def main(argv=None):
    """`python3 tools/gate.py [--fast] [--wait] [--list]`, run from the repository root."""
    parser = argparse.ArgumentParser(
        prog="python3 tools/gate.py",
        description="Run the repository gate and write its receipt under build/gate/.")
    parser.add_argument("--fast", action="store_true",
                        help="run the per-commit fast tier instead of the full gate")
    parser.add_argument("--wait", action="store_true",
                        help="wait for a running gate to finish instead of refusing")
    parser.add_argument("--list", action="store_true",
                        help="print the commands and exit without running them")
    args = parser.parse_args(argv)
    commands, tier = (FAST_COMMANDS, "fast") if args.fast else (GATE_COMMANDS, "full")
    if args.list:
        for command in commands:
            print(command)
        return EXIT_OK
    root = Path.cwd()
    missing = toolchain_missing(gate_environment(os.environ, available_cores()), root)
    if missing:
        print(f"gate: this environment can't run the gate, nothing was run: no {', '.join(missing)} "
              "(docs/DEVELOPMENT.md, \"Current environment\"; `nix develop` has all of it)",
              file=sys.stderr)
        return EXIT_UNEQUIPPED
    receipt_dir = receipt_dir_for(root, args.fast, os.environ)
    for signum in STOPS:
        signal.signal(signum, _raise_stopped)
    try:
        return run_gate(root, receipt_dir, tier, wait=args.wait)
    except GateRefused as refusal:
        print(str(refusal), file=sys.stderr)
        return EXIT_REFUSED
    except GateStopped as stopped:
        print(f"gate: {stopped}; every command it started was stopped, no receipt",
              file=sys.stderr)
        return 128 + stopped.signum
    except (OSError, ValueError) as error:
        print(f"gate: {error}", file=sys.stderr)
        return EXIT_FAILED


if __name__ == "__main__":
    sys.exit(main())
