"""tools/heavy_lock.py: one lock file per repository, and a holder that cannot
wait on itself.

    PYTHONPATH=. python3 -m unittest tests.test_heavy_lock -v

Hermetic: `SharedLockCase` builds a throwaway repository with a linked worktree
in a temp directory. The lock paths must name the same file from both
checkouts; the negative control shows the old per-checkout default (`build/`
relative to the working directory) fails that same check, and the gate cases
show a gate started in the worktree refuses (or with `--wait`, waits) while the
main checkout's gate lock is held. `AcquireCase` runs real processes on a temp
lock file, each bounded by a timeout so a regression fails instead of hanging:
a nested acquire under the marker proceeds, a child under a raw-flock parent
exits 2, and an unrelated holder is waited for. `QueueCase` runs real
`heavy_lock.py run` holders and waiters and asserts on the order in which they
wrote to a shared file while holding the lock: a priority waiter goes first, the
godot class shares the machine up to its cap, an exclusive holder excludes it,
and a killed waiter does not block the queue. The memory budget's cases are
in rust/psiv-gate/tests/lock_cli/budget.rs and the admission unit tests.
"""
import contextlib
import fcntl
import io
import os
import re
import select
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

from tests import scratch_git
from tools import heavy_lock as heavy_lock_module
from tools.gate_binary import GATE_BINARY_ENV, gate_binary
from tools.heavy_lock import (EXIT_HELD_BY_PARENT, GODOT_SLOTS_ENV, HEAVY_LOCK_ENV, HELD_CLASS_ENV,
                              HELD_ENV, HELD_SLOTS_ENV, PRIORITY_ENV, RUNNER_WAIT_ENV, UNITS_ENV,
                              gate_lock_path, heavy_lock_path, hold_heavy_lock)

REPO_ROOT = Path(__file__).resolve().parents[1]
TOOLS = REPO_ROOT / "tools"
#: Bounds every child process here: a lock that hangs fails the case instead.
TIMEOUT = 30

#: Takes `argv[1]` with hold_heavy_lock, then prints `acquired`.
ACQUIRE_CHILD = f"""
import sys
sys.path.insert(0, {str(TOOLS)!r})
from heavy_lock import hold_heavy_lock
with hold_heavy_lock(sys.argv[1]):
    print("acquired", flush=True)
"""

#: A raw flock(1) stand-in: holds `argv[1]` on its own fd, runs ACQUIRE_CHILD.
RAW_FLOCK_PARENT = """
import fcntl, subprocess, sys
held = open(sys.argv[1], "a")
fcntl.flock(held, fcntl.LOCK_EX)
sys.exit(subprocess.run([sys.executable, "-c", sys.argv[2], sys.argv[1]]).returncode)
"""

#: An unrelated holder: holds `argv[1]`, says so, and keeps it until killed.
HOLDER = """
import fcntl, sys, time
held = open(sys.argv[1], "a")
fcntl.flock(held, fcntl.LOCK_EX)
print("held", flush=True)
time.sleep(120)
"""


LOCK_KEYS = (HEAVY_LOCK_ENV, HELD_ENV, HELD_CLASS_ENV, HELD_SLOTS_ENV, PRIORITY_ENV,
             GODOT_SLOTS_ENV, UNITS_ENV, RUNNER_WAIT_ENV)


def clean_env():
    """os.environ with the resolved `psiv-gate` binary and PATH, without lock
    overrides, held markers, priority, caps, runner wait dir, or unrelated PSIV
    variables."""
    binary = os.fspath(gate_binary())
    path = os.environ.get("PATH")
    env = {
        key: value for key, value in os.environ.items()
        if key not in LOCK_KEYS and not key.startswith("PSIV_")
    }
    env[GATE_BINARY_ENV] = binary
    if path is not None:
        env["PATH"] = path
    return env


def helper_env(**extra):
    """Minimal environment carrying the resolved `psiv-gate` binary and PATH."""
    env = {GATE_BINARY_ENV: os.fspath(gate_binary())}
    if "PATH" in os.environ:
        env["PATH"] = os.environ["PATH"]
    env.update(extra)
    return env


def flock_state(path):
    """Independent nonblocking flock(2) state: 'absent', 'free', 'shared', or 'exclusive'."""
    try:
        fd = os.open(path, os.O_RDONLY)
    except FileNotFoundError:
        return "absent"
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            try:
                fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
            except BlockingIOError:
                return "exclusive"
            fcntl.flock(fd, fcntl.LOCK_UN)
            return "shared"
        fcntl.flock(fd, fcntl.LOCK_UN)
        return "free"
    finally:
        os.close(fd)


def _fdinfo_flock_modes(fdinfo_path):
    try:
        text = Path(fdinfo_path).read_text()
    except OSError:
        return set()
    modes = set()
    for line in text.splitlines():
        if line.startswith("lock:"):
            fields = line[5:].split()
            if len(fields) >= 4 and fields[1] == "FLOCK" and fields[2] == "ADVISORY":
                modes.add(fields[3])
    return modes


def pid_flock_modes(pid, path):
    """Advisory flock(2) modes ('READ', 'WRITE') held by `pid` on `path` via /proc."""
    try:
        target = os.stat(path)
    except FileNotFoundError:
        return set()
    fd_dir = Path(f"/proc/{pid}/fd")
    try:
        names = os.listdir(fd_dir)
    except OSError:
        return set()
    modes = set()
    for name in names:
        try:
            info = os.stat(fd_dir / name)
        except OSError:
            continue
        if (info.st_dev, info.st_ino) == (target.st_dev, target.st_ino):
            modes.update(_fdinfo_flock_modes(f"/proc/{pid}/fdinfo/{name}"))
    return modes


def pid_lock_class(pid, lock):
    """Lock class held by `pid` on `lock` via /proc/<pid>/fd and fdinfo, or None."""
    resolved = Path(lock).resolve()
    prefix = str(resolved)
    fd_dir = Path(f"/proc/{pid}/fd")
    try:
        names = os.listdir(fd_dir)
    except OSError:
        return None
    held = {}
    for name in names:
        try:
            target = os.readlink(fd_dir / name)
        except OSError:
            continue
        if target != prefix and not target.startswith(prefix + "."):
            continue
        modes = _fdinfo_flock_modes(f"/proc/{pid}/fdinfo/{name}")
        if modes:
            held.setdefault(target, set()).update(modes)
    main_modes = held.get(prefix)
    if not main_modes:
        return None
    if "WRITE" in main_modes:
        return "exclusive"
    for target in held:
        if target.startswith(prefix + ".godot"):
            return "godot"
    for target in held:
        if target.startswith(prefix + ".unit") or target.startswith(prefix + ".class"):
            try:
                parts = Path(target).read_text().split()
            except OSError:
                continue
            if len(parts) >= 2:
                return parts[1]
    return "shared"


def _lock_devices(path):
    """(major, minor) device pairs /proc/locks can print for `path`."""
    real = Path(path).resolve()
    devices = set()
    for candidate in (real, real.parent):
        try:
            dev = os.stat(candidate).st_dev
            devices.add((os.major(dev), os.minor(dev)))
        except OSError:
            pass
    target = str(real)
    best_len, best_dev = 0, None
    try:
        lines = Path("/proc/self/mountinfo").read_text().splitlines()
    except OSError:
        lines = []
    for line in lines:
        fields = line.split(" ")
        if len(fields) < 5:
            continue
        mount = re.sub(r"\\([0-7]{3})", lambda m: chr(int(m.group(1), 8)), fields[4])
        trimmed = mount.rstrip("/")
        matched = (target == mount
                   or (not trimmed and target.startswith("/"))
                   or (trimmed and target.startswith(trimmed + "/")))
        if matched and len(mount) >= best_len:
            best_len, best_dev = len(mount), fields[2]
    if best_dev and ":" in best_dev:
        maj, min_ = best_dev.split(":", 1)
        if maj.isdigit() and min_.isdigit():
            devices.add((int(maj), int(min_)))
    return devices


def old_relative_default(start):
    """The former per-checkout default: `build/continuation-heavy.lock` under the cwd."""
    return (Path(start) / "build" / "continuation-heavy.lock").resolve()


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
        patcher = mock.patch.dict(os.environ, clean_env(), clear=True)
        patcher.start()
        self.addCleanup(patcher.stop)

    @staticmethod
    def git(cwd, *args):
        subprocess.run(["git", *args], cwd=cwd, check=True, stdout=subprocess.DEVNULL)

    def test_partial_lock_environment_preserves_tools_but_not_policy(self):
        lock = self.main / "chosen.lock"
        with mock.patch.dict(os.environ, {HEAVY_LOCK_ENV: str(lock), GODOT_SLOTS_ENV: "4"}):
            self.assertEqual(heavy_lock_path(self.worktree, environ={}),
                             self.main / "build" / "continuation-heavy.lock")
            self.assertEqual(heavy_lock_module.godot_slots({GODOT_SLOTS_ENV: "2"}), 2)
            env = {HEAVY_LOCK_ENV: str(lock)}
            with hold_heavy_lock(environ=env) as owner:
                self.assertEqual(owner.path, lock)
                self.assertEqual(flock_state(lock), "exclusive")
            self.assertEqual(env, {HEAVY_LOCK_ENV: str(lock)})

    def test_script_imports_its_sibling_in_another_checkout(self):
        (self.nested / "__init__.py").write_text("")
        (self.nested / "gate_binary.py").write_text("raise AssertionError('other checkout')\n")
        env = dict(os.environ, PYTHONPATH=".")
        result = subprocess.run([sys.executable, TOOLS / "heavy_lock.py"],
                                cwd=self.worktree, text=True, env=env, capture_output=True,
                                timeout=TIMEOUT)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), str(self.main / "build" / "continuation-heavy.lock"))

    def test_shared_grant_refuses_clients_own_raw_lock_without_inheritance(self):
        lock = self.main / "shared.lock"
        with lock.open("a") as raw:
            self.assertFalse(os.get_inheritable(raw.fileno()))
            fcntl.flock(raw, fcntl.LOCK_SH)
            with self.assertRaises(SystemExit) as result:
                with hold_heavy_lock(lock, lock_class="build"):
                    self.fail("obtained a shared grant under our raw shared lock")
            self.assertEqual(result.exception.code, EXIT_HELD_BY_PARENT)
            self.assertEqual(flock_state(lock), "shared")
        with hold_heavy_lock(lock, lock_class="build"):
            self.assertEqual(flock_state(lock), "shared")

    def assert_one_file(self, resolve):
        """`resolve(start)` names one file from the main checkout, the worktree
        and a directory inside the worktree."""
        paths = {start: resolve(start) for start in (self.main, self.worktree, self.nested)}
        self.assertEqual(len(set(paths.values())), 1, paths)
        return paths[self.main]

    def test_heavy_lock_is_one_file_for_every_checkout(self):
        lock = self.assert_one_file(lambda start: heavy_lock_path(start, environ=helper_env()))
        self.assertEqual(lock, self.main / "build" / "continuation-heavy.lock")

    def test_check_parent_is_read_only_and_refuses_both_raw_modes_across_worktrees(self):
        def check(**env):
            return subprocess.run([sys.executable, TOOLS / "heavy_lock.py", "check-parent"],
                                  cwd=self.nested, env={**os.environ, **env}, capture_output=True,
                                  text=True, timeout=TIMEOUT)

        lock = heavy_lock_path(self.main)
        done = check()
        self.assertEqual((done.returncode, done.stdout, done.stderr), (0, "", ""))
        self.assertFalse(lock.parent.exists())
        lock.parent.mkdir()
        for mode in (fcntl.LOCK_SH, fcntl.LOCK_EX):
            with self.subTest(mode=mode), lock.open("a") as held:
                fcntl.flock(held, mode | fcntl.LOCK_NB)
                done = check()
                self.assertEqual((done.returncode, done.stdout), (EXIT_HELD_BY_PARENT, ""))
                message = (f"heavy lock {lock} is already held by your parent pid {os.getpid()}; "
                           "use `python3 tools/heavy_lock.py run --class CLASS -- <command>` or "
                           "run without a wrapper")
                self.assertEqual(done.stderr.strip(), message)
                other = check(**{HEAVY_LOCK_ENV: str(self.worktree / "other.lock")})
                self.assertEqual((other.returncode, other.stdout, other.stderr), (0, "", ""))
                self.assertEqual(list(lock.parent.iterdir()), [lock])
        # Negative control: the same lock held through the marked API is safe.
        with hold_heavy_lock(lock, lock_class="build"):
            done = check()
            self.assertEqual((done.returncode, done.stdout, done.stderr), (0, "", ""))

    def test_gate_lock_is_one_file_for_every_checkout(self):
        lock = self.assert_one_file(gate_lock_path)
        self.assertEqual(lock, self.main / "build" / "gate" / ".lock")

    def test_the_environment_overrides_the_heavy_lock(self):
        override = self.worktree / "elsewhere.lock"
        self.assertEqual(
            heavy_lock_path(self.worktree, environ=helper_env(**{HEAVY_LOCK_ENV: str(override)})),
            override,
        )

    def test_negative_control_the_old_relative_default_is_per_checkout(self):
        """The check above, given the former per-checkout default, fails."""
        with self.assertRaises(AssertionError):
            self.assert_one_file(old_relative_default)

    def _gate_env(self, marker):
        """Stand-in toolchain for black-box `tools/gate.py --fast` in `self.worktree`."""
        bin_dir = self.worktree / "fake-bin"
        bin_dir.mkdir(exist_ok=True)
        py = bin_dir / "python3"
        py.write_text(f"#!{sys.executable}\nraise SystemExit(0)\n", encoding="utf-8")
        py.chmod(0o755)
        cargo = bin_dir / "cargo"
        cargo.write_text(
            f"#!{sys.executable}\n"
            "import sys\n"
            "from pathlib import Path\n"
            "if '--version' in sys.argv:\n"
            "    raise SystemExit(0)\n"
            f"Path({str(marker)!r}).write_text('ran', encoding='utf-8')\n",
            encoding="utf-8",
        )
        cargo.chmod(0o755)
        env = clean_env()
        env[GATE_BINARY_ENV] = os.fspath(gate_binary())
        env["PATH"] = f"{bin_dir}:{env.get('PATH', '')}"
        env["PSIV_GATE_RECEIPT"] = str(self.worktree / "gate-receipt")
        return env

    def test_a_gate_in_the_worktree_refuses_while_the_main_checkouts_gate_runs(self):
        lock_file = gate_lock_path(self.main)
        lock_file.parent.mkdir(parents=True, exist_ok=True)
        marker = self.worktree / "ran.txt"
        with lock_file.open("a") as held:
            fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
            done = subprocess.run(
                [sys.executable, str(TOOLS / "gate.py"), "--fast"],
                cwd=self.worktree, env=self._gate_env(marker),
                capture_output=True, text=True, timeout=TIMEOUT,
            )
        self.assertEqual(done.returncode, 2, done.stdout + done.stderr)
        self.assertIn(str(lock_file), done.stderr)
        self.assertFalse(marker.exists())
        self.assertFalse((self.worktree / "gate-receipt").exists())

    def test_a_gate_with_wait_waits_for_the_main_checkouts_gate(self):
        lock_file = gate_lock_path(self.main)
        lock_file.parent.mkdir(parents=True, exist_ok=True)
        holder = subprocess.Popen([sys.executable, "-c", HOLDER, str(lock_file)],
                                  stdout=subprocess.PIPE, text=True)
        self.addCleanup(stop, holder)
        self.assertEqual(holder.stdout.readline().strip(), "held")
        marker = self.worktree / "ran.txt"
        gate = subprocess.Popen(
            [sys.executable, str(TOOLS / "gate.py"), "--fast", "--wait"],
            cwd=self.worktree, env=self._gate_env(marker),
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        self.addCleanup(stop, gate)
        expected = f"gate: waiting for {lock_file}; holder diagnostics pending"
        self.assertTrue(select.select([gate.stdout], [], [], TIMEOUT)[0], "no wait notice")
        line = gate.stdout.readline()
        self.assertIn(expected, line)
        time.sleep(0.3)
        self.assertIsNone(gate.poll(), "the gate must wait, not refuse")
        self.assertFalse(marker.exists())
        stop(holder)
        out, err = gate.communicate(timeout=TIMEOUT)
        self.assertEqual(gate.returncode, 0, line + out + err)
        self.assertTrue(marker.exists())
        self.assertTrue((self.worktree / "gate-receipt" / "receipt.json").is_file())


def stop(process):
    """Stop `process` by its own handle; a no-op once it has exited."""
    if process.poll() is None:
        process.kill()
    process.wait(timeout=TIMEOUT)
    if process.stdout:
        process.stdout.close()


class AcquireCase(unittest.TestCase):
    """hold_heavy_lock across real processes, on a temp lock file."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.lock = Path(tmp.name).resolve() / "build" / "continuation-heavy.lock"
        self.lock.parent.mkdir()
        self.env = clean_env()

    def run_child(self, *argv, env=None):
        return subprocess.run([sys.executable, *argv], capture_output=True, text=True,
                              timeout=TIMEOUT, env=env or self.env)

    def test_run_exports_the_marker_and_a_nested_acquire_does_not_block(self):
        env = {**self.env, HEAVY_LOCK_ENV: str(self.lock)}
        done = self.run_child(str(TOOLS / "heavy_lock.py"), "run", "--class", "exclusive",
                              "--", sys.executable,
                              "-c", ACQUIRE_CHILD, str(self.lock), env=env)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout.strip(), "acquired")
        self.assertNotIn("waiting", done.stderr)

    def test_negative_control_without_the_marker_the_nested_acquire_is_refused(self):
        """The same nesting through a raw flock parent: no marker, so no pass."""
        done = self.run_child("-c", RAW_FLOCK_PARENT, str(self.lock), ACQUIRE_CHILD)
        self.assertEqual(done.returncode, EXIT_HELD_BY_PARENT, done.stdout + done.stderr)
        self.assertNotIn("acquired", done.stdout)
        self.assertIn("already held by your parent pid", done.stderr)
        self.assertIn("heavy_lock.py run --", done.stderr)

    def test_an_unrelated_holder_is_waited_for(self):
        holder = subprocess.Popen([sys.executable, "-c", HOLDER, str(self.lock)],
                                  stdout=subprocess.PIPE, text=True, env=self.env)
        self.addCleanup(stop, holder)
        self.assertEqual(holder.stdout.readline().strip(), "held")
        self.assertEqual(flock_state(self.lock), "exclusive")
        self.assertIn("WRITE", pid_flock_modes(holder.pid, self.lock))
        child = subprocess.Popen([sys.executable, "-c", ACQUIRE_CHILD, str(self.lock)],
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                 text=True, env=self.env)
        self.addCleanup(stop, child)
        waiting = child.stderr.readline()
        self.assertIn(f"waiting for {self.lock}; holder diagnostics pending", waiting)
        time.sleep(0.5)
        self.assertIsNone(child.poll(), "the acquire must wait for an unrelated holder")
        stop(holder)
        out, _ = child.communicate(timeout=TIMEOUT)
        self.assertEqual(child.returncode, 0)
        self.assertEqual(out.strip(), "acquired")

    def test_the_marker_is_set_only_while_held(self):
        environ = helper_env()
        with contextlib.redirect_stderr(io.StringIO()):
            with hold_heavy_lock(self.lock, environ=environ):
                self.assertEqual(environ[HELD_ENV], str(self.lock))
                with hold_heavy_lock(self.lock, environ=environ):  # re-entrant: no block
                    self.assertEqual(environ[HELD_ENV], str(self.lock))
            self.assertNotIn(HELD_ENV, environ)

    def test_nested_godot_under_exclusive_honors_raised_slot_cap(self):
        environ = helper_env()
        with contextlib.redirect_stderr(io.StringIO()):
            with hold_heavy_lock(self.lock, lock_class="exclusive", environ=environ) as outer:
                self.assertEqual(outer.slots, 3)
                child_env = {**environ, GODOT_SLOTS_ENV: "4"}
                with hold_heavy_lock(self.lock, lock_class="godot", slots=4,
                                     environ=child_env) as inner:
                    self.assertTrue(inner.nested)
                    self.assertEqual(inner.lock_class, "exclusive")
                    self.assertEqual(inner.slots, 4)
            # Negative control: a nested godot hold under a shared godot holder
            # stays bounded by the parent's granted slots.
            godot_env = helper_env()
            with hold_heavy_lock(self.lock, lock_class="godot", slots=2, environ=godot_env):
                child_env = {**godot_env, GODOT_SLOTS_ENV: "4"}
                with hold_heavy_lock(self.lock, lock_class="godot", slots=2,
                                     environ=child_env) as inner:
                    self.assertTrue(inner.nested)
                    self.assertEqual(inner.lock_class, "godot")
                    self.assertEqual(inner.slots, 2)

#: Under the lock: says `held`, then keeps it until its stdin closes.
HOLD_UNTIL_STDIN = 'import sys; print("held", flush=True); sys.stdin.readline()'

#: Under the lock: appends `argv[2]` to the order file `argv[1]`.
APPEND = 'import sys; open(sys.argv[1], "a").write(sys.argv[2] + "\\n")'

#: Takes `argv[1]` itself with hold_heavy_lock (priority from the environment),
#: then appends `argv[3]` to the order file `argv[2]`.
APPEND_UNDER_HOLD = f"""
import sys
sys.path.insert(0, {str(TOOLS)!r})
from heavy_lock import hold_heavy_lock
with hold_heavy_lock(sys.argv[1]):
    open(sys.argv[2], "a").write(sys.argv[3] + "\\n")
"""

#: Asks for `argv[2]` under whatever holds `argv[1]`; prints what it got.
NESTED_REQUEST = f"""
import sys
sys.path.insert(0, {str(TOOLS)!r})
from heavy_lock import hold_heavy_lock
with hold_heavy_lock(sys.argv[1], lock_class=sys.argv[2]) as hold:
    print(hold.lock_class, hold.slots, hold.nested, flush=True)
"""


def read_until(stream, needle, timeout=TIMEOUT):
    """Bytes from an unbuffered pipe up to and including `needle`, as text;
    fails rather than hangs when `needle` does not come within `timeout`."""
    deadline = time.monotonic() + timeout
    seen = b""
    while needle.encode() not in seen:
        remaining = deadline - time.monotonic()
        ready, _, _ = select.select([stream], [], [], max(remaining, 0))
        if not ready:
            raise AssertionError(f"{needle!r} did not arrive in {timeout} s; got {seen!r}")
        chunk = os.read(stream.fileno(), 4096)
        if not chunk:
            raise AssertionError(f"{needle!r} never arrived before EOF; got {seen!r}")
        seen += chunk
    return seen.decode()


def with_class(flags):
    """`flags` with `--class exclusive` added when they name no class."""
    return flags if "--class" in flags else ("--class", "exclusive", *flags)


class LockProcesses(unittest.TestCase):
    """Real holders and waiters on a temp lock. Each waiter appends its name to
    `self.order` while it holds the lock, so the file is the grant order."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        base = Path(tmp.name).resolve()
        self.lock = base / "build" / "continuation-heavy.lock"
        self.lock.parent.mkdir()
        self.order = base / "order.txt"
        self.env = {**clean_env(), HEAVY_LOCK_ENV: str(self.lock)}

    def spawn(self, argv, env=None):
        process = subprocess.Popen([sys.executable, *argv], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0,
                                   env={**self.env, **(env or {})})
        self.addCleanup(stop, process)
        self.addCleanup(process.stderr.close)
        self.addCleanup(process.stdin.close)
        return process

    def holder(self, lock_class="exclusive", env=None):
        """A `run --class` holder that has said `held`."""
        process = self.spawn([str(TOOLS / "heavy_lock.py"), "run", "--class", lock_class,
                              "--", sys.executable, "-c", HOLD_UNTIL_STDIN], env)
        read_until(process.stdout, "held")
        return process

    def waiter(self, name, *flags, env=None):
        """A `run` waiter that has printed its first waiting line (so it is queued)."""
        process = self.spawn([str(TOOLS / "heavy_lock.py"), "run", *with_class(flags), "--",
                              sys.executable, "-c", APPEND, str(self.order), name], env)
        process.first_line = read_until(process.stderr, "\n")
        return process

    def assert_pending_holder(self, waiter, holder, lock_class):
        self.assertIn("holder diagnostics pending", waiter.first_line)
        self.assertEqual(pid_lock_class(holder.pid, self.lock), lock_class)
        self.assertEqual(flock_state(self.lock),
                         "exclusive" if lock_class == "exclusive" else "shared")

    @staticmethod
    def release(process):
        process.stdin.close()
        process.wait(timeout=TIMEOUT)

    def granted(self):
        return self.order.read_text().split() if self.order.exists() else []

    def finish(self, *waiters):
        for process in waiters:
            self.assertEqual(process.wait(timeout=TIMEOUT), 0)
        return self.granted()

    def immediate(self, name, *flags, env=None):
        """A `run` that must finish without waiting: (exit code, stderr)."""
        done = subprocess.run(
            [sys.executable, str(TOOLS / "heavy_lock.py"), "run", *with_class(flags), "--",
             sys.executable, "-c", APPEND, str(self.order), name],
            capture_output=True, text=True, timeout=TIMEOUT, env={**self.env, **(env or {})})
        return done.returncode, done.stderr


class LockCliCase(LockProcesses):
    """CLI diagnostics stay separate from the wrapped command's output."""

    def run_build(self, *command, log=None):
        flags = [] if log is None else ["--log", log]
        return subprocess.run([sys.executable, TOOLS / "heavy_lock.py", "run", "--class",
                               "build", *flags, "--", *command], env=self.env,
                              capture_output=True, text=True, timeout=TIMEOUT)

    def test_logged_build_waits_live_and_holds_the_lock_only_during_the_child(self):
        holder = self.holder()
        log = self.lock.with_name("build log")
        log.write_text("previous run")
        probe = f"""
import fcntl, os, sys
from pathlib import Path
sys.path.insert(0, {str(TOOLS)!r})
from heavy_lock import HELD_ENV, HELD_CLASS_ENV
path = os.environ[HELD_ENV]
print(path, os.environ[HELD_CLASS_ENV], flush=True)
fd = os.open(path, os.O_RDONLY)
try:
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        state = "free"
    except BlockingIOError:
        fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
        fcntl.flock(fd, fcntl.LOCK_UN)
        state = "shared"
finally:
    os.close(fd)
ppid = os.getppid()
held_main = False
held_class = None
for name in os.listdir(f"/proc/{{ppid}}/fd"):
    try:
        target = os.readlink(f"/proc/{{ppid}}/fd/{{name}}")
        fdinfo = Path(f"/proc/{{ppid}}/fdinfo/{{name}}").read_text()
    except OSError:
        continue
    locks = [line[5:].split() for line in fdinfo.splitlines() if line.startswith("lock:")]
    modes = {{f[3] for f in locks if len(f) >= 4 and f[1] == "FLOCK" and f[2] == "ADVISORY"}}
    if not modes:
        continue
    if target == path and "READ" in modes:
        held_main = True
    elif target.startswith(path + ".class") or target.startswith(path + ".unit"):
        parts = Path(target).read_text().split()
        if len(parts) >= 2:
            held_class = parts[1]
print(ppid, state, held_main, held_class, file=sys.stderr)
sys.exit(23)
"""
        child = self.spawn([TOOLS / "heavy_lock.py", "run", "--class", "build", "--log",
                            log, "--", sys.executable, "-c", probe])
        self.assertIn(f"waiting for {self.lock}", read_until(child.stderr, "\n"))
        self.assertEqual(log.read_text(), "previous run")
        self.release(holder)
        out, err = child.communicate(timeout=TIMEOUT)
        self.assertEqual((child.returncode, out, err), (23, b"", b""))
        self.assertEqual(log.read_text(), f"{self.lock} build\n{child.pid} shared True build\n")
        self.assertEqual(flock_state(self.lock), "free")

    def test_refused_build_leaves_the_log_untouched(self):
        log = self.lock.with_name("build.log")
        with hold_heavy_lock(self.lock, environ=self.env, lock_class="python"):
            done = self.run_build(sys.executable, "-c", "print('ran')", log=log)
        self.assertEqual(done.returncode, EXIT_HELD_BY_PARENT)
        self.assertIn("python-class holder", done.stderr)
        self.assertFalse(log.exists())

    def test_log_open_failure_is_not_a_command_spawn_failure(self):
        log = self.lock.parent / "absent" / "build.log"
        done = self.run_build(sys.executable, "-c", APPEND, self.order, "ran", log=log)
        self.assertEqual(done.returncode, 1)
        self.assertIn(str(log), done.stderr)
        self.assertNotIn("Traceback", done.stderr)
        self.assertEqual(self.granted(), [])
        self.assertEqual(flock_state(self.lock), "free")

    def test_without_log_the_child_keeps_both_streams_and_its_exit_code(self):
        done = self.run_build(sys.executable, "-c",
                              "import sys; print('out'); print('err', file=sys.stderr); sys.exit(7)")
        self.assertEqual((done.returncode, done.stdout, done.stderr), (7, "out\n", "err\n"))

    def test_signal_and_spawn_errors_use_shell_exit_codes(self):
        missing = self.lock.with_name("missing")
        denied = self.lock.with_name("nonexecutable")
        denied.touch()
        for log in (None, self.lock.with_name("build.log")):
            with self.subTest(log=log):
                done = self.run_build(sys.executable, "-c",
                                      "import os, signal; os.kill(os.getpid(), signal.SIGTERM)",
                                      log=log)
                self.assertEqual(done.returncode, 128 + signal.SIGTERM, done.stderr)
            for command, code in ((missing, 127), (denied, 126)):
                with self.subTest(command=command, log=log):
                    done = self.run_build(command, log=log)
                    self.assertEqual(done.returncode, code, done.stderr)
                    self.assertIn(str(command), done.stderr)
                    self.assertNotIn("Traceback", done.stderr)
                    self.assertEqual(flock_state(self.lock), "free")


class QueueCase(LockProcesses):
    """The queue, the godot class and the slot cap; see LockProcesses."""

    def test_run_without_a_class_prints_the_classes_and_runs_nothing(self):
        done = subprocess.run(
            [sys.executable, str(TOOLS / "heavy_lock.py"), "run", "--",
             sys.executable, "-c", APPEND, str(self.order), "classless"],
            capture_output=True, text=True, timeout=TIMEOUT, env=self.env)
        self.assertEqual(done.returncode, 2, done.stderr)
        for name in heavy_lock_module.LOCK_CLASSES:
            self.assertIn(f"  {name} ", done.stderr)
        self.assertEqual(self.granted(), [])
        self.assertFalse(self.lock.exists(), "nothing was taken")

    def test_negative_control_the_same_run_with_a_class_runs(self):
        code, stderr = self.immediate("classed", "--class", "exclusive")
        self.assertEqual(code, 0, stderr)
        self.assertEqual(self.granted(), ["classed"])

    def acquisition_order(self, *second_flags, second_env=None):
        """Holder, then waiter `first`, then waiter `second`; release; the grant order."""
        holder = self.holder()
        first = self.waiter("first")
        self.assert_pending_holder(first, holder, "exclusive")
        second = self.waiter("second", *second_flags, env=second_env)
        self.assertEqual(self.granted(), [], "a holder is never preempted")
        self.release(holder)
        return self.finish(first, second)

    def assert_priority_first(self, order):
        self.assertEqual(order, ["second", "first"])

    def test_a_priority_waiter_acquires_before_an_earlier_normal_waiter(self):
        self.assert_priority_first(self.acquisition_order("--priority"))

    def test_negative_control_without_the_flag_arrival_order_holds(self):
        order = self.acquisition_order()
        self.assertEqual(order, ["first", "second"])
        with self.assertRaises(AssertionError):
            self.assert_priority_first(order)

    def test_the_environment_form_marks_hold_heavy_lock_as_priority(self):
        holder = self.holder()
        first = self.waiter("first")
        second = self.spawn(["-c", APPEND_UNDER_HOLD, str(self.lock), str(self.order), "second"],
                            env={PRIORITY_ENV: "1"})
        self.assertIn("this waiter: exclusive, priority", read_until(second.stderr, "\n"))
        self.release(holder)
        self.assert_priority_first(self.finish(first, second))

    def test_a_waiter_names_the_holder_and_the_priority_waiters_ahead(self):
        holder = self.holder()
        first = self.waiter("first")
        self.assertIn("0 waiter(s) ahead, 0 of them priority", first.first_line)
        second = self.waiter("second", "--priority")
        self.assertIn("0 waiter(s) ahead", second.first_line)
        # The earlier waiter reprints when a priority waiter queues ahead of it.
        line = read_until(first.stderr, "1 waiter(s) ahead, 1 of them priority")
        self.assertIn("holder diagnostics pending", line.splitlines()[-1])
        self.release(holder)
        self.finish(first, second)

    def test_godot_holders_share_the_machine_up_to_the_cap(self):
        cap = {GODOT_SLOTS_ENV: "2"}
        one, two = self.holder("godot", cap), self.holder("godot", cap)  # both at once
        third = self.waiter("third", "--class", "godot", env=cap)
        self.assert_pending_holder(third, one, "godot")
        exclusive = self.waiter("exclusive", env=cap)
        self.release(one)
        self.assertEqual(third.wait(timeout=TIMEOUT), 0)
        self.assertEqual(self.granted(), ["third"], "a godot holder excludes an exclusive run")
        self.release(two)
        self.assertEqual(self.finish(exclusive), ["third", "exclusive"])

    def test_negative_control_a_larger_cap_admits_the_third_godot_holder(self):
        cap = {GODOT_SLOTS_ENV: "3"}
        for _ in range(3):
            self.holder("godot", cap)  # fails (no `held`) if the third had to wait

    def test_an_exclusive_holder_excludes_godot_runs(self):
        holder = self.holder()
        godot = self.waiter("godot", "--class", "godot")
        self.assert_pending_holder(godot, holder, "exclusive")
        self.assertEqual(self.granted(), [])
        self.release(holder)
        self.assertEqual(self.finish(godot), ["godot"])

    def kernel_waiters(self):
        """PIDs blocked in flock(2) on the lock file (`->` lines in /proc/locks),
        matched by device and inode (an inode number repeats across file systems)."""
        inode = os.stat(self.lock).st_ino
        devices = _lock_devices(self.lock)
        pids = []
        for line in Path("/proc/locks").read_text().splitlines():
            fields = line.split()
            if len(fields) > 6 and fields[1] == "->":
                major, minor, node = fields[6].split(":")
                if int(node) == inode and (int(major, 16), int(minor, 16)) in devices:
                    pids.append(int(fields[5]))
        return pids

    def test_the_head_waits_in_the_kernel_like_a_raw_flock_waiter(self):
        """So a release wakes it together with any raw flock(1) waiter, instead
        of the raw waiter winning every race against a poll."""
        holder = self.holder()
        first = self.waiter("first")
        second = self.waiter("second")
        blocked = False
        for _ in range(150):  # bounded: 30 s for the head's blocker to enter flock(2)
            blocked = first.pid in self.kernel_waiters()
            if blocked:  # a later read may skip it (#204), so this one counts
                break
            time.sleep(0.2)
        self.assertTrue(blocked, "the head never blocked in flock(2)")
        self.assertNotIn(second.pid, self.kernel_waiters(), "only the head blocks")
        self.release(holder)
        self.assertEqual(self.finish(first, second), ["first", "second"])

    def test_a_godot_arrival_queues_behind_a_waiting_exclusive_run(self):
        """A stream of godot runs cannot starve an exclusive waiter: a godot
        request that could share the current holders still queues behind it."""
        godot = self.holder("godot")
        exclusive = self.waiter("exclusive")
        later = self.waiter("later", "--class", "godot")  # fails here if it jumped the queue
        self.assertIn("1 waiter(s) ahead", later.first_line)
        self.release(godot)
        self.assertEqual(self.finish(exclusive, later), ["exclusive", "later"])

    def test_a_stray_file_in_the_queue_is_ignored_and_kept(self):
        queue = Path(f"{self.lock}.queue")
        queue.mkdir()
        for stray in ("notes.txt", "1-abc", "0-000000000001-1-unknown"):
            (queue / stray).write_text("not a waiter\n")
        holder = self.holder()
        waiter = self.waiter("waiter")
        self.release(holder)
        self.assertEqual(self.finish(waiter), ["waiter"])
        self.assertEqual(sorted(path.name for path in queue.iterdir()),
                         ["0-000000000001-1-unknown", "1-abc", "notes.txt"])

    def test_a_held_slot_beyond_this_cap_is_refused(self):
        """Another process runs with a larger PSIV_GODOT_SLOTS (it holds slot 3)."""
        slot = self.spawn(["-c", HOLDER_SLOT, f"{self.lock}.godot3"])
        read_until(slot.stdout, "held")
        done = subprocess.run(
            [sys.executable, str(TOOLS / "heavy_lock.py"), "run", "--class", "godot", "--",
             sys.executable, "-c", APPEND, str(self.order), "small-cap"],
            capture_output=True, text=True, timeout=TIMEOUT,
            env={**self.env, GODOT_SLOTS_ENV: "3"})
        self.assertEqual(done.returncode, EXIT_HELD_BY_PARENT, done.stderr)
        self.assertIn("every process must use the same value", done.stderr)
        self.assertEqual(self.granted(), [])

    def test_negative_control_the_same_cap_as_the_slot_holder_proceeds(self):
        slot = self.spawn(["-c", HOLDER_SLOT, f"{self.lock}.godot3"])
        read_until(slot.stdout, "held")
        done = subprocess.run(
            [sys.executable, str(TOOLS / "heavy_lock.py"), "run", "--class", "godot", "--",
             sys.executable, "-c", APPEND, str(self.order), "same-cap"],
            capture_output=True, text=True, timeout=TIMEOUT,
            env={**self.env, GODOT_SLOTS_ENV: "4"})
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.granted(), ["same-cap"])

    def godot_arrival(self, cap):
        return subprocess.run(
            [sys.executable, str(TOOLS / "heavy_lock.py"), "run", "--class", "godot", "--",
             sys.executable, "-c", APPEND, str(self.order), f"cap-{cap}"],
            capture_output=True, text=True, timeout=TIMEOUT,
            env={**self.env, GODOT_SLOTS_ENV: cap})

    def test_a_larger_cap_arrival_is_refused_by_the_cap_a_holder_recorded(self):
        self.holder("godot", {GODOT_SLOTS_ENV: "3"})  # records 3 in its slot file
        done = self.godot_arrival("5")
        self.assertEqual(done.returncode, EXIT_HELD_BY_PARENT, done.stderr)
        self.assertIn(f"{GODOT_SLOTS_ENV}=3, this one has 5", done.stderr)
        self.assertEqual(self.granted(), [])

    def test_negative_control_an_arrival_with_the_holders_cap_proceeds(self):
        self.holder("godot", {GODOT_SLOTS_ENV: "3"})
        done = self.godot_arrival("3")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.granted(), ["cap-3"])

    def test_a_killed_waiter_does_not_block_the_queue(self):
        holder = self.holder()
        dead = self.waiter("dead")
        dead.send_signal(signal.SIGKILL)
        dead.wait(timeout=TIMEOUT)
        alive = self.waiter("alive")
        self.assertIn("0 waiter(s) ahead", alive.first_line)
        self.release(holder)
        self.assertEqual(self.finish(alive), ["alive"])

    def test_an_exclusive_request_under_a_godot_holder_is_refused(self):
        done = subprocess.run(
            [sys.executable, str(TOOLS / "heavy_lock.py"), "run", "--class", "godot", "--",
             sys.executable, "-c", NESTED_REQUEST, str(self.lock), "exclusive"],
            capture_output=True, text=True, timeout=TIMEOUT, env=self.env)
        self.assertEqual(done.returncode, EXIT_HELD_BY_PARENT, done.stdout + done.stderr)
        self.assertIn("an exclusive run was started under a godot-class holder", done.stderr)
        self.assertIn("run it under an exclusive holder or on its own", done.stderr)

    def test_a_godot_request_under_an_exclusive_holder_gets_every_slot(self):
        done = subprocess.run(
            [sys.executable, str(TOOLS / "heavy_lock.py"), "run", "--class", "exclusive", "--",
             sys.executable, "-c", NESTED_REQUEST, str(self.lock), "godot"],
            capture_output=True, text=True, timeout=TIMEOUT,
            env={**self.env, GODOT_SLOTS_ENV: "4"})
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(done.stdout.split(), ["exclusive", "4", "True"])

    def test_raw_flock_parent_names_only_an_unmarked_ancestor(self):
        probe = (f"import os, sys; os.execv(sys.executable, "
                 f"[sys.executable, {str(TOOLS / 'heavy_lock.py')!r}, 'check-parent'])")
        raw = subprocess.run([sys.executable, "-c", RAW_FLOCK_PARENT_PRINT, str(self.lock),
                              probe], capture_output=True, text=True, timeout=TIMEOUT,
                             env=self.env)
        parent_pid = raw.stdout.strip()
        self.assertEqual(raw.returncode, EXIT_HELD_BY_PARENT, raw.stdout + raw.stderr)
        self.assertTrue(parent_pid.isdigit(), raw.stdout)
        self.assertIn(f"already held by your parent pid {parent_pid}", raw.stderr)
        self.assertIn(str(self.lock), raw.stderr)
        marked = subprocess.run([sys.executable, str(TOOLS / "heavy_lock.py"), "run",
                                 "--class", "exclusive", "--",
                                 sys.executable, str(TOOLS / "heavy_lock.py"), "check-parent"],
                                capture_output=True, text=True, timeout=TIMEOUT, env=self.env)
        self.assertEqual((marked.returncode, marked.stdout, marked.stderr), (0, "", ""))
        free = subprocess.run([sys.executable, str(TOOLS / "heavy_lock.py"), "check-parent"],
                              capture_output=True, text=True, timeout=TIMEOUT, env=self.env)
        self.assertEqual((free.returncode, free.stdout, free.stderr), (0, "", ""))


#: Holds the slot file `argv[1]` (as a godot holder would), says `held`,
#: and keeps it until stdin closes.
HOLDER_SLOT = """
import fcntl, sys
held = open(sys.argv[1], "a")
fcntl.flock(held, fcntl.LOCK_EX)
print("held", flush=True)
sys.stdin.readline()
"""

#: RAW_FLOCK_PARENT, but printing its own pid before running the probe child.
RAW_FLOCK_PARENT_PRINT = """
import fcntl, os, subprocess, sys
held = open(sys.argv[1], "a")
fcntl.flock(held, fcntl.LOCK_EX)
print(os.getpid(), flush=True)
sys.exit(subprocess.run([sys.executable, "-c", sys.argv[2], sys.argv[1]]).returncode)
"""


if __name__ == "__main__":
    unittest.main()
