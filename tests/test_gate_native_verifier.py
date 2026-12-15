"""Both default gates resolve every Rust helper through `psiv-gate helpers`
once before Python workers start. Fully packaged overrides need no subprocess."""
import contextlib
import io
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from tools import gate_binary, native_verifier, py_suite
from tools.py_suite import SLOW_PYTHON_MODULES

_INVENTORY = json.loads((native_verifier.ROOT / "rust/psiv-gate/commands.json").read_text())
GATE_COMMANDS = [_INVENTORY["commands"][key] for key in _INVENTORY["full"]]
FAST_COMMANDS = [_INVENTORY["commands"][key] for key in _INVENTORY["fast"]]

HELPER_NAMES = ("psiv-native-verify", "psiv-scene-loads", "psiv-oracle")

#: Each helper the suite's modules run, by binary: the variable its workers read.
HELPERS = {"psiv-native-verify": "PSIV_NATIVE_VERIFY_BINARY",
           "psiv-scene-loads": "PSIV_SCENE_LOADS_BINARY",
           "psiv-oracle": "PSIV_ORACLE_BINARY"}

TRACKED_ENV = (gate_binary.GATE_BINARY_ENV, *HELPERS.values())
ROOT = native_verifier.ROOT


def suite_commands():
    """Each default gate tier's Python suite, as `py_suite.main`'s argv."""
    for commands in (FAST_COMMANDS, GATE_COMMANDS):
        command = next(c for c in commands if "tools/py_suite.py" in c)
        yield command, ["--fast"] if command.endswith("--fast") else []


def _write_executable(path):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    path.chmod(0o755)
    return path


@contextlib.contextmanager
def _environment(values=None):
    with patch.dict(os.environ, {}, clear=False):
        for key in TRACKED_ENV:
            os.environ.pop(key, None)
        os.environ.update(values or {})
        yield


def _completed(stdout="", returncode=0, stderr=""):
    return SimpleNamespace(returncode=returncode, stdout=stdout, stderr=stderr)


def _gate_command(gate):
    return [os.fspath(gate), "helpers", "--root", os.fspath(ROOT), *HELPER_NAMES]


def _tracked_environment():
    return {key: os.environ.get(key) for key in TRACKED_ENV}


def _excluded(args, kwargs):
    return args[1] if len(args) > 1 else kwargs.get("excluded")


class SuiteHelperPrerequisite(unittest.TestCase):
    def assert_caller_environment(self, expected):
        self.assertEqual(_tracked_environment(),
                         {key: expected.get(key) for key in TRACKED_ENV})

    def test_both_gate_suites_resolve_helpers_once_through_gate_before_workers(self):
        for command, argv in suite_commands():
            with self.subTest(command=command), tempfile.TemporaryDirectory() as tmp, \
                    _environment():
                base = Path(tmp).resolve() / "helper paths with spaces"
                gate = _write_executable(base / "psiv-gate executable")
                helpers = {
                    HELPERS[name]: os.fspath(_write_executable(base / f"{name} executable"))
                    for name in HELPER_NAMES
                }
                commands, events, seen = [], [], {}

                def fake_run(call, *args, **kwargs):
                    commands.append(list(call))
                    events.append("gate")
                    return _completed(json.dumps(helpers) + "\n")

                def suite(*args, **kwargs):
                    events.append("suite")
                    seen.update(_tracked_environment())
                    self.assertEqual(_excluded(args, kwargs),
                                     SLOW_PYTHON_MODULES if argv else ())
                    return 0

                with patch.object(gate_binary, "gate_binary", return_value=gate) as bootstrap, \
                        patch.object(gate_binary, "run_gate_command", side_effect=fake_run), \
                        patch.object(py_suite, "run_suite", side_effect=suite) as workers:
                    self.assertEqual(py_suite.main(argv), 0)
                    bootstrap.assert_called_once_with()
                    workers.assert_called_once()
                self.assertEqual(events, ["gate", "suite"])
                self.assertEqual(commands, [_gate_command(gate)])
                self.assertEqual(seen, {gate_binary.GATE_BINARY_ENV: os.fspath(gate), **helpers})
                self.assert_caller_environment({})

    def test_supplied_helpers_need_no_subprocess_and_the_callers_values_come_back(self):
        for command, argv in suite_commands():
            with self.subTest(command=command), tempfile.TemporaryDirectory() as tmp:
                base = Path(tmp).resolve() / "packaged paths with spaces"
                supplied = {
                    gate_binary.GATE_BINARY_ENV:
                        os.fspath(_write_executable(base / "psiv-gate executable")),
                    **{HELPERS[name]: os.fspath(_write_executable(base / f"{name} executable"))
                       for name in HELPER_NAMES},
                }
                seen = {}

                def suite(*args, **kwargs):
                    seen.update(_tracked_environment())
                    self.assertEqual(_excluded(args, kwargs),
                                     SLOW_PYTHON_MODULES if argv else ())
                    return 0

                with _environment(supplied), \
                        patch.object(gate_binary, "gate_binary",
                                     wraps=gate_binary.gate_binary) as bootstrap, \
                        patch.object(gate_binary, "run_gate_command",
                              side_effect=AssertionError("must not run a subprocess")) as run, \
                        patch.object(py_suite, "run_suite", side_effect=suite) as workers:
                    self.assertEqual(py_suite.main(argv), 0)
                    bootstrap.assert_called_once_with()
                    run.assert_not_called()
                    workers.assert_called_once()
                    self.assertEqual(_tracked_environment(), supplied)
                self.assertEqual(seen, supplied)

    def test_missing_gate_fails_before_workers_even_with_supplied_helpers(self):
        for argv in ([], ["--fast"]):
            for with_helpers in (False, True):
                with self.subTest(argv=argv, with_helpers=with_helpers), \
                        tempfile.TemporaryDirectory() as tmp:
                    base = Path(tmp).resolve() / "gate paths with spaces"
                    missing_gate = os.fspath(base / "absent gate")
                    values = {
                        gate_binary.GATE_BINARY_ENV: missing_gate,
                        HELPERS[HELPER_NAMES[0]]:
                            os.fspath(_write_executable(base / "caller native verifier")),
                    }
                    if with_helpers:
                        for name in HELPER_NAMES[1:]:
                            values[HELPERS[name]] = os.fspath(
                                _write_executable(base / f"caller {name}"))
                    with _environment(values), \
                            patch.object(gate_binary, "gate_binary",
                                         wraps=gate_binary.gate_binary) as bootstrap, \
                            patch.object(gate_binary, "run_gate_command",
                                  side_effect=AssertionError("must not run a subprocess")) as run, \
                            patch.object(py_suite, "run_suite") as workers, \
                            patch("sys.stderr", new_callable=io.StringIO) as error:
                        self.assertEqual(py_suite.main(argv), 1)
                        bootstrap.assert_called_once_with()
                        run.assert_not_called()
                        workers.assert_not_called()
                        self.assertIn("prerequisite failed", error.getvalue())
                        self.assertIn(missing_gate, error.getvalue())
                        self.assert_caller_environment(values)

    def test_missing_supplied_helper_path_fails_before_workers_and_restores_environment(self):
        for argv in ([], ["--fast"]):
            with self.subTest(argv=argv), tempfile.TemporaryDirectory() as tmp:
                base = Path(tmp).resolve() / "packaged helper paths with spaces"
                missing = os.fspath(base / "missing psiv-native-verify")
                supplied = {
                    gate_binary.GATE_BINARY_ENV:
                        os.fspath(_write_executable(base / "psiv-gate executable")),
                    HELPERS[HELPER_NAMES[0]]: missing,
                    HELPERS[HELPER_NAMES[1]]:
                        os.fspath(_write_executable(base / "psiv-scene-loads executable")),
                    HELPERS[HELPER_NAMES[2]]:
                        os.fspath(_write_executable(base / "psiv-oracle executable")),
                }
                with _environment(supplied), \
                        patch.object(gate_binary, "gate_binary",
                                     wraps=gate_binary.gate_binary) as bootstrap, \
                        patch.object(gate_binary, "run_gate_command",
                              side_effect=AssertionError("must not run a subprocess")) as run, \
                        patch.object(py_suite, "run_suite") as workers, \
                        patch("sys.stderr", new_callable=io.StringIO) as error:
                    self.assertEqual(py_suite.main(argv), 1)
                    bootstrap.assert_called_once_with()
                    run.assert_not_called()
                    workers.assert_not_called()
                    self.assertIn("prerequisite failed", error.getvalue())
                    self.assert_caller_environment(supplied)

    def test_failed_gate_helpers_fails_before_workers_and_reports_stderr(self):
        diagnostic = "psiv-gate helpers: build failed in a spaced path"
        for argv in ([], ["--fast"]):
            with self.subTest(argv=argv), tempfile.TemporaryDirectory() as tmp:
                base = Path(tmp).resolve() / "gate paths with spaces"
                gate = _write_executable(base / "psiv-gate executable")
                supplied = {
                    HELPERS[HELPER_NAMES[2]]:
                        os.fspath(_write_executable(base / "caller oracle executable")),
                }
                commands = []

                def failed_gate(call, *args, **kwargs):
                    commands.append(list(call))
                    return _completed(returncode=3, stderr=diagnostic + "\n")

                with _environment(supplied), \
                        patch.object(gate_binary, "gate_binary", return_value=gate) as bootstrap, \
                        patch.object(gate_binary, "run_gate_command", side_effect=failed_gate), \
                        patch.object(py_suite, "run_suite") as workers, \
                        patch("sys.stderr", new_callable=io.StringIO) as error:
                    self.assertEqual(py_suite.main(argv), 1)
                    bootstrap.assert_called_once_with()
                    workers.assert_not_called()
                    self.assertIn("prerequisite failed", error.getvalue())
                    self.assertIn(diagnostic, error.getvalue())
                    self.assertEqual(commands, [_gate_command(gate)])
                    self.assert_caller_environment(supplied)

    def test_invalid_gate_helper_answers_fail_before_workers_and_restore_environment(self):
        for argv in ([], ["--fast"]):
            with self.subTest(argv=argv), tempfile.TemporaryDirectory() as tmp:
                base = Path(tmp).resolve() / "helper outputs with spaces"
                gate = _write_executable(base / "psiv-gate executable")
                executables = {
                    HELPERS[name]: os.fspath(_write_executable(base / f"{name} executable"))
                    for name in HELPER_NAMES
                }
                native = HELPERS[HELPER_NAMES[0]]
                oracle = HELPERS[HELPER_NAMES[2]]
                directory = base / "a directory"
                directory.mkdir()
                non_executable = base / "not executable"
                non_executable.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
                non_executable.chmod(0o644)
                missing = os.fspath(base / "missing helper")
                relative = os.path.relpath(executables[native])

                def with_value(key, value):
                    answer = dict(executables)
                    answer[key] = value
                    return json.dumps(answer)

                missing_key = dict(executables)
                missing_key.pop(oracle)
                extra_key = dict(executables, PSIV_EXTRA_BINARY=executables[native])
                wrong_key = dict(executables)
                wrong_key.pop(oracle)
                wrong_key["PSIV_ORACLE"] = executables[oracle]
                cases = [
                    ("empty stdout", ""),
                    ("malformed JSON", "{"),
                    ("JSON array", json.dumps([executables[native]])),
                    ("JSON null", json.dumps(None)),
                    ("empty object", json.dumps({})),
                    ("missing key", json.dumps(missing_key)),
                    ("extra key", json.dumps(extra_key)),
                    ("duplicate key", json.dumps(executables)[:-1]
                     + f', "{oracle}": {json.dumps(executables[oracle])}}}'),
                    ("wrong key", json.dumps(wrong_key)),
                    ("empty string value", with_value(oracle, "")),
                    ("whitespace value", with_value(oracle, "   ")),
                    ("non-string value", with_value(oracle, None)),
                    ("array value", with_value(oracle, [executables[oracle]])),
                    ("relative executable", with_value(native, relative)),
                    ("missing absolute path", with_value(oracle, missing)),
                    ("directory path", with_value(oracle, os.fspath(directory))),
                    ("non-executable file", with_value(oracle, os.fspath(non_executable))),
                ]
                preexisting = {
                    gate_binary.GATE_BINARY_ENV:
                        os.fspath(_write_executable(base / "caller gate executable")),
                    HELPERS[HELPER_NAMES[2]]: executables[oracle],
                }
                for label, stdout in cases:
                    with self.subTest(argv=argv, case=label), _environment(preexisting):
                        commands = []

                        def fake_run(call, *args, **kwargs):
                            commands.append(list(call))
                            return _completed(stdout)

                        with patch.object(gate_binary, "gate_binary",
                                          return_value=gate) as bootstrap, \
                                patch.object(gate_binary, "run_gate_command", side_effect=fake_run), \
                                patch.object(py_suite, "run_suite") as workers, \
                                patch("sys.stderr", new_callable=io.StringIO) as error:
                            self.assertEqual(py_suite.main(argv), 1)
                            bootstrap.assert_called_once_with()
                            workers.assert_not_called()
                            self.assertIn("prerequisite failed", error.getvalue())
                            self.assertEqual(commands, [_gate_command(gate)])
                            self.assert_caller_environment(preexisting)
