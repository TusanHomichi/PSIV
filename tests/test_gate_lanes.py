"""Admission through exec with a stand-in compiler and executor.

Hosted Python checks have no Cargo. The same handoff is consumed by the real
executor under rust/psiv-gate/tests/gate.rs with stand-in lane commands.
"""

import fcntl
import json
import os
import select
import signal
import subprocess
import sys
import time
import unittest

from tests import test_gate as fixture
from tools.gate_binary import gate_binary
from tools.heavy_lock import gate_lock_path, heavy_lock_path, hold_heavy_lock


class HandoffCase(unittest.TestCase):
    setUp = fixture.GateRunCase.setUp
    git = fixture.GateRunCase.git
    init_repo = fixture.GateRunCase.init_repo

    def script(self, name, body):
        path = self.root / "build" / name
        path.parent.mkdir(exist_ok=True)
        path.write_text(f"#!{sys.executable}\n" + body)
        path.chmod(0o755)
        return path

    def gate(self, *args, build=None, cores=16):
        self.script("python3", "raise SystemExit(0)\n")  # import probe
        executor = self.script("executor", """
import json, os, sys
from pathlib import Path
assert sys.argv[1] == "run-admitted"
assert Path(os.environ["PSIV_GATE_BINARY"]) == Path(sys.argv[0]).resolve()
request = json.loads(Path("/proc/self/fd", sys.argv[2]).read_text())
for fd in request['locks']:
    assert 'FLOCK' in Path(f"/proc/self/fdinfo/{fd}").read_text()
print(json.dumps([os.getpid(), request, os.environ["CARGO_BUILD_JOBS"],
                  os.environ["RUST_TEST_THREADS"]]), flush=True)
sys.stdin.readline()
raise SystemExit(17)
""")
        if build is None:
            build = f"""
import json
print(json.dumps({{"reason": "compiler-artifact", "target": {{"name": "psiv-gate"}},
                  "executable": {str(executor)!r}}}))
"""
        self.script("cargo", """
import fcntl, os, sys
from pathlib import Path
if "--version" in sys.argv:
    raise SystemExit(0)
assert sys.argv[1] == "build" and "--locked" in sys.argv
assert sys.argv[sys.argv.index("-p") + 1] == "psiv-gate"
assert os.environ["PSIV_HEAVY_LOCK_CLASS"] == "exclusive"
assert "PSIV_GATE_RECEIPT" not in os.environ and "PROJ_WAIT_DIR" not in os.environ
for lock in ["build/gate/.lock", os.environ["PSIV_HEAVY_LOCK_HELD"]]:
    with open(lock, 'a') as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            continue
        raise AssertionError("build did not have exclusive admission")
Path("build/started").touch()
""" + build)
        # Only the executor build is a stand-in. Admission uses this
        # tree's real Rust CLI on the fixture's lock files.
        env = dict(os.environ, PSIV_GATE_BINARY=os.fspath(gate_binary()),
                   PATH=f"{self.root}/build:{os.environ['PATH']}",
                   PYTHONPATH=str(fixture.REPO_ROOT), CARGO_BUILD_JOBS="1",
                   PROJ_WAIT_DIR=str(self.root / "waits"), PSIV_GATE_RECEIPT="build/mine")
        script = ("from tools import gate; import sys; "
                  f"gate.available_cores = lambda: {cores}; sys.exit(gate.main())")
        child = subprocess.Popen([sys.executable, "-c", script, *args], env=env, cwd=self.root,
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE, text=True)
        self.addCleanup(self.stop, child)
        return child

    @staticmethod
    def stop(child):
        if child.poll() is None:
            child.terminate()
        child.communicate(timeout=15)

    def test_both_tiers_hold_the_locks_through_exec_and_preserve_streams_and_status(self):
        for args, tier, cores, jobs in ((["--wait"], "full", 16, "8"), (["--fast"], "fast", 4, "4")):
            with self.subTest(tier=tier):
                gate = self.gate(*args, cores=cores)
                self.assertTrue(select.select([gate.stdout], [], [], 15)[0], "no handoff")
                line = gate.stdout.readline()
                self.assertTrue(line, gate.stderr.read() if not line else "")
                pid, request, build, threads = json.loads(line)
                self.assertEqual(pid, gate.pid)
                self.assertEqual(request["tier"], tier)
                self.assertEqual(request["lock_class"], "exclusive")
                self.assertEqual(len(request["locks"]), 2)
                self.assertEqual(request["cpu_count"], cores)
                self.assertEqual((build, threads), (jobs, jobs))
                self.assertEqual(request["git"]["candidate_sha"], self.head_sha)
                self.assertFalse(request["git"]["dirty"])
                self.assertEqual(request["receipt_dir"], str(self.root / "build/mine"))
                for path in (gate_lock_path(self.root), heavy_lock_path(self.root)):
                    with path.open("a") as lock, self.assertRaises(BlockingIOError):
                        fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)
                _, errors = gate.communicate("finish\n", timeout=15)
                self.assertEqual(gate.returncode, 17, errors)
                for path in (gate_lock_path(self.root), heavy_lock_path(self.root)):
                    with path.open("a") as lock:
                        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)

    def test_nested_exclusive_hands_off_only_its_own_gate_lock(self):
        heavy = heavy_lock_path(self.root)
        with hold_heavy_lock(heavy):
            gate = self.gate("--wait")
            out, errors = gate.communicate("finish\n", timeout=15)
            self.assertEqual(gate.returncode, 17, errors)
            self.assertEqual(len(json.loads(out)[1]["locks"]), 1)
            with heavy.open("a") as lock, self.assertRaises(BlockingIOError):
                fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)

    def test_build_failure_or_missing_artifact_writes_no_receipt(self):
        for script, reason in (("sys.exit(101)", "cargo exit 101"), ("", "no psiv-gate executable")):
            with self.subTest(script=script):
                gate = self.gate(build=script)
                _, errors = gate.communicate(timeout=15)
                self.assertEqual(gate.returncode, 1, errors)
                self.assertIn(reason, errors)
                self.assertFalse((self.root / "build/mine").exists())

    def test_exec_failure_reaps_a_detached_compiler_before_releasing_locks(self):
        gate = self.gate(build="""
import json, subprocess
child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"],
                         stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                         stderr=subprocess.DEVNULL, start_new_session=True)
Path("build/child").write_text(str(child.pid))
print(json.dumps({"reason": "compiler-artifact", "target": {"name": "psiv-gate"},
                  "executable": str(Path("build/absent").resolve())}))
""")
        _, errors = gate.communicate(timeout=15)
        self.assertEqual(gate.returncode, 1, errors)
        pid = int((self.root / "build/child").read_text())
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            pass
        else:
            os.kill(pid, signal.SIGKILL)
            self.fail("compiler outlived the failed exec")
        self.assertFalse((self.root / "build/mine").exists())
        for path in (gate_lock_path(self.root), heavy_lock_path(self.root)):
            with path.open("a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)

    def test_raw_parent_refuses_even_before_build(self):
        lock = heavy_lock_path(self.root)
        lock.parent.mkdir(exist_ok=True)
        with lock.open("a") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            gate = self.gate("--wait")
            out, errors = gate.communicate(timeout=15)
            self.assertEqual(gate.returncode, 2, out + errors)
            self.assertIn(str(os.getpid()), out)
            self.assertFalse((self.root / "build/started").exists())

    def test_signal_during_build_reaps_even_a_detached_compiler(self):
        gate = self.gate(build="""
import subprocess
worker = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"],
                          start_new_session=True)
Path("build/pid").write_text(f"{worker.pid}\\n")
worker.wait()
""")
        path = self.root / "build/pid"
        deadline = time.monotonic() + 15
        while not (path.exists() and path.read_text().endswith("\n")):
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.02)
        gate.send_signal(signal.SIGTERM)
        _, errors = gate.communicate(timeout=15)
        self.assertEqual(gate.returncode, 143, errors)
        self.assertIn("stopped by signal 15", errors)
        with self.assertRaises(ProcessLookupError):
            os.kill(int(path.read_text()), 0)
        self.assertFalse((self.root / "build/mine").exists())
