"""Thin `tools/local_inputs.py` forwarder and fail-closed stdin controls.

    PYTHONPATH=. python3 -m unittest tests.test_gate_local_inputs -v

Exercises the interactive file forwarder (`PSIV_GATE_BINARY` or sibling
`tools/gate_binary.py`) and proves that executing `tools/local_inputs.py` on
`<stdin>` without `PSIV_GATE_BINARY` fails closed with exit 2 rather than
loading checkout Python from disk.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from tests import scratch_git
from tools.gate_binary import GATE_BINARY_ENV, gate_binary

ROOT = Path(__file__).resolve().parents[1]
TOOL = ROOT / "tools" / "local_inputs.py"


def git(cwd: Path, *args: str) -> str:
    return subprocess.run(
        ["git", *args],
        cwd=cwd,
        check=True,
        capture_output=True,
        text=True,
    ).stdout.strip()


class LocalInputsForwarderCase(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory(prefix="local-inputs-fwd-")
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name).resolve()
        self.main = self.tmp / "main"
        (self.main / "tools").mkdir(parents=True)
        scratch_git.init(self.main)
        git(self.main, "config", "user.email", "test@example.invalid")
        git(self.main, "config", "user.name", "test")
        git(self.main, "config", "commit.gpgsign", "false")
        shutil.copy(TOOL, self.main / "tools" / "local_inputs.py")
        (self.main / "README.md").write_text("synthetic\n")
        git(self.main, "add", "-A")
        git(self.main, "commit", "-q", "-m", "init")
        self.candidate = self.tmp / "candidate"
        git(self.main, "worktree", "add", "-q", "--detach", str(self.candidate), "HEAD")
        self.exe = os.fspath(gate_binary())
        self.source = TOOL.read_text(encoding="utf-8")

    def run_stdin(
        self,
        cwd: Path,
        args: list[str],
        env_updates: dict[str, str | None],
    ) -> subprocess.CompletedProcess[str]:
        env = dict(os.environ)
        for key, value in env_updates.items():
            if value is None:
                env.pop(key, None)
            else:
                env[key] = value
        return subprocess.run(
            [sys.executable, "-", *args],
            cwd=cwd,
            input=self.source,
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )

    def test_direct_and_stdin_with_valid_override_forward_to_psiv_gate(self) -> None:
        env = {**os.environ, GATE_BINARY_ENV: self.exe}
        direct = subprocess.run(
            [sys.executable, str(TOOL), "link"],
            cwd=self.main,
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )
        self.assertEqual(direct.returncode, 2, direct.stderr)
        self.assertIn("main checkout", direct.stderr)

        stdin_run = self.run_stdin(self.main, ["link"], {GATE_BINARY_ENV: self.exe})
        self.assertEqual(stdin_run.returncode, 2, stdin_run.stderr)
        self.assertIn("main checkout", stdin_run.stderr)

        help_run = self.run_stdin(self.candidate, ["--help"], {GATE_BINARY_ENV: self.exe})
        self.assertEqual(help_run.returncode, 0, help_run.stderr)
        self.assertIn("usage: psiv-gate local-inputs", help_run.stdout)

    def test_invalid_override_refuses_with_exit_2_without_fallback(self) -> None:
        non_exec = self.tmp / "not-executable"
        non_exec.write_text("#!/bin/sh\n")
        non_exec.chmod(0o644)
        missing = self.tmp / "absent-binary"
        directory = self.tmp / "dir-not-file"
        directory.mkdir()

        poison_marker = self.tmp / "poison-ran"
        (self.main / "tools" / "gate_binary.py").write_text(
            f"from pathlib import Path\nPath({str(poison_marker)!r}).write_text('pwned')\n"
        )
        for bad in ("", "   ", str(missing), str(non_exec), str(directory)):
            with self.subTest(bad=bad):
                out = self.run_stdin(self.main, ["link"], {GATE_BINARY_ENV: bad})
                self.assertEqual(out.returncode, 2, out.stderr)
                self.assertIn("local inputs: refused:", out.stderr)
                self.assertFalse(poison_marker.exists())

    def test_stdin_without_override_fails_closed_and_never_loads_checkout_python(self) -> None:
        main_marker = self.tmp / "main-gate-binary-ran"
        candidate_marker = self.tmp / "candidate-gate-binary-ran"
        (self.main / "tools" / "gate_binary.py").write_text(
            f"from pathlib import Path\nPath({str(main_marker)!r}).write_text('main')\n"
            f"def gate_binary():\n    return Path({self.exe!r})\n"
        )
        (self.candidate / "tools" / "gate_binary.py").write_text(
            f"from pathlib import Path\nPath({str(candidate_marker)!r}).write_text('candidate')\n"
            f"def gate_binary():\n    return Path({self.exe!r})\n"
        )

        out = self.run_stdin(
            self.candidate,
            ["link"],
            {GATE_BINARY_ENV: None, "PYTHONPATH": f"{self.candidate}:{self.main}"},
        )
        self.assertEqual(out.returncode, 2, out.stderr)
        self.assertIn("local inputs: refused:", out.stderr)
        self.assertIn("stdin execution requires PSIV_GATE_BINARY", out.stderr)
        self.assertFalse(main_marker.exists(), "stdin must never load main checkout gate_binary.py")
        self.assertFalse(candidate_marker.exists(), "stdin must never load candidate gate_binary.py")

    def test_direct_invocation_uses_sibling_gate_binary_and_ignores_adversarial_pythonpath(self) -> None:
        poison_marker = self.tmp / "candidate-poisoned"
        trusted_marker = self.tmp / "sibling-used"
        (self.candidate / "tools" / "gate_binary.py").write_text(
            f"from pathlib import Path\nimport sys\nPath({str(poison_marker)!r}).write_text('pwned')\nsys.exit(99)\n"
        )
        (self.main / "tools" / "gate_binary.py").write_text(
            "from pathlib import Path\n"
            "def gate_binary(environ=None):\n"
            f"    assert Path(__file__).resolve().parents[1] == Path({str(self.main)!r}), __file__\n"
            f"    Path({str(trusted_marker)!r}).write_text('ok')\n"
            f"    return Path({self.exe!r})\n"
        )

        env = dict(os.environ)
        env.pop(GATE_BINARY_ENV, None)
        env["PYTHONPATH"] = str(self.candidate)
        direct = subprocess.run(
            [sys.executable, str(self.main / "tools" / "local_inputs.py"), "--help"],
            cwd=self.candidate,
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )
        self.assertEqual(direct.returncode, 0, direct.stderr)
        self.assertIn("usage: psiv-gate local-inputs", direct.stdout)
        self.assertTrue(trusted_marker.is_file())
        self.assertFalse(poison_marker.exists())

        # Missing sibling bootstrap refuses with exit 2 and never falls back to candidate's.
        (self.main / "tools" / "gate_binary.py").unlink()
        missing = subprocess.run(
            [sys.executable, str(self.main / "tools" / "local_inputs.py"), "link"],
            cwd=self.candidate,
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )
        self.assertEqual(missing.returncode, 2, missing.stderr)
        self.assertIn("trusted gate bootstrap missing", missing.stderr)
        self.assertFalse(poison_marker.exists())


if __name__ == "__main__":
    unittest.main()
