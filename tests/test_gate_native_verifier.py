"""Both default gates provision every Rust helper before Python workers start:
one Cargo run into the helpers' own target, never the workspace target the
gate's Rust lane holds Cargo's lock on."""
import contextlib
import io
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from tools import memory_policy, native_verifier, py_suite, rust_helper
from tools.gate import FAST_COMMANDS, GATE_COMMANDS
from tools.py_suite import SLOW_PYTHON_MODULES

#: Each helper the suite's modules run, by package: the variable its workers read.
HELPERS = {"psiv-native-verify": "PSIV_NATIVE_VERIFY_BINARY",
           "psiv-memory-verdict": "PSIV_MEMORY_VERDICT_BINARY",
           "psiv-check": "PSIV_CHECK_BINARY",
           "psiv-exit-leaks": "PSIV_EXIT_LEAKS_BINARY",
           "psiv-scene-loads": "PSIV_SCENE_LOADS_BINARY"}


class FakeCargo:
    """`subprocess.run` for Cargo and what it builds: a build writes each `-p`
    package's executable under its `--target-dir` and reports it, and a built
    helper with a handshake answers with the checkout's current inputs."""

    def __init__(self):
        root = native_verifier.ROOT
        self.identity = {"psiv-native-verify": rust_helper.source_inputs(root, native_verifier.INPUTS),
                         "psiv-memory-verdict": rust_helper.source_inputs(root, memory_policy.BUILD_INPUTS)}
        self.commands = []

    def __call__(self, command, **kwargs):
        self.commands.append(command)
        if command[0] != "cargo":
            return SimpleNamespace(returncode=0, stderr="",
                                   stdout=json.dumps(self.identity[Path(command[0]).name]))
        target = Path(command[command.index("--target-dir") + 1])
        reports = []
        for package in (command[i + 1] for i, word in enumerate(command) if word == "-p"):
            binary = "psiv-scene-loads" if package == "psiv-compare" else package
            executable = target / "debug" / binary
            executable.parent.mkdir(parents=True, exist_ok=True)
            executable.touch()
            reports.append(json.dumps({"reason": "compiler-artifact", "target": {"name": binary},
                                       "executable": str(executable)}))
        return SimpleNamespace(returncode=0, stderr="", stdout="\n".join(reports))

    def builds(self):
        return [command for command in self.commands if command[:2] == ["cargo", "build"]]


def suite_commands():
    """Each default gate tier's Python suite, as `py_suite.main`'s argv."""
    for commands in (FAST_COMMANDS, GATE_COMMANDS):
        command = next(c for c in commands if "tools/py_suite.py" in c)
        yield command, ["--fast"] if command.endswith("--fast") else []


class SuiteHelperPrerequisite(unittest.TestCase):
    def test_both_gate_suites_build_every_helper_once_in_its_own_target(self):
        for command, argv in suite_commands():
            with self.subTest(command=command), tempfile.TemporaryDirectory() as tmp:
                workspace = Path(tmp).resolve() / "target"
                cargo, holds, seen = FakeCargo(), [], {}

                def hold(*args, **kwargs):
                    holds.append(kwargs["lock_class"])
                    return contextlib.nullcontext()

                def suite(*args, **kwargs):
                    seen.update({variable: os.environ.get(variable) for variable in HELPERS.values()})
                    self.assertEqual(args[1], SLOW_PYTHON_MODULES if argv else ())
                    return 0

                with patch.dict(os.environ, {"CARGO_TARGET_DIR": str(workspace)}), \
                        patch("subprocess.run", side_effect=cargo), \
                        patch("tools.heavy_lock.heavy_lock_path", return_value=Path(tmp) / "lock"), \
                        patch("tools.heavy_lock.hold_heavy_lock", side_effect=hold), \
                        patch.object(py_suite, "run_suite", side_effect=suite):
                    for variable in HELPERS.values():
                        os.environ.pop(variable, None)
                    self.assertEqual(py_suite.main(argv), 0)
                    # The caller's environment is as it was.
                    self.assertEqual([v for v in HELPERS.values() if v in os.environ], [])
                builds = cargo.builds()
                self.assertEqual(len(builds), 1, cargo.commands)
                build = builds[0]
                self.assertEqual(sorted(build[i + 1] for i, word in enumerate(build) if word == "-p"),
                                 sorted("psiv-compare" if b == "psiv-scene-loads" else b for b in HELPERS))
                self.assertIn("--locked", build)
                self.assertEqual(Path(build[build.index("--target-dir") + 1]), workspace / "rust-helpers")
                self.assertEqual(holds, ["build"])
                self.assertEqual(seen, {variable: str(workspace / "rust-helpers/debug" / package)
                                        for package, variable in HELPERS.items()})

    def test_supplied_helpers_need_no_cargo_and_the_callers_values_come_back(self):
        supplied = {variable: f"/supplied/{package}" for package, variable in HELPERS.items()}
        for command, argv in suite_commands():
            seen = {}

            def suite(*args, **kwargs):
                seen.update({variable: os.environ.get(variable) for variable in HELPERS.values()})
                return 0

            with self.subTest(command=command), patch.dict(os.environ, supplied), \
                    patch("subprocess.run", side_effect=AssertionError("cargo")), \
                    patch.object(py_suite, "run_suite", side_effect=suite):
                self.assertEqual(py_suite.main(argv), 0)
                self.assertEqual({v: os.environ.get(v) for v in HELPERS.values()}, supplied)
            self.assertEqual(seen, supplied)

    def test_failed_prerequisite_fails_before_creating_workers(self):
        failed = SimpleNamespace(returncode=101, stdout="", stderr="build failed")
        for argv in ([], ["--fast"]):
            with self.subTest(argv=argv), tempfile.TemporaryDirectory() as tmp, \
                    patch.dict(os.environ, {"CARGO_TARGET_DIR": tmp}), \
                    patch("subprocess.run", return_value=failed), \
                    patch("tools.heavy_lock.heavy_lock_path", return_value=Path(tmp) / "lock"), \
                    patch("tools.heavy_lock.hold_heavy_lock", return_value=contextlib.nullcontext()), \
                    patch.object(py_suite, "run_suite") as suite, \
                    patch("sys.stderr", new_callable=io.StringIO) as output:
                for variable in HELPERS.values():
                    os.environ.pop(variable, None)
                self.assertEqual(py_suite.main(argv), 1)
                suite.assert_not_called()
                self.assertIn("prerequisite failed: cannot build", output.getvalue())
                self.assertIn("build failed", output.getvalue())
