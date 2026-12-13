"""Contract tests for the thin `tools/heavy_lock.py` Rust CLI adapter.

Uses disposable stand-in `PSIV_GATE_BINARY` executables in temporary directories
(including real AF_UNIX SOCK_SEQPACKET + SCM_RIGHTS grant senders) so the suite
runs fast without Cargo, Rust builds, or private inputs.
"""

from __future__ import annotations

import errno
import fcntl
import io
import json
import importlib.util
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock

from tools import heavy_lock
from tools.gate_binary import GATE_BINARY_ENV
from tools.heavy_lock import (
    BUILD,
    EXCLUSIVE,
    EXIT_HELD_BY_PARENT,
    EXTENSION,
    GODOT,
    GODOT_SLOTS_ENV,
    HEAVY_LOCK_ENV,
    HELD_CLASS_ENV,
    HELD_ENV,
    HELD_SLOTS_ENV,
    LOCK_CLASSES,
    PACK,
    PRIORITY_ENV,
    PYTHON,
    RUNNER_WAIT_ENV,
    UNITS_ENV,
    Hold,
    gate_lock_path,
    godot_slots,
    heavy_lock_path,
    hold_heavy_lock,
)
from tools.lock_transport import ChildExitError, ProtocolError

REPO_ROOT = Path(__file__).resolve().parents[1]
TOOLS_DIR = REPO_ROOT / "tools"
HEAVY_LOCK_SCRIPT = TOOLS_DIR / "heavy_lock.py"


def _write_executable(path: Path, body: str) -> Path:
    path.write_text(f"#!{sys.executable}\n{textwrap.dedent(body)}", encoding="utf-8")
    path.chmod(0o755)
    return path


def _open_fds() -> set[int]:
    return {int(name) for name in os.listdir("/proc/self/fd") if name.isdigit()}


def _is_fd_closed(fd: int) -> bool:
    try:
        os.fstat(fd)
    except OSError as exc:
        return exc.errno == errno.EBADF
    return False


def _can_flock_exclusive(path: Path) -> bool:
    fd = os.open(path, os.O_RDWR | os.O_CREAT, 0o644)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return False
        return True
    finally:
        os.close(fd)


#: Stand-in `psiv-gate` implementing `lock`, `lock --gate`, `lock slots`, and
#: `lock acquire` over real SOCK_SEQPACKET + SCM_RIGHTS with configurable modes.
_STANDIN_LOCK_HELPER = r"""
import array
import fcntl
import json
import os
import socket
import sys
from pathlib import Path

args = sys.argv[1:]
if not args or args[0] != "lock":
    print(f"unexpected top-level args: {args!r}", file=sys.stderr)
    sys.exit(2)

record_path = os.environ.get("STANDIN_RECORD")
if record_path:
    Path(record_path).write_text(
        json.dumps({
            "pid": os.getpid(),
            "argv": sys.argv,
            "cwd": os.getcwd(),
            "env": {
                "PSIV_HEAVY_LOCK": os.environ.get("PSIV_HEAVY_LOCK"),
                "PSIV_HEAVY_LOCK_HELD": os.environ.get("PSIV_HEAVY_LOCK_HELD"),
                "PSIV_HEAVY_LOCK_CLASS": os.environ.get("PSIV_HEAVY_LOCK_CLASS"),
                "PSIV_HEAVY_LOCK_SLOTS": os.environ.get("PSIV_HEAVY_LOCK_SLOTS"),
                "PSIV_LOCK_PRIORITY": os.environ.get("PSIV_LOCK_PRIORITY"),
                "PSIV_GODOT_SLOTS": os.environ.get("PSIV_GODOT_SLOTS"),
            },
        }),
        encoding="utf-8",
    )

sub = args[1:]

if sub == []:
    mode = os.environ.get("STANDIN_PATH_MODE", "ok")
    if mode == "fail":
        print("path lookup refused", file=sys.stderr)
        sys.exit(2)
    if mode == "raw":
        sys.stdout.buffer.write(os.environ["STANDIN_RAW_STDOUT"].encode("utf-8", "surrogateescape"))
        sys.stdout.buffer.flush()
        sys.exit(0)
    override = os.environ.get("PSIV_HEAVY_LOCK")
    out = override if override else str(Path.cwd() / "build" / "continuation-heavy.lock")
    sys.stdout.buffer.write(os.fsencode(out) + b"\n")
    sys.stdout.buffer.flush()
    sys.exit(0)

if sub == ["--gate"]:
    mode = os.environ.get("STANDIN_GATE_MODE", "ok")
    if mode == "fail":
        print("gate path refused", file=sys.stderr)
        sys.exit(2)
    if mode == "raw":
        sys.stdout.buffer.write(os.environ["STANDIN_RAW_STDOUT"].encode("utf-8", "surrogateescape"))
        sys.stdout.buffer.flush()
        sys.exit(0)
    out = str(Path.cwd() / "build" / "gate" / ".lock")
    sys.stdout.buffer.write(os.fsencode(out) + b"\n")
    sys.stdout.buffer.flush()
    sys.exit(0)

if sub == ["slots"]:
    mode = os.environ.get("STANDIN_SLOTS_MODE", "ok")
    if mode == "fail":
        print("PSIV_GODOT_SLOTS=0: need at least one slot", file=sys.stderr)
        sys.exit(2)
    if mode == "raw":
        sys.stdout.buffer.write(os.environ["STANDIN_RAW_STDOUT"].encode("utf-8", "surrogateescape"))
        sys.stdout.buffer.flush()
        sys.exit(0)
    raw = os.environ.get("PSIV_GODOT_SLOTS", "3")
    sys.stdout.write(f"{raw}\n")
    sys.stdout.flush()
    sys.exit(0)

if sub[:1] == ["acquire"]:
    sock_fd = int(sub[-1])
    sock = socket.socket(fileno=sock_fd)
    try:
        mode = os.environ.get("STANDIN_ACQUIRE_MODE", "ok")
        if mode == "refuse":
            print(os.environ.get("STANDIN_DIAG", "heavy lock refused by parent"), file=sys.stderr, flush=True)
            sys.exit(2)
        if mode == "exit1":
            print("unexpected internal failure", file=sys.stderr, flush=True)
            sys.exit(1)
        if mode == "bad_json":
            sock.sendmsg([b"{not-json"])
            sys.exit(0)

        flags = sub[1:-1]
        lock_class = flags[flags.index("--class") + 1]
        slots = int(flags[flags.index("--slots") + 1]) if "--slots" in flags else 1
        cap = int(os.environ.get("PSIV_GODOT_SLOTS", "3"))

        raw_lock = os.environ.get("PSIV_HEAVY_LOCK") or str(Path.cwd() / "build" / "continuation-heavy.lock")
        lock_path = Path(raw_lock)
        lock_path.parent.mkdir(parents=True, exist_ok=True)
        resolved = lock_path.resolve()

        if mode == "non_nested_zero_fds":
            grant = {
                "path": str(resolved),
                "class": lock_class,
                "slots": cap if lock_class == "exclusive" else slots,
                "nested": False,
                "count": 0,
            }
            sock.sendmsg([json.dumps(grant).encode("utf-8")])
            sys.exit(0)

        if mode in ("nested_with_fd", "bad_class_with_fd", "grant_then_exit2"):
            fd = os.open(resolved, os.O_RDWR | os.O_CREAT, 0o644)
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                grant = {
                    "path": str(resolved),
                    "class": "bogus" if mode == "bad_class_with_fd" else lock_class,
                    "slots": cap,
                    "nested": mode == "nested_with_fd",
                    "count": 1,
                }
                sock.sendmsg(
                    [json.dumps(grant).encode("utf-8")],
                    [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [fd]))],
                )
            finally:
                os.close(fd)
            sys.exit(2 if mode == "grant_then_exit2" else 0)

        if os.environ.get("PSIV_HEAVY_LOCK_HELD") == str(resolved):
            outer_class = os.environ.get("PSIV_HEAVY_LOCK_CLASS") or "exclusive"
            outer_slots = int(os.environ.get("PSIV_HEAVY_LOCK_SLOTS") or str(cap))
            if outer_class != "exclusive" and outer_class != lock_class:
                print(
                    f"heavy lock {resolved}: a {lock_class} run was started under a {outer_class}-class holder",
                    file=sys.stderr,
                    flush=True,
                )
                sys.exit(2)
            grant = {
                "path": str(resolved),
                "class": outer_class,
                "slots": outer_slots,
                "nested": True,
                "count": 0,
            }
            sock.sendmsg([json.dumps(grant).encode("utf-8")])
            sys.exit(0)

        fd_count = int(os.environ.get("STANDIN_FD_COUNT", "1"))
        opened = []
        try:
            for idx in range(fd_count):
                target = resolved if idx == 0 else Path(f"{resolved}.extra{idx}")
                fd = os.open(target, os.O_RDWR | os.O_CREAT, 0o644)
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                opened.append(fd)
            granted_slots = cap if lock_class == "exclusive" else (slots if lock_class == "godot" else 0)
            grant = {
                "path": str(resolved),
                "class": lock_class,
                "slots": granted_slots,
                "nested": False,
                "count": len(opened),
            }
            sock.sendmsg(
                [json.dumps(grant).encode("utf-8")],
                [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", opened))],
            )
            if os.environ.get("STANDIN_WAIT_MSG"):
                print(os.environ["STANDIN_WAIT_MSG"], file=sys.stderr, flush=True)
        finally:
            for fd in opened:
                os.close(fd)
        sys.exit(0)
    finally:
        sock.close()

print(f"unknown lock subcommand: {sub!r}", file=sys.stderr)
sys.exit(2)
"""


@unittest.skipUnless(sys.platform == "linux", "heavy lock transport requires Linux")
class ImportAndApiTests(unittest.TestCase):
    def test_preserved_constants_and_hold_signature(self) -> None:
        self.assertEqual(HEAVY_LOCK_ENV, "PSIV_HEAVY_LOCK")
        self.assertEqual(HELD_ENV, "PSIV_HEAVY_LOCK_HELD")
        self.assertEqual(HELD_CLASS_ENV, "PSIV_HEAVY_LOCK_CLASS")
        self.assertEqual(HELD_SLOTS_ENV, "PSIV_HEAVY_LOCK_SLOTS")
        self.assertEqual(PRIORITY_ENV, "PSIV_LOCK_PRIORITY")
        self.assertEqual(GODOT_SLOTS_ENV, "PSIV_GODOT_SLOTS")
        self.assertEqual(UNITS_ENV, "PSIV_LOCK_UNITS")
        self.assertEqual(RUNNER_WAIT_ENV, "PROJ_WAIT_DIR")
        self.assertEqual(EXIT_HELD_BY_PARENT, 2)
        self.assertEqual(
            LOCK_CLASSES,
            (EXCLUSIVE, GODOT, BUILD, EXTENSION, PYTHON, PACK),
        )

        hold = Hold(Path("/tmp/heavy.lock"), EXCLUSIVE, 3, nested=False)
        self.assertEqual(hold.handles, ())
        with self.assertRaises(AttributeError):
            hold.nested = True  # type: ignore[misc]
        with_fds = Hold(Path("/tmp/heavy.lock"), GODOT, 2, False, handles=(7, 8))
        self.assertEqual(with_fds.handles, (7, 8))

    def test_obsolete_cli_module_removed(self) -> None:
        self.assertIsNone(importlib.util.find_spec("tools.heavy_lock_cli"))

    def test_bare_module_import_works_without_tools_package_on_sys_path(self) -> None:
        with tempfile.TemporaryDirectory(prefix="gate-lock-bare-") as tmp:
            root = Path(tmp)
            standin = _write_executable(root / "psiv-gate", _STANDIN_LOCK_HELPER)
            lock_file = root / "bare.lock"
            code = textwrap.dedent(f"""
                import sys
                from pathlib import Path
                sys.path.insert(0, {str(TOOLS_DIR)!r})
                import heavy_lock
                assert heavy_lock.LOCK_CLASSES[0] == "exclusive"
                assert heavy_lock.godot_slots() == 4
                assert heavy_lock.heavy_lock_path(start={str(root)!r}) == Path({str(lock_file)!r})
                with heavy_lock.hold_heavy_lock(lock_class=heavy_lock.GODOT, slots=2) as hold:
                    assert not hold.nested
                    assert hold.slots == 2
                    assert len(hold.handles) == 1
            """)
            completed = subprocess.run(
                [sys.executable, "-I", "-c", code],
                cwd="/tmp",
                env={
                    "PATH": os.environ.get("PATH", ""),
                    GATE_BINARY_ENV: str(standin),
                    GODOT_SLOTS_ENV: "4",
                    HEAVY_LOCK_ENV: str(lock_file),
                },
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(completed.returncode, 0, completed.stderr)


@unittest.skipUnless(sys.platform == "linux", "heavy lock transport requires Linux")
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
                    "godot",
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
                ["lock", "run", "--priority", "--class", "godot", "--", "echo", "--class"],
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


@unittest.skipUnless(sys.platform == "linux", "heavy lock transport requires Linux")
class QueryHelperTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="gate-lock-query-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.standin = _write_executable(self.root / "psiv-gate", _STANDIN_LOCK_HELPER)
        self.record = self.root / "record.json"

    def _env(self, **extra: str) -> dict[str, str]:
        return {
            "PATH": os.environ.get("PATH", ""),
            GATE_BINARY_ENV: str(self.standin),
            "STANDIN_RECORD": str(self.record),
            **extra,
        }

    def test_heavy_and_gate_paths_pass_cwd_start_and_preserve_spaces(self) -> None:
        work = self.root / "dir with spaces"
        work.mkdir()
        env = self._env()

        heavy = heavy_lock_path(start=work, environ=env)
        self.assertEqual(heavy, work / "build" / "continuation-heavy.lock")
        recorded = json.loads(self.record.read_text(encoding="utf-8"))
        self.assertEqual(recorded["cwd"], str(work))
        self.assertEqual(recorded["argv"][1:], ["lock"])

        gate = gate_lock_path(start=work, environ=env)
        self.assertEqual(gate, work / "build" / "gate" / ".lock")
        recorded = json.loads(self.record.read_text(encoding="utf-8"))
        self.assertEqual(recorded["cwd"], str(work))
        self.assertEqual(recorded["argv"][1:], ["lock", "--gate"])

    def test_godot_slots_queries_lock_slots(self) -> None:
        env = self._env(**{GODOT_SLOTS_ENV: "5"})
        self.assertEqual(godot_slots(environ=env), 5)
        recorded = json.loads(self.record.read_text(encoding="utf-8"))
        self.assertEqual(recorded["argv"][1:], ["lock", "slots"])

    def test_query_nonzero_exit_raises_value_error_with_diagnostic(self) -> None:
        with self.assertRaisesRegex(ValueError, "path lookup refused"):
            heavy_lock_path(environ=self._env(STANDIN_PATH_MODE="fail"))
        with self.assertRaisesRegex(ValueError, "gate path refused"):
            gate_lock_path(environ=self._env(STANDIN_GATE_MODE="fail"))
        with self.assertRaisesRegex(ValueError, "need at least one slot"):
            godot_slots(environ=self._env(STANDIN_SLOTS_MODE="fail"))

    def test_query_malformed_outputs_rejected(self) -> None:
        for bad_path in ("", "\n", "/no/newline", "/a\n/b\n", "/has\x00nul\n"):
            with self.subTest(bad_path=bad_path):
                with self.assertRaises(ValueError):
                    heavy_lock_path(
                        environ=self._env(STANDIN_PATH_MODE="raw", STANDIN_RAW_STDOUT=bad_path)
                    )
                with self.assertRaises(ValueError):
                    gate_lock_path(
                        environ=self._env(STANDIN_GATE_MODE="raw", STANDIN_RAW_STDOUT=bad_path)
                    )

        for bad_slots in ("", "\n", "0\n", "-1\n", "+3\n", "3", " 3\n", "3 \n", "3\n4\n", "abc\n"):
            with self.subTest(bad_slots=bad_slots):
                with self.assertRaises(ValueError):
                    godot_slots(
                        environ=self._env(STANDIN_SLOTS_MODE="raw", STANDIN_RAW_STDOUT=bad_slots)
                    )

    def test_query_unavailable_binary_raises_value_error_without_fallback(self) -> None:
        bad_env = {GATE_BINARY_ENV: str(self.root / "missing-binary")}
        with self.assertRaises(ValueError):
            heavy_lock_path(environ=bad_env)
        with self.assertRaises(ValueError):
            gate_lock_path(environ=bad_env)
        with self.assertRaises(ValueError):
            godot_slots(environ=bad_env)


@unittest.skipUnless(sys.platform == "linux", "heavy lock transport requires Linux")
class HoldHeavyLockTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="gate-lock-hold-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.standin = _write_executable(self.root / "psiv-gate", _STANDIN_LOCK_HELPER)
        self.record = self.root / "record.json"
        self.lock_file = self.root / "locks" / "heavy.lock"

    def _env(self, **extra: str) -> dict[str, str]:
        return {
            "PATH": os.environ.get("PATH", ""),
            GATE_BINARY_ENV: str(self.standin),
            "STANDIN_RECORD": str(self.record),
            **extra,
        }

    def test_fresh_hold_keeps_live_flocked_fds_sets_markers_and_cleans_up(self) -> None:
        before_fds = _open_fds()
        env = self._env(STANDIN_FD_COUNT="3")
        with hold_heavy_lock(self.lock_file, environ=env, lock_class=EXCLUSIVE) as hold:
            self.assertIsInstance(hold, Hold)
            self.assertFalse(hold.nested)
            self.assertEqual(hold.lock_class, EXCLUSIVE)
            self.assertEqual(hold.slots, 3)
            self.assertEqual(hold.path, self.lock_file.resolve())
            self.assertEqual(len(hold.handles), 3)
            for fd in hold.handles:
                self.assertIsInstance(fd, int)
                self.assertFalse(os.get_inheritable(fd))
                self.assertFalse(_is_fd_closed(fd))
            self.assertFalse(_can_flock_exclusive(self.lock_file))
            self.assertFalse(_can_flock_exclusive(Path(f"{self.lock_file.resolve()}.extra1")))
            self.assertFalse(_can_flock_exclusive(Path(f"{self.lock_file.resolve()}.extra2")))
            self.assertEqual(env[HELD_ENV], str(self.lock_file.resolve()))
            self.assertEqual(env[HELD_CLASS_ENV], EXCLUSIVE)
            self.assertEqual(env[HELD_SLOTS_ENV], "3")
            self.assertNotIn(HEAVY_LOCK_ENV, env)

        for fd in hold.handles:
            self.assertTrue(_is_fd_closed(fd))
        self.assertTrue(_can_flock_exclusive(self.lock_file))
        self.assertTrue(_can_flock_exclusive(Path(f"{self.lock_file.resolve()}.extra1")))
        self.assertTrue(_can_flock_exclusive(Path(f"{self.lock_file.resolve()}.extra2")))
        self.assertNotIn(HELD_ENV, env)
        self.assertNotIn(HELD_CLASS_ENV, env)
        self.assertNotIn(HELD_SLOTS_ENV, env)
        self.assertEqual(_open_fds(), before_fds)

    def test_acquire_argv_flags_for_class_slots_priority_and_gate(self) -> None:
        env = self._env(**{PRIORITY_ENV: "1"})

        with hold_heavy_lock(self.lock_file, environ=env, lock_class=GODOT, slots=2):
            rec = json.loads(self.record.read_text(encoding="utf-8"))
            self.assertEqual(rec["argv"][1:-1], ["lock", "acquire", "--class", "godot", "--slots", "2"])
            self.assertEqual(rec["env"][PRIORITY_ENV], "1")

        # --slots must only be passed for godot.
        with hold_heavy_lock(self.lock_file, environ=env, lock_class=BUILD, slots=2, priority=True):
            rec = json.loads(self.record.read_text(encoding="utf-8"))
            self.assertEqual(rec["argv"][1:-1], ["lock", "acquire", "--class", "build", "--priority"])

        # Explicit priority=False clears PSIV_LOCK_PRIORITY only in helper env.
        with hold_heavy_lock(self.lock_file, environ=env, lock_class=BUILD, priority=False):
            rec = json.loads(self.record.read_text(encoding="utf-8"))
            self.assertEqual(rec["argv"][1:-1], ["lock", "acquire", "--class", "build"])
            self.assertIsNone(rec["env"][PRIORITY_ENV])
            self.assertEqual(env[PRIORITY_ENV], "1")
        self.assertEqual(env[PRIORITY_ENV], "1")

        # --gate is only passed for rank-0 full gate.
        with hold_heavy_lock(self.lock_file, environ=env, lock_class=EXCLUSIVE, gate=True):
            rec = json.loads(self.record.read_text(encoding="utf-8"))
            self.assertEqual(rec["argv"][1:-1], ["lock", "acquire", "--class", "exclusive", "--gate"])

        with hold_heavy_lock(self.lock_file, environ=env, lock_class=EXCLUSIVE, gate=False):
            rec = json.loads(self.record.read_text(encoding="utf-8"))
            self.assertEqual(rec["argv"][1:-1], ["lock", "acquire", "--class", "exclusive"])

    def test_explicit_path_overrides_helper_env_without_mutating_caller_override(self) -> None:
        caller_lock = self.root / "caller.lock"
        explicit_lock = self.root / "explicit.lock"
        env = self._env(**{HEAVY_LOCK_ENV: str(caller_lock)})

        with hold_heavy_lock(explicit_lock, environ=env, lock_class=BUILD) as hold:
            self.assertEqual(hold.path, explicit_lock.resolve())
            rec = json.loads(self.record.read_text(encoding="utf-8"))
            self.assertEqual(rec["env"][HEAVY_LOCK_ENV], str(explicit_lock))
            self.assertEqual(env[HEAVY_LOCK_ENV], str(caller_lock))
        self.assertEqual(env[HEAVY_LOCK_ENV], str(caller_lock))

    def test_parent_markers_restored_and_fds_closed_on_exceptional_exit(self) -> None:
        before_fds = _open_fds()
        prior_lock = str(self.root / "other.lock")
        env = self._env(
            **{
                HELD_ENV: prior_lock,
                HELD_CLASS_ENV: BUILD,
                HELD_SLOTS_ENV: "0",
            }
        )
        captured_handles: tuple[int, ...] = ()
        with self.assertRaisesRegex(RuntimeError, "boom"):
            with hold_heavy_lock(self.lock_file, environ=env, lock_class=GODOT, slots=2) as hold:
                captured_handles = hold.handles
                self.assertEqual(env[HELD_ENV], str(self.lock_file.resolve()))
                self.assertEqual(env[HELD_CLASS_ENV], GODOT)
                self.assertEqual(env[HELD_SLOTS_ENV], "2")
                self.assertFalse(_can_flock_exclusive(self.lock_file))
                raise RuntimeError("boom")

        self.assertTrue(captured_handles)
        for fd in captured_handles:
            self.assertTrue(_is_fd_closed(fd))
        self.assertTrue(_can_flock_exclusive(self.lock_file))
        self.assertEqual(env[HELD_ENV], prior_lock)
        self.assertEqual(env[HELD_CLASS_ENV], BUILD)
        self.assertEqual(env[HELD_SLOTS_ENV], "0")
        self.assertEqual(_open_fds(), before_fds)

    def test_marked_nested_hold_owns_no_fds_and_preserves_outer_hold(self) -> None:
        before_fds = _open_fds()
        env = self._env()
        with hold_heavy_lock(self.lock_file, environ=env, lock_class=EXCLUSIVE) as outer:
            self.assertFalse(outer.nested)
            self.assertEqual(len(outer.handles), 1)
            with hold_heavy_lock(self.lock_file, environ=env, lock_class=GODOT, slots=2) as inner:
                self.assertTrue(inner.nested)
                self.assertEqual(inner.handles, ())
                self.assertEqual(inner.lock_class, EXCLUSIVE)
                self.assertEqual(inner.slots, 3)
                self.assertEqual(env[HELD_CLASS_ENV], EXCLUSIVE)
            # Outer hold and markers stay intact after inner exits.
            self.assertFalse(_is_fd_closed(outer.handles[0]))
            self.assertFalse(_can_flock_exclusive(self.lock_file))
            self.assertEqual(env[HELD_ENV], str(self.lock_file.resolve()))
            self.assertEqual(env[HELD_CLASS_ENV], EXCLUSIVE)

        self.assertTrue(_is_fd_closed(outer.handles[0]))
        self.assertTrue(_can_flock_exclusive(self.lock_file))
        self.assertNotIn(HELD_ENV, env)
        self.assertEqual(_open_fds(), before_fds)

    def test_refusal_exits_2_with_diagnostics_on_stringio_and_real_file(self) -> None:
        before_fds = _open_fds()
        diag = "heavy lock /tmp/lock is already held by your parent pid 4242"
        env = self._env(STANDIN_ACQUIRE_MODE="refuse", STANDIN_DIAG=diag)

        buf = io.StringIO()
        with self.assertRaises(SystemExit) as ctx:
            with hold_heavy_lock(self.lock_file, environ=env, report=buf):
                self.fail("must not enter body on refusal")
        self.assertEqual(ctx.exception.code, EXIT_HELD_BY_PARENT)
        self.assertIn(diag, buf.getvalue())
        self.assertNotIn(HELD_ENV, env)

        report_file = self.root / "report.log"
        with report_file.open("w+", encoding="utf-8") as stream:
            with self.assertRaises(SystemExit) as ctx:
                with hold_heavy_lock(self.lock_file, environ=env, report=stream):
                    self.fail("must not enter body on refusal")
            self.assertEqual(ctx.exception.code, EXIT_HELD_BY_PARENT)
        self.assertIn(diag, report_file.read_text(encoding="utf-8"))
        self.assertEqual(_open_fds(), before_fds)

    def test_nested_incompatible_class_refuses_exit_2_with_diagnostics(self) -> None:
        env = self._env()
        buf = io.StringIO()
        with hold_heavy_lock(self.lock_file, environ=env, lock_class=GODOT, slots=1):
            with self.assertRaises(SystemExit) as ctx:
                with hold_heavy_lock(self.lock_file, environ=env, report=buf, lock_class=BUILD):
                    self.fail("must refuse incompatible nested class")
            self.assertEqual(ctx.exception.code, EXIT_HELD_BY_PARENT)
            self.assertIn("godot-class holder", buf.getvalue())
            self.assertEqual(env[HELD_CLASS_ENV], GODOT)

    def test_malformed_handoffs_reject_and_close_received_descriptors(self) -> None:
        before_fds = _open_fds()
        for mode, expected_exc in (
            ("bad_json", ProtocolError),
            ("non_nested_zero_fds", ProtocolError),
            ("nested_with_fd", ProtocolError),
            ("bad_class_with_fd", ProtocolError),
            ("grant_then_exit2", ChildExitError),
            ("exit1", ChildExitError),
        ):
            with self.subTest(mode=mode):
                env = self._env(STANDIN_ACQUIRE_MODE=mode)
                buf = io.StringIO()
                with self.assertRaises(expected_exc):
                    with hold_heavy_lock(self.lock_file, environ=env, report=buf):
                        self.fail("must not enter body on malformed handoff")
                if mode == "exit1":
                    self.assertIn("unexpected internal failure", buf.getvalue())
                self.assertNotIn(HELD_ENV, env)
                if self.lock_file.exists():
                    self.assertTrue(_can_flock_exclusive(self.lock_file))
                self.assertEqual(_open_fds(), before_fds)

    def test_default_os_environ_markers_and_wait_diagnostics_streamed(self) -> None:
        before_fds = _open_fds()
        caller_override = str(self.root / "outer-override.lock")
        buf = io.StringIO()
        patch = {
            GATE_BINARY_ENV: str(self.standin),
            HEAVY_LOCK_ENV: caller_override,
            "STANDIN_RECORD": str(self.record),
            "STANDIN_WAIT_MSG": "waiting on exclusive holder",
        }
        with mock.patch.dict(os.environ, patch, clear=False):
            for key in (HELD_ENV, HELD_CLASS_ENV, HELD_SLOTS_ENV):
                os.environ.pop(key, None)
            with hold_heavy_lock(self.lock_file, report=buf, lock_class=BUILD) as hold:
                self.assertEqual(hold.path, self.lock_file.resolve())
                self.assertEqual(os.environ[HELD_ENV], str(self.lock_file.resolve()))
                self.assertEqual(os.environ[HELD_CLASS_ENV], BUILD)
                self.assertEqual(os.environ[HELD_SLOTS_ENV], "0")
                self.assertEqual(os.environ[HEAVY_LOCK_ENV], caller_override)
            self.assertNotIn(HELD_ENV, os.environ)
            self.assertNotIn(HELD_CLASS_ENV, os.environ)
            self.assertNotIn(HELD_SLOTS_ENV, os.environ)
            self.assertEqual(os.environ[HEAVY_LOCK_ENV], caller_override)
        self.assertIn("waiting on exclusive holder", buf.getvalue())
        self.assertEqual(_open_fds(), before_fds)

    def test_unavailable_binary_raises_value_error_without_silent_fallback(self) -> None:
        env = {GATE_BINARY_ENV: str(self.root / "missing-psiv-gate")}
        with self.assertRaises(ValueError):
            with hold_heavy_lock(self.lock_file, environ=env):
                self.fail("must not fall back when helper is unavailable")
        self.assertNotIn(HELD_ENV, env)


if __name__ == "__main__":
    unittest.main()
