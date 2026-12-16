"""Process-level assertions for the Python entry points to psiv-native-verify."""

import ast
import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from unittest import mock

from tools import native_verifier


ROOT = native_verifier.ROOT
OVERRIDE = native_verifier.HELPER.override


def verifier_inputs():
    """Independent expected bytes for the verifier identity protocol."""
    manifest = ROOT / "rust/psiv-native-verify/build-inputs.txt"
    names = manifest.read_text(encoding="utf-8").splitlines()
    if names != sorted(set(names)) or manifest.relative_to(ROOT).as_posix() not in names:
        raise AssertionError("verifier input manifest must be sorted, unique and include itself")
    return {name: hashlib.sha256((ROOT / name).read_bytes()).hexdigest() for name in names}


def godot_slot(test):
    """Hold a godot-class slot of the heavy lock for a case that starts a real
    Godot (a context manager). Under the gate's exclusive hold, or a godot
    holder, it takes nothing new; under a holder of another class (the Python
    suite run as `heavy_lock.py run --class python`), which reserved no slot,
    the case is skipped rather than run unaccounted."""
    from tools.heavy_lock import EXCLUSIVE, GODOT, HELD_CLASS_ENV, HELD_ENV, hold_heavy_lock
    held = os.environ.get(HELD_CLASS_ENV) if os.environ.get(HELD_ENV) else None
    if held not in (None, EXCLUSIVE, GODOT):
        test.skipTest(f"a real Godot needs a godot slot, and this {held}-class hold has none; "
                      "the gate (exclusive) runs it")
    return hold_heavy_lock(lock_class=GODOT)


def pinned_godot(test):
    """Use the public command to find a pinned local engine for live checks."""
    result = subprocess.run([sys.executable, str(ROOT / "tools/godot.py")],
                            capture_output=True, text=True, timeout=60, cwd=ROOT)
    if result.returncode:
        if os.environ.get("PSIV_GODOT"):
            test.fail(result.stderr)
        test.skipTest(f"no pinned Godot: {result.stderr.strip()}")
    binary = Path(result.stdout.strip())
    test.assertTrue(binary.is_absolute() and binary.is_file(), result.stdout)
    return binary


class LauncherChecks:
    """Subclasses supply the public script, command prefix, and sample arguments."""

    def setUp(self):
        super().setUp()
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.work = Path(scratch.name).resolve()
        self.launcher = ROOT / "tools" / self.script
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("PSIV_")}
        self.env.update(PATH="", PYTHONPATH="", PSIV_NATIVE_VERIFY_BINARY=sys.executable,
                        PSIV_SAVE_DIR=str(self.work / "saves"),
                        PSIV_SETTINGS=str(self.work / "settings.json"))

    def invoke(self, *args):
        process = subprocess.Popen(
            [sys.executable, str(self.launcher), *args], cwd=self.work, env=self.env,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        with process:
            try:
                stdout, stderr = process.communicate(timeout=30)
            except subprocess.TimeoutExpired:
                process.kill()
                process.communicate()
                raise
            return process.pid, process.returncode, stdout, stderr

    def test_direct_command_preserves_arguments_environment_exit_status_and_working_directory(self):
        # The override is this interpreter. Its first argument must name
        # this file in the caller's working directory, even for an absolute
        # launcher invoked while another checkout is on PYTHONPATH.
        (self.work / self.command[0]).write_text(
            "import json, os, sys\n"
            "print(json.dumps([os.getpid(), sys.argv, os.getcwd(), "
            "os.getenv('PSIV_GATE_BINARY'), os.getenv('PSIV_SETTINGS')]))\n"
            "sys.exit(int(os.environ['STATUS']))\n")
        foreign = self.work / "tools"
        foreign.mkdir()
        (foreign / "__init__.py").write_text("raise AssertionError('foreign tools')\n")
        for status, gate, pythonpath in [(0, None, ""), (1, "custom-gate", str(self.work)),
                                         (2, None, str(self.work)), (143, None, "")]:
            with self.subTest(status=status):
                self.env.update(STATUS=str(status), PYTHONPATH=pythonpath)
                self.env.pop("PSIV_GATE_BINARY", None)
                if gate:
                    self.env["PSIV_GATE_BINARY"] = gate
                pid, code, stdout, stderr = self.invoke(*self.samples)
                self.assertEqual(code, status, stderr)
                child, argv, cwd, forwarded_gate, settings = json.loads(stdout)
                if os.name == "posix":
                    self.assertEqual(child, pid)
                self.assertEqual(argv, [*self.command, "--root", str(ROOT), *self.samples])
                self.assertEqual(Path(cwd), self.work)
                self.assertEqual(forwarded_gate, gate)
                self.assertEqual(settings, self.env["PSIV_SETTINGS"])

    def test_explicit_root_is_forwarded_exactly_once_and_stays_relative_to_the_caller(self):
        (self.work / self.command[0]).write_text(
            "import json, os, sys\nprint(json.dumps([os.getcwd(), sys.argv]))\n")
        for root_args in (("--root", "alternate checkout"), ("--root=alternate checkout",)):
            with self.subTest(root_args=root_args):
                _, code, stdout, stderr = self.invoke(*self.samples, *root_args)
                self.assertEqual(code, 0, stderr)
                cwd, args = json.loads(stdout)
                self.assertEqual(Path(cwd), self.work)
                self.assertEqual(args, [*self.command, *self.samples, *root_args])

    def test_invalid_override_never_falls_back_to_cargo_or_a_workspace_executable(self):
        for value in ("", "  ", str(self.work), str(self.work / "missing")):
            with self.subTest(value=value):
                self.env[OVERRIDE] = value
                _, code, stdout, stderr = self.invoke("--help")
                self.assertEqual(code, 2, (stdout, stderr))
                self.assertIn(OVERRIDE, stderr)
                self.assertNotIn("Traceback", stderr)

    def test_build_and_exec_errors_are_refusals(self):
        for failure in ("prepare", "exec"):
            with self.subTest(failure=failure), mock.patch.dict(os.environ, {}, clear=True), \
                    mock.patch.object(native_verifier, "prepare", return_value=Path(sys.executable)) as prepare, \
                    mock.patch("os.execv", side_effect=OSError("cannot execute")) as execute, \
                    contextlib.redirect_stderr(io.StringIO()) as errors:
                if failure == "prepare":
                    prepare.side_effect = ValueError("unavailable build")
                self.assertEqual(self.entry(list(self.samples)), 2)
                self.assertEqual(execute.call_count, int(failure == "exec"))
                self.assertIn("cannot execute" if failure == "exec" else "unavailable build",
                              errors.getvalue())

    def test_real_verifier_help_and_usage_error_without_cargo_or_pythonpath(self):
        self.env[OVERRIDE] = str(native_verifier.prepare().absolute())
        _, code, stdout, stderr = self.invoke("--help")
        self.assertEqual(code, 0, stderr)
        self.assertIn("psiv-native-verify " + self.command[0], stdout)
        _, code, stdout, stderr = self.invoke("--definitely-invalid-flag")
        self.assertEqual(code, 2, (stdout, stderr))
        self.assertIn("--definitely-invalid-flag", stderr)

    def test_the_launcher_contains_no_retired_driver(self):
        source = self.launcher.read_text(encoding="utf-8")
        tree = ast.parse(source)
        definitions = {node.name for node in ast.walk(tree)
                       if isinstance(node, (ast.ClassDef, ast.FunctionDef))}
        self.assertFalse(definitions & self.retired)
        self.assertTrue(any(isinstance(node, ast.Call) and
                            isinstance(node.func, ast.Attribute) and
                            node.func.attr == "launch" for node in ast.walk(tree)))
