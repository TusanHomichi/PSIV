"""tools/heavy_lock.py and tools/gate.py: a lock's waiter tells a job runner it
waits in line, through the runner's wait directory (`PROJ_WAIT_DIR`, which
burrow's proj sets for each turn of a job and stops counting the turn's time
against its limit while a file there is held).

    PYTHONPATH=. python3 -m unittest tests.test_heavy_lock_runner_wait -v

`LockWaitCase` waits behind a real holder through the Rust `psiv-gate lock`
CLI: a heavy-lock waiter and a gate waiting for the gate lock each keep one
held file naming their lock while they wait, and none once granted; an
unremovable wait file (in a read-only wait directory) is left unheld without
stranding the lock; the negative control, a free lock, never makes one. A
waiter killed mid-wait leaves a file nobody holds, which is how the runner
knows to count again. The gate's own commands get no wait directory: their
waits are the gate's work.
"""

import fcntl
import io
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

from tests.test_heavy_lock import HOLDER, TIMEOUT, TOOLS, clean_env, stop
from tools.gate_binary import GATE_BINARY_ENV, gate_binary
from tools.heavy_lock import RUNNER_WAIT_ENV, gate_lock_path, hold_heavy_lock

#: Waits for the heavy lock `argv[1]` in a process of its own.
WAITER = f"""
import sys
sys.path.insert(0, {str(TOOLS)!r})
from heavy_lock import hold_heavy_lock
with hold_heavy_lock(sys.argv[1]):
    pass
"""


def held(path):
    """Whether anyone holds `path` flocked, as the runner asks it."""
    with open(path) as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return True
        return False


class WaitDir(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name).resolve()
        self.waits = self.base / "waits"
        self.waits.mkdir()

    def files(self):
        return sorted(self.waits.iterdir())

    def one_file(self):
        """The one wait file, once its waiter holds it and has written its
        whole line (up to TIMEOUT): a waiter makes the file before it locks
        and writes it."""
        deadline = time.monotonic() + TIMEOUT
        while True:
            files = self.files()
            if len(files) == 1 and held(files[0]) and files[0].read_text().endswith("\n"):
                return files[0]
            self.assertLess(time.monotonic(), deadline, f"no held wait file with its line: {files}")
            time.sleep(0.05)


class LockWaitCase(WaitDir):
    def hold(self, lock):
        """An unrelated holder of `lock`, started and holding."""
        holder = subprocess.Popen([sys.executable, "-c", HOLDER, str(lock)],
                                  stdout=subprocess.PIPE, text=True, env=clean_env())
        self.addCleanup(stop, holder)
        self.assertEqual(holder.stdout.readline().strip(), "held")
        return holder

    def wait_behind(self, holder, wait, before_release=None):
        """Run `wait()` in a thread behind `holder`: the wait file it keeps
        while it waits, and whether any is left once it is through."""
        thread = threading.Thread(target=wait, daemon=True)  # a hang must not hold the run
        thread.start()
        path = self.one_file()
        line, was_held = path.read_text(), held(path)
        self.assertTrue(thread.is_alive(), "the wait must block while the holder holds")
        if before_release is not None:
            before_release(path)
        stop(holder)
        thread.join(timeout=TIMEOUT)
        self.assertFalse(thread.is_alive())
        return line, was_held, self.files()

    def heavy_lock(self):
        lock = self.base / "build" / "continuation-heavy.lock"
        lock.parent.mkdir()
        return lock

    def test_a_heavy_lock_waiter_says_so_while_it_waits(self):
        lock = self.heavy_lock()
        holder = self.hold(lock)

        def wait():
            with hold_heavy_lock(lock, environ={**clean_env(), RUNNER_WAIT_ENV: str(self.waits)},
                                 report=io.StringIO()):
                pass

        self.assertEqual(self.wait_behind(holder, wait),
                         ("PSIV's heavy-run lock (exclusive class)\n", True, []))

    def _standin_gate_env(self, root, extra_cargo=""):
        bin_dir = root / "fake-bin"
        bin_dir.mkdir(exist_ok=True)
        py = bin_dir / "python3"
        py.write_text(f"#!{sys.executable}\nraise SystemExit(0)\n", encoding="utf-8")
        py.chmod(0o755)
        cargo = bin_dir / "cargo"
        cargo.write_text(
            f"#!{sys.executable}\nimport os, sys\n"
            "if '--version' in sys.argv:\n    raise SystemExit(0)\n"
            + extra_cargo,
            encoding="utf-8",
        )
        cargo.chmod(0o755)
        env = clean_env()
        env[GATE_BINARY_ENV] = os.fspath(gate_binary())
        env["PATH"] = f"{bin_dir}:{env.get('PATH', '')}"
        env["PSIV_GATE_RECEIPT"] = str(root / "gate-receipt")
        return env

    def test_a_gate_waiting_for_the_gate_lock_says_so_while_it_waits(self):
        env = self._standin_gate_env(self.base)
        lock = gate_lock_path(self.base, environ=env)
        lock.parent.mkdir(parents=True)
        holder = self.hold(lock)
        result = {}

        def wait():
            done = subprocess.run(
                [sys.executable, str(TOOLS / "gate.py"), "--fast", "--wait"],
                cwd=self.base, env={**env, RUNNER_WAIT_ENV: str(self.waits)},
                capture_output=True, text=True, timeout=TIMEOUT,
            )
            result["done"] = done

        self.assertEqual(self.wait_behind(holder, wait),
                         ("PSIV's gate lock, while another gate runs\n", True, []))
        self.assertEqual(result["done"].returncode, 0, result["done"].stdout + result["done"].stderr)

    def test_a_wait_file_it_cannot_remove_strands_no_lock(self):
        lock = self.heavy_lock()
        holder = self.hold(lock)
        ran = []

        def wait():
            with hold_heavy_lock(lock, environ={**clean_env(), RUNNER_WAIT_ENV: str(self.waits)},
                                 report=io.StringIO()):
                ran.append(True)

        def lock_wait_dir(path):
            # Leave a non-directory in the helper's path so unlink fails
            # even as root. The live file remains observable by inode.
            previous = self.waits
            self.waits = previous.rename(self.base / "moved")
            previous.touch()
            self.assertTrue(held(self.waits / path.name))

        _, _, left = self.wait_behind(holder, wait, before_release=lock_wait_dir)
        self.assertEqual(ran, [True])
        self.assertEqual(len(left), 1)
        self.assertFalse(held(left[0]))
        # And the lock it was granted went with the block: free again.
        with hold_heavy_lock(lock, environ=clean_env(), report=io.StringIO()):
            pass

    def test_negative_control_a_free_lock_is_no_wait(self):
        lock = self.heavy_lock()
        with hold_heavy_lock(lock, environ={**clean_env(), RUNNER_WAIT_ENV: str(self.waits)},
                             report=io.StringIO()):
            self.assertEqual(self.files(), [])
        self.assertEqual(self.files(), [])

    def test_a_waiter_killed_mid_wait_leaves_a_file_nobody_holds(self):
        lock = self.heavy_lock()
        self.hold(lock)
        waiter = subprocess.Popen([sys.executable, "-c", WAITER, str(lock)],
                                  stderr=subprocess.DEVNULL,
                                  env={**clean_env(), RUNNER_WAIT_ENV: str(self.waits)})
        self.addCleanup(stop, waiter)
        path = self.one_file()
        self.assertTrue(held(path))
        waiter.kill()
        waiter.wait(timeout=TIMEOUT)
        deadline = time.monotonic() + TIMEOUT
        while held(path) and time.monotonic() < deadline:
            time.sleep(0.02)
        self.assertFalse(held(path))


class GateCommandsCase(unittest.TestCase):
    def test_the_gates_commands_get_no_wait_directory(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            bin_dir = root / "fake-bin"
            bin_dir.mkdir()
            py = bin_dir / "python3"
            py.write_text(f"#!{sys.executable}\nraise SystemExit(0)\n", encoding="utf-8")
            py.chmod(0o755)
            seen = root / "seen.txt"
            cargo = bin_dir / "cargo"
            cargo.write_text(
                f"#!{sys.executable}\nimport os, sys\nfrom pathlib import Path\n"
                "if '--version' in sys.argv:\n    raise SystemExit(0)\n"
                f"assert {RUNNER_WAIT_ENV!r} not in os.environ\n"
                f"Path({str(seen)!r}).write_text(os.environ.get('HOME', ''), encoding='utf-8')\n",
                encoding="utf-8",
            )
            cargo.chmod(0o755)
            env = {
                **clean_env(),
                GATE_BINARY_ENV: os.fspath(gate_binary()),
                "PATH": f"{bin_dir}:{os.environ.get('PATH', '')}",
                RUNNER_WAIT_ENV: "/somewhere",
                "HOME": "/h",
                "PSIV_GATE_RECEIPT": str(root / "receipt"),
            }
            done = subprocess.run(
                [sys.executable, str(TOOLS / "gate.py"), "--fast"],
                cwd=root, env=env, capture_output=True, text=True, timeout=TIMEOUT,
            )
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
            self.assertEqual(seen.read_text(encoding="utf-8"), "/h")


if __name__ == "__main__":
    unittest.main()
