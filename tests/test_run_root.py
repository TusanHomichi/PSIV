"""Contract tests for the development launcher and its isolated projects.

The native verifier owns preparation, project snapshots and cleanup. Exercise
the launcher boundary here. The Rust godot suite checks the launcher call
sites and which extension the live process maps.
"""
import contextlib
import io
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools import godot, native_verifier

ROOT = Path(__file__).resolve().parents[1]


class LauncherBoundary(unittest.TestCase):
    def test_cli_prepare_and_run_provision_without_unreserved_cargo_in_narrow_lock(self):
        for args in (["prepare"], ["run", "--dir", "existing", "--replace", "--", "--headless"]):
            with self.subTest(args=args), mock.patch.dict(
                    os.environ, {"PSIV_NATIVE_VERIFY_BINARY": sys.executable}, clear=True), \
                    mock.patch("tools.gate_binary.run_gate_command", side_effect=AssertionError("unexpected provisioning")), \
                    mock.patch("tools.gate_binary.gate_binary", side_effect=AssertionError("unexpected bootstrap")), \
                    mock.patch("os.execv", side_effect=SystemExit(0)) as handoff:
                with self.assertRaises(SystemExit) as exit_code:
                    godot.main(args)
                self.assertEqual(exit_code.exception.code, 0)
                handoff.assert_called_once_with(
                    sys.executable, [sys.executable, "godot", "--root", str(ROOT), *args])

            failure = subprocess.CompletedProcess([], 2, "", "missing or stale: cannot reserve build")
            with self.subTest(blocked=args), mock.patch.dict(os.environ, {}, clear=True), \
                    mock.patch("tools.gate_binary.gate_binary", return_value=Path(sys.executable)), \
                    mock.patch("tools.gate_binary.run_gate_command", return_value=failure) as resolve, \
                    mock.patch("os.execv") as launch, contextlib.redirect_stderr(io.StringIO()) as err:
                self.assertEqual(godot.main(args), 2)
                self.assertIn("missing or stale", err.getvalue())
                self.assertEqual(resolve.call_count, 1)
                self.assertEqual(resolve.call_args.args[0],
                                 [sys.executable, "helpers", "--root", str(ROOT), "psiv-native-verify"])
                launch.assert_not_called()


class CLI(unittest.TestCase):
    """Black-box subprocess CLI tests for `python3 tools/godot.py run`."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="run-root-cli-")
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name).resolve()
        self.env = {**os.environ, "PYTHONPATH": str(ROOT),
                    "PSIV_SAVE_DIR": str(self.dir / "saves"), "PSIV_SETTINGS": str(self.dir / "settings.json")}

    def test_a_missing_godot_leaves_no_run_root(self):
        env = {**self.env, "PSIV_GODOT": str(self.dir / "no-godot")}
        root = self.dir / "cli"
        result = subprocess.run([sys.executable, str(ROOT / "tools/godot.py"), "run",
                                 "--dir", str(root)], capture_output=True, text=True,
                                env=env, cwd=ROOT)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no-godot", result.stderr)
        self.assertFalse(root.exists())

    def test_the_command_line_runs_from_and_replaces_its_own_run_root(self):
        """`run` makes a run root, keeps it only with `--keep`, takes over the
        one it made with `--replace`, and removes a one-shot root when the
        game exits. A stub stands in for Godot: the run root is the subject
        here. The Rust live cases exercise the real engine."""
        library = self.dir / "libpsiv_godot.so"
        library.write_bytes(b"synthetic-extension")
        pinned = (ROOT / ".godot-version").read_text().strip()
        stub = self.dir / "godot-stub"
        stub.write_text(f'#!/bin/sh\necho "{pinned}.stable.official.test"\n')
        stub.chmod(0o755)
        env = {**self.env, "PSIV_GODOT": str(stub)}
        root = self.dir / "cli"
        keep = [sys.executable, str(ROOT / "tools/godot.py"), "run", "--dir", str(root), "--keep", "--library", str(library)]
        first = subprocess.run([*keep, "--", "--version"], capture_output=True, text=True,
                               env=env, cwd=ROOT)
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertIn(f"run root {root}", first.stderr)
        self.assertTrue((root / "godot/project.godot").is_file())
        self.assertTrue((root / "godot/.godot/extension_list.cfg").is_file())
        replaced = subprocess.run([*keep, "--replace", "--", "--version"], capture_output=True,
                                  text=True, env=env, cwd=ROOT)
        self.assertEqual(replaced.returncode, 0, replaced.stderr)
        self.assertTrue((root / "godot/project.godot").is_file())
        self.assertEqual((root / "rust/target/debug/libpsiv_godot.so").read_bytes(), library.read_bytes())
        gone = self.dir / "gone"
        one_shot = [sys.executable, str(ROOT / "tools/godot.py"), "run", "--dir", str(gone),
                    "--library", str(library), "--", "--version"]
        removed = subprocess.run(one_shot, capture_output=True, text=True, env=env, cwd=ROOT)
        self.assertEqual(removed.returncode, 0, removed.stderr)
        self.assertFalse(gone.exists())


if __name__ == "__main__":
    unittest.main()
