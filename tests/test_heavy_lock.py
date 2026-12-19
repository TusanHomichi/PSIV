"""The checkout lock command execs the native supervisor.

The Rust lock_cli, lock_grants, handoff and gate_cli suites exercise the
actual reservation, queue, descriptor transfer and gate boundaries.
"""

from __future__ import annotations

import errno
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock

from tests import scratch_git
from tools import heavy_lock
from tools.gate_binary import GATE_BINARY_ENV, gate_binary
from tools.heavy_lock import EXIT_HELD_BY_PARENT

REPO_ROOT = Path(__file__).resolve().parents[1]
TOOLS_DIR = REPO_ROOT / "tools"
HEAVY_LOCK_SCRIPT = TOOLS_DIR / "heavy_lock.py"


def _write_executable(path: Path, body: str) -> Path:
    path.write_text(f"#!{sys.executable}\n{textwrap.dedent(body)}", encoding="utf-8")
    path.chmod(0o755)
    return path


class SharedLockCase(unittest.TestCase):
    """A main checkout and a linked worktree of one throwaway repository."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        base = Path(tmp.name).resolve()
        self.main = base / "main"
        self.worktree = base / "lanes" / "lane-a"
        self.main.mkdir()
        scratch_git.init(self.main)
        self.git(self.main, "config", "user.email", "lock@example.invalid")
        self.git(self.main, "config", "user.name", "lock test")
        self.git(self.main, "config", "commit.gpgsign", "false")
        (self.main / ".gitignore").write_text("build/\n")
        self.git(self.main, "add", "-A")
        self.git(self.main, "commit", "-q", "-m", "init")
        self.git(self.main, "worktree", "add", "-q", "-b", "lane-a", str(self.worktree))
        self.nested = self.worktree / "tools"
        self.nested.mkdir()

    @staticmethod
    def git(cwd, *args):
        subprocess.run(["git", *args], cwd=cwd, check=True, stdout=subprocess.DEVNULL)

    def test_script_imports_its_sibling_in_another_checkout(self):
        (self.nested / "__init__.py").write_text("")
        (self.nested / "gate_binary.py").write_text("raise AssertionError('other checkout')\n")
        env = {k: v for k, v in os.environ.items() if not k.startswith("PSIV_")}
        env.update({GATE_BINARY_ENV: str(gate_binary()), "PYTHONPATH": "."})
        result = subprocess.run([sys.executable, HEAVY_LOCK_SCRIPT],
                                cwd=self.worktree, text=True, env=env, capture_output=True,
                                timeout=20)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), str(self.main / "build" / "continuation-heavy.lock"))


@unittest.skipUnless(sys.platform == "linux", "the gate runs on Linux")
class CliExecTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="gate-lock-cli-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    def test_cli_execs_gate_binary_preserving_pid_descriptors_argv_and_exit(self) -> None:
        standin = _write_executable(
            self.root / "psiv-gate",
            """
            import json, os, sys
            fd = int(os.environ["EXTRA_FD"])
            payload = os.read(fd, 64).decode("utf-8")
            print(json.dumps({
                "pid": os.getpid(),
                "argv": sys.argv[1:],
                "payload": payload,
            }))
            sys.exit(int(os.environ.get("EXIT_CODE", "0")))
            """,
        )
        read_fd, write_fd = os.pipe()
        try:
            os.write(write_fd, b"inherited-secret")
            os.close(write_fd)
            write_fd = -1
            env = {
                **os.environ,
                GATE_BINARY_ENV: str(standin),
                "EXTRA_FD": str(read_fd),
                "EXIT_CODE": "17",
            }
            proc = subprocess.Popen(
                [
                    sys.executable,
                    str(HEAVY_LOCK_SCRIPT),
                    "run",
                    "--priority",
                    "--class",
                    "capture",
                    "--",
                    "echo",
                    "--class",
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                pass_fds=(read_fd,),
                env=env,
                text=True,
            )
            stdout, stderr = proc.communicate(timeout=10)
            self.assertEqual(proc.returncode, 17, stderr)
            observed = json.loads(stdout)
            self.assertEqual(observed["pid"], proc.pid)
            self.assertEqual(observed["payload"], "inherited-secret")
            self.assertEqual(
                observed["argv"],
                ["lock", "run", "--priority", "--class", "capture", "--", "echo", "--class"],
            )
        finally:
            os.close(read_fd)
            if write_fd >= 0:
                os.close(write_fd)

    def test_main_uses_os_execv_not_popen(self) -> None:
        binary = _write_executable(self.root / "psiv-gate", "raise SystemExit(0)\n")
        with (
            mock.patch.dict(os.environ, {GATE_BINARY_ENV: str(binary)}),
            mock.patch.object(os, "execv", side_effect=RuntimeError("exec-called")) as execv,
            mock.patch.object(subprocess, "Popen", side_effect=AssertionError("must not use Popen")),
        ):
            with self.assertRaisesRegex(RuntimeError, "exec-called"):
                heavy_lock.main(["status"])
        execv.assert_called_once_with(str(binary), [str(binary), "lock", "status"])

    def test_cli_unavailable_binary_refuses_exit_2_with_diagnostics(self) -> None:
        missing = self.root / "does-not-exist"
        completed = subprocess.run(
            [sys.executable, str(HEAVY_LOCK_SCRIPT), "--gate"],
            env={**os.environ, GATE_BINARY_ENV: str(missing)},
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(completed.returncode, EXIT_HELD_BY_PARENT)
        self.assertEqual(completed.stdout, "")
        self.assertIn("PSIV_GATE_BINARY", completed.stderr)

    def test_main_exec_oserror_refuses_exit_2_with_diagnostics(self) -> None:
        binary = _write_executable(self.root / "psiv-gate", "raise SystemExit(0)\n")
        stderr = io.StringIO()
        with (
            mock.patch.dict(os.environ, {GATE_BINARY_ENV: str(binary)}),
            mock.patch.object(os, "execv", side_effect=OSError(errno.ENOEXEC, "exec format error")),
            mock.patch.object(sys, "stderr", stderr),
        ):
            code = heavy_lock.main(["check-parent"])
        self.assertEqual(code, EXIT_HELD_BY_PARENT)
        self.assertIn("failed to exec", stderr.getvalue())



    def test_obsolete_cli_module_removed(self) -> None:
        self.assertIsNone(importlib.util.find_spec("tools.heavy_lock_cli"))
        self.assertIsNone(importlib.util.find_spec("tools.lock_transport"))

    def test_bare_module_import_works_without_tools_package_on_sys_path(self) -> None:
        standin = _write_executable(
            self.root / "psiv-gate",
            """
            import sys
            assert sys.argv[1:] == ["lock", "slots"]
            print(4)
            """,
        )
        code = textwrap.dedent(f"""
            import sys
            sys.path.insert(0, {str(TOOLS_DIR)!r})
            import heavy_lock
            assert "tools" not in sys.modules
            heavy_lock.main(["slots"])
        """)
        completed = subprocess.run(
            [sys.executable, "-I", "-c", code],
            cwd=self.root,
            env={"PATH": os.environ.get("PATH", ""), GATE_BINARY_ENV: str(standin)},
            capture_output=True,
            text=True,
            timeout=10,
        )
        self.assertEqual(completed.returncode, 0, completed.stderr)
        self.assertEqual(completed.stdout, "4\n")
