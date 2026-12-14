"""Cold-bootstrap execv handoff, exec-failure reaping, and signal cancellation
controls for the `tools/gate.py` -> `psiv-gate gate` compatibility launcher.

Cold-bootstrap cases use disposable stand-in `cargo` scripts in throwaway
worktrees (no real Cargo required). End-to-end wait and lane cancellation
exercise the real `psiv-gate` binary through `python3 tools/gate.py`.
"""
from __future__ import annotations

import fcntl
import json
import os
import select
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from tests import test_gate as fixture
from tools.gate_binary import GATE_BINARY_ENV
from tools.heavy_lock import gate_lock_path, heavy_lock_path


class LauncherBootstrapAndCancelCase(unittest.TestCase):
    @staticmethod
    def _stop(child):
        if child.poll() is None:
            child.terminate()
        try:
            child.wait(timeout=15)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(timeout=15)
        for stream in (child.stdin, child.stdout, child.stderr):
            if stream is not None:
                stream.close()

    def _cold_env(self, bin_dir: Path, **overrides):
        env = {k: v for k, v in os.environ.items() if k not in fixture.STRIPPED_ENV_KEYS}
        env["PATH"] = f"{bin_dir}:{env.get('PATH', '')}"
        env["PSIV_GATE_RECEIPT"] = "build/mine"
        env.update(overrides)
        return env

    def _write_fake_cargo(self, bin_dir: Path, build_body: str) -> Path:
        cargo = bin_dir / "cargo"
        cargo.write_text(
            f"#!{sys.executable}\n"
            "import json, os, sys\n"
            "from pathlib import Path\n"
            "if '--version' in sys.argv:\n"
            "    raise SystemExit(0)\n"
            "assert sys.argv[1] == 'build' and '--locked' in sys.argv and '-j1' in sys.argv\n"
            "assert sys.argv[sys.argv.index('-p') + 1] == 'psiv-gate'\n"
            "target_dir = Path(sys.argv[sys.argv.index('--target-dir') + 1])\n"
            + build_body,
            encoding="utf-8",
        )
        cargo.chmod(0o755)
        (bin_dir / "rustc").symlink_to(cargo)
        return cargo

    def test_stop_at_exec_is_delivered_to_the_native_gate(self):
        # Send a real stop exactly as the launcher hands off, before the
        # new image can install handlers. The runner must exit normally.
        script = """
import os, signal, sys
from tools import gate
real_execv = os.execv
def stop_at_exec(path, args):
    os.kill(os.getpid(), int(sys.argv[1]))
    real_execv(path, args)
os.execv = stop_at_exec
sys.exit(gate.main(["--fast"]))
"""
        with tempfile.TemporaryDirectory() as tmp:
            for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
                with self.subTest(signal=sig):
                    result = subprocess.run(
                        [sys.executable, "-c", script, str(int(sig))], cwd=tmp,
                        env=fixture.clean_gate_env(PATH="", PYTHONPATH=str(fixture.REPO_ROOT)),
                        capture_output=True, text=True, timeout=15,
                    )
                    self.assertEqual(result.returncode, 128 + sig, result.stderr)
                    self.assertIn(f"stopped by signal {int(sig)}", result.stderr)
                    self.assertFalse((Path(tmp) / "build").exists())

    def test_failed_exec_restores_the_original_mask_and_handlers(self):
        script = """
import signal, sys
from tools import gate
signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGHUP})
def state():
    return (signal.pthread_sigmask(signal.SIG_BLOCK, ()),
            [signal.getsignal(sig) for sig in gate.STOPS])
before = state()
code = gate.main(["--fast"])
if state() != before:
    raise RuntimeError("signal state leaked from failed launch")
sys.exit(code)
"""
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "broken"
            binary.write_text("#!/no/such/interpreter\n")
            binary.chmod(0o755)
            result = subprocess.run(
                [sys.executable, "-c", script], cwd=tmp, capture_output=True, text=True, timeout=15,
                env={GATE_BINARY_ENV: str(binary), "PYTHONPATH": str(fixture.REPO_ROOT)},
            )
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("failed to exec", result.stderr)
            self.assertNotIn("Traceback", result.stderr)

    def test_cold_bootstrap_builds_at_j1_and_execs_psiv_gate_gate_preserving_pid_streams_and_status(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = fixture.make_throwaway_launcher_tree(base)
            bin_dir = base / "bin"
            bin_dir.mkdir()
            standin_body = (
                f"#!{sys.executable}\n"
                "import json, os, sys\n"
                "line = sys.stdin.readline().strip()\n"
                "print(json.dumps({'pid': os.getpid(), 'argv': sys.argv[1:], 'stdin': line}), flush=True)\n"
                "print('standin-stderr', file=sys.stderr, flush=True)\n"
                "raise SystemExit(17)\n"
            )
            self._write_fake_cargo(bin_dir, f"""
binary = target_dir / "debug" / "psiv-gate"
binary.parent.mkdir(parents=True, exist_ok=True)
binary.write_text({standin_body!r}, encoding="utf-8")
binary.chmod(0o755)
print(json.dumps({{"reason": "compiler-artifact", "target": {{"name": "psiv-gate"}},
                  "executable": str(binary)}}))
""")
            env = self._cold_env(
                bin_dir,
                CARGO_TARGET_DIR=str(base / "outer-target"),
                CARGO_BUILD_JOBS="8",
            )
            child = subprocess.Popen(
                [sys.executable, str(root / "tools" / "gate.py"), "--fast", "--wait"],
                cwd=root, env=env, stdin=subprocess.PIPE,
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            )
            self.addCleanup(self._stop, child)
            out, err = child.communicate("hello-stdin\n", timeout=15)
            self.assertEqual(child.returncode, 17, out + err)
            payload = json.loads(out)
            self.assertEqual(payload["pid"], child.pid)
            self.assertEqual(payload["argv"], ["gate", "--fast", "--wait"])
            self.assertEqual(payload["stdin"], "hello-stdin")
            self.assertIn("standin-stderr", err)
            self.assertFalse((base / "outer-target").exists())
            self.assertTrue((root / "rust" / "target" / "psiv-gate" / "debug" / "psiv-gate").is_file())

    def test_build_failure_or_missing_artifact_writes_no_receipt(self):
        for body, reason in (("raise SystemExit(101)\n", "cargo exit 101"),
                             ("pass\n", "no psiv-gate executable")):
            with self.subTest(reason=reason), tempfile.TemporaryDirectory() as tmp:
                base = Path(tmp).resolve()
                root = fixture.make_throwaway_launcher_tree(base)
                bin_dir = base / "bin"
                bin_dir.mkdir()
                self._write_fake_cargo(bin_dir, body)
                res = subprocess.run(
                    [sys.executable, str(root / "tools" / "gate.py"), "--fast"],
                    cwd=root, env=self._cold_env(bin_dir),
                    capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(res.returncode, 1, res.stderr)
                self.assertIn(reason, res.stderr)
                self.assertFalse((root / "build" / "mine").exists())

    def test_exec_failure_reaps_a_detached_compiler_and_writes_no_receipt(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = fixture.make_throwaway_launcher_tree(base)
            bin_dir = base / "bin"
            bin_dir.mkdir()
            child_pid_file = base / "detached.pid"
            self._write_fake_cargo(bin_dir, f"""
import subprocess
worker = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"],
                          stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL, start_new_session=True)
Path({str(child_pid_file)!r}).write_text(str(worker.pid), encoding="utf-8")
binary = target_dir / "debug" / "psiv-gate"
binary.parent.mkdir(parents=True, exist_ok=True)
binary.write_text("#!/no/such/interpreter\\n", encoding="utf-8")
binary.chmod(0o755)
print(json.dumps({{"reason": "compiler-artifact", "target": {{"name": "psiv-gate"}},
                  "executable": str(binary)}}))
""")
            res = subprocess.run(
                [sys.executable, str(root / "tools" / "gate.py"), "--fast"],
                cwd=root, env=self._cold_env(bin_dir),
                capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(res.returncode, 1, res.stderr)
            self.assertIn("failed to exec", res.stderr)
            pid = int(child_pid_file.read_text(encoding="utf-8"))
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                pass
            else:
                os.kill(pid, signal.SIGKILL)
                self.fail("detached compiler outlived failed exec")
            self.assertFalse((root / "build" / "mine").exists())

            # Packaged override that fails execv also exits 1 with no receipt.
            bad_override = base / "bad-exec"
            bad_override.write_text("#!/no/such/interpreter\n", encoding="utf-8")
            bad_override.chmod(0o755)
            over = subprocess.run(
                [sys.executable, str(root / "tools" / "gate.py"), "--fast"],
                cwd=root, env=self._cold_env(bin_dir, **{GATE_BINARY_ENV: str(bad_override)}),
                capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(over.returncode, 1, over.stderr)
            self.assertIn("failed to exec", over.stderr)
            self.assertFalse((root / "build" / "mine").exists())

    def test_signal_during_cold_bootstrap_reaps_even_a_detached_compiler(self):
        self._check_cancel_during_cargo("build")

    def test_signal_during_toolchain_probe_reaps_detached_children(self):
        self._check_cancel_during_cargo("--version")

    def _check_cancel_during_cargo(self, phase):
        for signum in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            with self.subTest(phase=phase, signal=signum.name), tempfile.TemporaryDirectory() as tmp:
                base = Path(tmp).resolve()
                root = fixture.make_throwaway_launcher_tree(base)
                bin_dir = base / "bin"
                bin_dir.mkdir()
                pid_file = base / "worker.pid"
                cargo = bin_dir / "cargo"
                cargo.write_text(f"""#!{sys.executable}
import subprocess, sys
from pathlib import Path
if sys.argv[1] != {phase!r}:
    assert sys.argv[1] == "--version"
    raise SystemExit(0)
worker = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"],
                          start_new_session=True)
Path({str(pid_file)!r}).write_text(f"{{worker.pid}}\\n", encoding="utf-8")
worker.wait()
""", encoding="utf-8")
                cargo.chmod(0o755)
                gate = subprocess.Popen(
                    [sys.executable, str(root / "tools" / "gate.py"), "--fast"],
                    cwd=root, env=self._cold_env(bin_dir),
                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                )
                self.addCleanup(self._stop, gate)
                deadline = time.monotonic() + 15
                while not (pid_file.exists() and pid_file.read_text(encoding="utf-8").endswith("\n")):
                    self.assertLess(time.monotonic(), deadline)
                    self.assertIsNone(gate.poll())
                    time.sleep(0.02)
                worker_pid = int(pid_file.read_text(encoding="utf-8"))
                if hasattr(os, "pidfd_open"):
                    # Cleanup stays bound to this worker even if its PID is reused.
                    self.addCleanup(self._stop_worker, os.pidfd_open(worker_pid))
                gate.send_signal(signum)
                _, err = gate.communicate(timeout=15)
                self.assertEqual(gate.returncode, 128 + signum, err)
                self.assertIn(f"stopped by signal {int(signum)}", err)
                with self.assertRaises(ProcessLookupError):
                    os.kill(worker_pid, 0)
                self.assertFalse((root / "build" / "mine").exists())

    @staticmethod
    def _stop_worker(fd):
        try:
            signal.pidfd_send_signal(fd, signal.SIGKILL)
        except ProcessLookupError:
            pass
        finally:
            os.close(fd)

    def test_signal_during_wait_and_lanes_cancels_and_reaps_through_tools_gate(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            bin_dir = root / "fake-bin"
            bin_dir.mkdir()
            (bin_dir / "python3").write_text(f"#!{sys.executable}\nraise SystemExit(0)\n")
            (bin_dir / "python3").chmod(0o755)
            detached_pid_file = root / "lane-detached.pid"
            (bin_dir / "cargo").write_text(
                f"#!{sys.executable}\n"
                "import os, subprocess, sys\n"
                "from pathlib import Path\n"
                "if '--version' in sys.argv:\n"
                "    raise SystemExit(0)\n"
                "worker = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'],\n"
                "                          start_new_session=True)\n"
                f"Path({str(detached_pid_file)!r}).write_text(f'{{worker.pid}}\\n', encoding='utf-8')\n"
                "worker.wait()\n"
            )
            (bin_dir / "cargo").chmod(0o755)
            waits = root / "waits"
            waits.mkdir()
            env = fixture.clean_gate_env(
                PATH=f"{bin_dir}:{os.environ.get('PATH', '')}",
                PROJ_WAIT_DIR=str(waits),
                PSIV_GATE_RECEIPT="build/stopped-wait",
            )

            # 1. SIGTERM while waiting on gate lock cancels promptly and clears PROJ_WAIT_DIR.
            lock_file = gate_lock_path(root)
            lock_file.parent.mkdir(parents=True, exist_ok=True)
            holder = subprocess.Popen([sys.executable, "-c", fixture.HEAVY_HOLDER, str(lock_file)],
                                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
            self.addCleanup(self._stop, holder)
            self.assertEqual(holder.stdout.readline().strip(), "held")

            waiting = subprocess.Popen(
                [sys.executable, str(fixture.GATE_SCRIPT), "--fast", "--wait"],
                cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            )
            self.addCleanup(self._stop, waiting)
            self.assertTrue(select.select([waiting.stdout], [], [], 15)[0], "no wait notice")
            self.assertIn("gate: waiting for ", waiting.stdout.readline())
            waiting.send_signal(signal.SIGTERM)
            _, err = waiting.communicate(timeout=15)
            self.assertEqual(waiting.returncode, 143, err)
            self.assertIn("stopped by signal 15", err)
            self.assertEqual(list(waits.iterdir()), [])
            self.assertFalse((root / "build/stopped-wait").exists())
            holder.stdin.close()
            holder.wait(timeout=15)

            # 2. SIGTERM while a lane has a detached descendant reaps it and releases both locks.
            running = subprocess.Popen(
                [sys.executable, str(fixture.GATE_SCRIPT), "--fast"],
                cwd=root, env={**env, "PSIV_GATE_RECEIPT": "build/stopped-lane"},
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            )
            self.addCleanup(self._stop, running)
            deadline = time.monotonic() + 15
            while not (detached_pid_file.exists()
                       and detached_pid_file.read_text(encoding="utf-8").endswith("\n")):
                self.assertLess(time.monotonic(), deadline)
                self.assertIsNone(running.poll())
                time.sleep(0.02)
            worker_pid = int(detached_pid_file.read_text(encoding="utf-8"))
            if hasattr(os, "pidfd_open"):
                self.addCleanup(self._stop_worker, os.pidfd_open(worker_pid))
            running.send_signal(signal.SIGTERM)
            _, err = running.communicate(timeout=15)
            self.assertEqual(running.returncode, 143, err)
            self.assertIn("stopped by signal 15", err)
            with self.assertRaises(ProcessLookupError):
                os.kill(worker_pid, 0)
            self.assertFalse((root / "build/stopped-lane/receipt.json").exists())
            for path in (gate_lock_path(root), heavy_lock_path(root)):
                with path.open("a") as lock:
                    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)


if __name__ == "__main__":
    unittest.main()
