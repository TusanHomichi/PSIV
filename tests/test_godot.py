"""Launcher shell checks. The Rust godot suite runs the engine."""
import shutil
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


class LauncherShell(unittest.TestCase):
    def test_the_shell_launchers_pass_shellcheck(self):
        if shutil.which("shellcheck") is None:
            self.skipTest("shellcheck is not installed")
        for launcher in ("godot/run.sh",):
            with self.subTest(launcher=launcher):
                proc = subprocess.run(["shellcheck", str(ROOT / launcher)],
                                      capture_output=True, text=True)
                self.assertEqual(proc.returncode, 0, proc.stdout)


if __name__ == "__main__":
    unittest.main()
