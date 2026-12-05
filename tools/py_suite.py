#!/usr/bin/env python3
"""tools/py_suite.py - the gate's Python suite, one test module per task across processes (#166).

    PYTHONPATH=. python3 tools/py_suite.py [--fast] [--jobs N]

Runs the modules `python3 -m unittest discover -s tests` would run, each as one
task, on a pool of worker processes started fresh (`spawn`), so a module's
tests run in its worker exactly as `unittest` runs them, fixtures and all
(`setUpModule`, `setUpClass`). A worker keeps running modules until the queue
is empty, so one-time research fixtures are paid once per worker, not
once per module. `--fast` leaves out SLOW_PYTHON_MODULES: the per-commit
tier. The full gate runs every module.

Before any worker starts, the Rust helpers the modules run are provisioned
once (`prepare_helpers`): one Cargo run builds every helper that has no
override or current build into the helpers' own target (tools/rust_helper.py),
and each worker gets their paths in the helpers' `PSIV_*_BINARY` variables. So
no module builds one in its worker, waiting on the gate's Rust lane for
Cargo's lock on the workspace target.

The pool has min(available cores, PYTHON_MEASURED_WORKERS) workers, or
`--jobs N`; the cap is the worker count measured to fit the gate's lock class.
Modules go out longest first: those in SCHEDULE_SECONDS by their measured
seconds, then the rest in name order, so a slow module starts early instead of
ending the run alone, in either tier.

The report is unittest's: each failure's and error's block, then `Ran N tests
in Xs` and `OK` or `FAILED (failures=.., errors=.., skipped=..)`, summed over
every module, which is what the gate's receipt parses. A module that cannot be
imported is one error, as `discover` reports it. A worker that dies (killed,
or a crash in the interpreter) fails the step: every module it had not
finished is reported by name and counted as one error, never dropped. Exit 0
when every test passed, 1 otherwise.

Under burrow's flaky step, which sets FLAKY_EXPIRED and FLAKY_REPORT
(docs/DEVELOPMENT.md, "Flaky tests"), a failed test runs once more, unless
its quarantine has run out, and one that passes then is flaky: it's reported,
and fails nothing. Unless both are set, and neither is empty, every failure
fails the step.

Stdlib only, Python 3.
"""

from __future__ import annotations

import argparse
import importlib
import io
import json
import os
import re
import sys
import time
import traceback
import unittest
from concurrent.futures import ProcessPoolExecutor, as_completed
from concurrent.futures.process import BrokenProcessPool
from multiprocessing import get_context
from pathlib import Path

TOOLS_DIR = str(Path(__file__).resolve().parent)

#: What discovery imports: `unittest discover`'s default pattern.
PATTERN = "test*.py"

#: Python test modules the fast tier leaves to the full gate: the base gate's
#: list, measured at 6 s or more. A module added here leaves the fast tier, so a
#: later long module goes in SCHEDULE_SECONDS instead, which orders the queue.
#: Values are those historical seconds, with warmed research fixtures. Every
#: name must be a module under tests/ (tests/test_py_suite.py checks), so a
#: rename cannot leave a stale entry here.
SLOW_PYTHON_MODULES = {
    "test_oracle_battle_fixture_reload": 32.0,
    "test_map_patches": 12.8,
    "test_oracle_host_binary": 12.3,
    "test_extract_stamp": 7.7,
    "test_sprites": 7.2,
}

#: Seconds each module of 3 s or more took in one full Python suite, plus every
#: module in SLOW_PYTHON_MODULES whatever it took, so a module declared slow
#: never falls to name order in the full tier (tests/test_py_suite.py checks):
#: what orders the pool's queue (`schedule`), longest first, in either tier. Only
#: the queue reads it; the fast tier leaves out SLOW_PYTHON_MODULES alone, so a
#: long module goes here without leaving the fast tier. Measured 2026-12-04 on the
#: 6-core development host, 4 workers, under the exclusive class at load 12 to
#: 17, with every local input and a built extension, after the Rust helpers
#: moved to their own target: 1,938 tests in 52 s, none skipped.
#: Every name must be a module under tests/ (tests/test_py_suite.py checks).
SCHEDULE_SECONDS = {
    "test_pr_gate": 47.1,
    "test_heavy_lock_budget": 20.8,
    "test_gate_heavy_lock": 9.0,
    "test_heavy_lock": 8.7,
    "test_gate_lanes": 8.4,
    "test_heavy_lock_wait": 8.0,
    "test_oracle_host_binary": 7.7,
    "test_oracle_battle_fixture_reload": 7.7,
    "test_gate": 7.3,
    "test_extract_stamp": 6.3,
    "test_run_root": 6.0,
    "test_tree_rss": 4.4,
    "test_local_inputs": 4.4,
    "test_gate_lock_reads": 3.4,
    "test_resume_check": 3.3,
    "test_battle_animations": 3.3,
    "test_sprites": 1.4,
    "test_map_patches": 0.7,
}

#: The most worker processes the suite runs: the measured fastest count (#166,
#: 2026-10-18, 8-thread 4-core host; docs/DEVELOPMENT.md, "Heavy-run lock"). The
#: full suite took 270 s in one process, then 151, 117, 91, 92, 93 and 100 s on
#: 2, 3, 4, 5, 6 and 8 workers: past the 4 physical cores, each worker's
#: one-time fixtures and the shared cores cost more than the extra worker gains,
#: and 4 peaks lowest of the plateau (1,256 MB tree RSS against 1,639 MB at 8).
#: A different host keeps 4 until it is measured again.
PYTHON_MEASURED_WORKERS = 4


#: A test id the flaky step takes
#: (https://github.com/FieldmouseWorks/burrow/blob/main/docs/flaky-tests.md). A
#: test's unittest id is one; a fixture's failure (`setUpClass (test_x.Case)`)
#: names no test to run again, so it fails as before.
FLAKY_ID = re.compile(r"[A-Za-z0-9_][A-Za-z0-9_.:/@+=\-\[\]]{0,199}")


def available_cores():
    """The cores this process may run on, at least 1."""
    try:
        return max(1, len(os.sched_getaffinity(0)))
    except AttributeError:  # not Linux
        return max(1, os.cpu_count() or 1)


def worker_count(cores, measured=PYTHON_MEASURED_WORKERS):
    """Workers for `cores` cores: one per core, capped at the measurement."""
    return max(1, min(cores, measured))


def discover_modules(start):
    """The module names `unittest discover -s start` imports, in name order.

    Discovery's default walk: every `test*.py` file directly under `start`
    whose stem is an identifier, plus any package below it. Packages are
    refused: the suite has none, and splitting by module would need their
    `load_tests` handled.
    """
    start = Path(start)
    names = []
    for path in sorted(start.iterdir()):
        if path.is_dir() and (path / "__init__.py").is_file():
            raise ValueError(f"{path} is a test package; py_suite splits modules only")
        if path.is_file() and path.match(PATTERN) and path.stem.isidentifier():
            names.append(path.stem)
    return names


def schedule(names, seconds):
    """`names` longest first: those with measured `seconds` by them, then the rest by name."""
    return sorted(names, key=lambda name: (-seconds.get(name, 0.0), name))


def _import_failure(name):
    """A one-test suite whose test errors with `name`'s import traceback, as discover reports it."""
    message = f"Failed to import test module: {name}\n{traceback.format_exc()}"

    def test(self):
        raise ImportError(message)

    case = type("_FailedTest", (unittest.TestCase,), {name: test})
    return unittest.TestSuite([case(name)])


def _worker_setup(start, cwd):
    """A worker's import path, as `python3 -m unittest discover -s <start>` gives the tests.

    Discovery puts the start directory first; `-m` puts the cwd before the rest;
    this script's own tools/ directory is not on the tests' path.
    """
    os.chdir(cwd)
    rest = [entry for entry in sys.path if entry not in (TOOLS_DIR, start, cwd, "")]
    sys.path[:] = [start, cwd] + rest


def run_module(name):
    """Run one test module in this worker; return its counts and report text."""
    stream = _Lines()
    result = unittest.TextTestResult(stream, descriptions=True, verbosity=0)
    loader = unittest.TestLoader()
    try:
        suite = loader.loadTestsFromModule(importlib.import_module(name), pattern=PATTERN)
    except unittest.SkipTest as skip:
        suite = unittest.TestSuite([_skipped_module(name, str(skip))])
    except Exception:  # noqa: BLE001 - any import failure is that module's one error
        suite = _import_failure(name)
    started = time.monotonic()
    result.startTestRun()
    try:
        suite(result)
    finally:
        result.stopTestRun()
    seconds = time.monotonic() - started
    result.printErrors()
    return {
        "module": name,
        "pid": os.getpid(),
        "seconds": round(seconds, 3),
        "run": result.testsRun,
        "failures": len(result.failures),
        "errors": len(result.errors),
        "skipped": len(result.skipped),
        "expected_failures": len(result.expectedFailures),
        "unexpected_successes": len(result.unexpectedSuccesses),
        "report": stream.getvalue(),
        # Each failure's test, and what it counted as: the flaky step's to settle.
        "failed": [[test_id(test), "failures"] for test, _ in result.failures]
        + [[test_id(test), "errors"] for test, _ in result.errors],
    }


def test_id(test):
    """The id of the test a failure belongs to: a subtest's is its test's."""
    return (test.test_case if isinstance(test, unittest.case._SubTest) else test).id()


def run_again(name):
    """Run the test `name` (its id) once more in this worker: whether it passed. A skip, in
    its body, its setUp or a subtest, is no pass, and nor is an expected failure."""
    result = unittest.TestResult()
    unittest.TestLoader().loadTestsFromName(name)(result)
    return (result.testsRun > 0 and result.wasSuccessful() and not result.skipped
            and not result.expectedFailures and not result.unexpectedSuccesses)


def settle_flakes(failed, totals, workers, factory, start, cwd, stream):
    """burrow's flaky step: with FLAKY_EXPIRED and FLAKY_REPORT both set, each failed test runs
    once more, on a pool of its own, unless FLAKY_EXPIRED names it: its quarantine has run out.
    One that passes is flaky: it goes in the report and leaves `totals`, so it fails nothing. The
    report names the test alone, never its output, which can quote the cartridge. Without either,
    nothing changes: the step always sets both."""
    path, out = os.environ.get("FLAKY_EXPIRED"), os.environ.get("FLAKY_REPORT")
    if not path or not out:
        return
    expired = set(Path(path).read_text().split())
    counts = {}
    for name, kind in failed:
        counts.setdefault(name, {"failures": 0, "errors": 0})[kind] += 1
    again = [name for name in counts if name not in expired and FLAKY_ID.fullmatch(name)]
    passed = set()
    if again:
        with factory(min(workers, len(again)), start, cwd) as pool:
            futures = {pool.submit(run_again, name): name for name in again}
            for future in as_completed(futures):
                try:
                    if future.result():
                        passed.add(futures[future])
                except Exception:  # noqa: BLE001 - a try that can't run didn't pass
                    pass
    for name in counts:
        if name in expired:
            stream.write(f"py_suite: {name}'s quarantine has run out, so it had no second try\n")
        if name not in passed:
            continue
        for kind, n in counts[name].items():
            totals[kind] -= n
        with open(out, "a") as report:
            report.write(json.dumps({"test": name}) + "\n")
        stream.write(f"py_suite: {name} failed, then passed when it ran again: its failures above fail nothing\n")


class _Lines(io.StringIO):
    """A text buffer with the `writeln` unittest's text result writes through."""

    def writeln(self, text=""):
        self.write(text + "\n")


def _skipped_module(name, reason):
    """A one-test suite skipped with `reason`, as discover reports a module raising SkipTest."""

    @unittest.skip(reason)
    def test(self):
        pass

    return type("ModuleSkipped", (unittest.TestCase,), {name: test})(name)


def status_line(totals):
    """unittest's closing line for `totals`: `OK` or `FAILED`, with its parenthetical."""
    infos = []
    failed = totals["failures"] or totals["errors"] or totals["unexpected_successes"]
    if totals["failures"]:
        infos.append(f"failures={totals['failures']}")
    if totals["errors"]:
        infos.append(f"errors={totals['errors']}")
    if totals["skipped"]:
        infos.append(f"skipped={totals['skipped']}")
    if totals["expected_failures"]:
        infos.append(f"expected failures={totals['expected_failures']}")
    if totals["unexpected_successes"]:
        infos.append(f"unexpected successes={totals['unexpected_successes']}")
    word = "FAILED" if failed else "OK"
    return f"{word} ({', '.join(infos)})" if infos else word


def run_suite(start="tests", excluded=(), workers=None, stream=None):
    """Run every discovered module of `start` not in `excluded`; return 0 when all passed.

    `stream` receives the report (default stderr, where unittest writes).
    """
    stream = stream or sys.stderr
    start = str(Path(start).resolve())
    cwd = os.getcwd()
    names = schedule([name for name in discover_modules(start) if name not in excluded],
                     SCHEDULE_SECONDS)
    workers = workers or worker_count(available_cores())
    factory = _spawn_pool
    totals = dict.fromkeys(("run", "failures", "errors", "skipped", "expected_failures",
                            "unexpected_successes"), 0)
    reports, lost, failed = [], [], []
    started = time.monotonic()
    print(f"py_suite: {len(names)} modules on {workers} worker processes", file=stream, flush=True)
    with factory(workers, start, cwd) as pool:
        futures = {pool.submit(run_module, name): name for name in names}
        for future in as_completed(futures):
            name = futures[future]
            try:
                record = future.result()
            except BrokenProcessPool:
                lost.append(name)
                continue
            for key in totals:
                totals[key] += record[key]
            failed.extend(record["failed"])
            if record["report"].strip():
                reports.append(record["report"])
            print(f"py_suite: {name} {record['run']} tests {record['seconds']:.1f}s "
                  f"pid {record['pid']}", file=stream, flush=True)
    for report in reports:
        stream.write(report)
    settle_flakes(failed, totals, workers, factory, start, cwd, stream)
    if lost:
        totals["errors"] += len(lost)
        stream.write("=" * 70 + "\n")
        stream.write(f"ERROR: a worker process died; {len(lost)} module(s) did not finish: "
                     f"{', '.join(sorted(lost))}\n")
    stream.write("-" * 70 + "\n")
    stream.write(f"Ran {totals['run']} tests in {time.monotonic() - started:.3f}s\n\n")
    stream.write(status_line(totals) + "\n")
    stream.flush()
    failed = totals["failures"] or totals["errors"] or totals["unexpected_successes"]
    return 1 if failed else 0


def _spawn_pool(workers, start, cwd):
    """The worker pool: fresh interpreters, each set up as discovery would."""
    return ProcessPoolExecutor(max_workers=workers, mp_context=get_context("spawn"),
                               initializer=_worker_setup, initargs=(start, cwd))


def prepare_helpers():
    """Each Rust helper a module runs, by its override variable: provisioned
    together, before any worker starts, under the build reservation."""
    try:
        from tools import float_guard, godot, memory_policy, native_verifier, rust_helper
    except ModuleNotFoundError:
        import float_guard, godot, memory_policy, native_verifier, rust_helper
    return rust_helper.provision(Path(TOOLS_DIR).parent, (
        native_verifier.HELPER, memory_policy.HELPER, float_guard.HELPER, godot.EXIT_LEAKS))


def main(argv=None):
    """`python3 tools/py_suite.py [--fast] [--jobs N] [--start DIR]`, run from the root."""
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--fast", action="store_true",
                        help="leave out SLOW_PYTHON_MODULES (the fast tier)")
    parser.add_argument("--jobs", type=int, help="worker processes (default: "
                        f"cores, at most {PYTHON_MEASURED_WORKERS})")
    parser.add_argument("--start", default="tests", help="the test directory (default tests)")
    args = parser.parse_args(argv)
    try:
        binaries = prepare_helpers()
    except (OSError, ValueError) as error:
        print(f"Python suite prerequisite failed: {error}", file=sys.stderr)
        return 1
    # One attested artifact per helper for this frozen suite, including spawned
    # workers. Leave the caller's environment intact when main() runs in-process.
    previous = {key: os.environ.get(key) for key in binaries}
    os.environ.update({key: str(binary) for key, binary in binaries.items()})
    try:
        excluded = SLOW_PYTHON_MODULES if args.fast else ()
        return run_suite(args.start, excluded, workers=args.jobs)
    finally:
        for key, value in previous.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value


if __name__ == "__main__":
    sys.exit(main())
