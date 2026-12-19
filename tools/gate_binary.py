"""Thin bootstrap locating or building the worktree's `psiv-gate` executable.

A packaged `PSIV_GATE_BINARY` override (such as a Nix check) is verified as an
executable regular file and returned directly without Cargo, Rust sources, or
caching. Otherwise Cargo checks freshness and builds only `psiv-gate` at `-j1`
into `<worktree>/rust/target/psiv-gate`, ignoring any outer `CARGO_TARGET_DIR`
and never importing a Python lock wrapper.
"""

from __future__ import annotations

from collections.abc import Mapping
from contextlib import contextmanager, suppress
import ctypes
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import stat
import subprocess
import sys
import threading
import time

GATE_BINARY_ENV = "PSIV_GATE_BINARY"
PACKAGE = "psiv-gate"
ROOT = Path(__file__).resolve().parents[1]
_PR_SET_PDEATHSIG = 1
_PR_SET_CHILD_SUBREAPER = 36
STOPS = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)

_IGNORED_CARGO_ENV = frozenset({
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET_DIR",
    "CARGO_BUILD_JOBS",
})
_FINGERPRINT_FILES = (
    "rust/Cargo.toml",
    "rust/Cargo.lock",
    "rust-toolchain.toml",
    # Optional per-checkout Cargo configuration. Include both spellings
    # at the repository and workspace roots, even before a file exists.
    *(str((Path(base) / ".cargo" / "config").with_suffix(suffix))
      for base in ("", "rust") for suffix in ("", ".toml")),
)

_LOCK = threading.Lock()
_CACHE: dict[tuple[object, ...], tuple[Path, tuple[int, int, int, int]]] = {}


class _Cancelled(BaseException):
    """Default termination signal caught so Cargo's process group can be reaped."""

    def __init__(self, signum: int) -> None:
        super().__init__(f"cancelled by signal {signum}")
        self.signum = signum


@contextmanager
def _cancel_on_default_signals():
    if threading.current_thread() is not threading.main_thread():
        yield
        return
    previous = {}

    def _raise(signum: int, _frame: object) -> None:
        raise _Cancelled(signum)

    for signum in (signal.SIGTERM, signal.SIGHUP):
        if signal.getsignal(signum) is signal.SIG_DFL:
            previous[signum] = signal.signal(signum, _raise)
    try:
        yield
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)


def run_gate_command(
    command: list[str | os.PathLike[str]], *, cwd: Path | None = None,
    env: Mapping[str, str] | None = None, timeout: float | None = None,
) -> subprocess.CompletedProcess[str]:
    """Let the Rust supervisor reap its command before propagating a stop.

    subprocess.run kills its direct child on KeyboardInterrupt. Killing the
    gate would drop the reservation while its Cargo descendants are alive.
    Remember a signal received during spawn and forward only the first one.
    """
    child = None
    stop = None
    previous = {}

    def forward(signum, _frame):
        nonlocal stop
        if stop is None:
            stop = signum
            if child is not None:
                child.send_signal(signum)

    try:
        if threading.current_thread() is threading.main_thread():
            for signum in STOPS:
                if signal.getsignal(signum) in (signal.SIG_DFL, signal.default_int_handler):
                    previous[signum] = signal.signal(signum, forward)
        child = subprocess.Popen(
            command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True, start_new_session=True, cwd=cwd, env=env,
        )
        try:
            if stop is not None:
                child.send_signal(stop)
            stdout, stderr = child.communicate(timeout=timeout)
        except BaseException as error:
            _reap_gate(child, error)
            raise
        return subprocess.CompletedProcess(command, child.returncode, stdout, stderr)
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)
        if stop is not None:
            os.kill(os.getpid(), stop)


def _reap_gate(child: subprocess.Popen[str], error: BaseException) -> None:
    """Let the supervisor drain its subtree before resorting to SIGKILL."""
    # The Rust runner needs up to seven seconds to forward and reap.
    # A caller's signal handlers may raise repeatedly during either wait.
    # The first stop takes precedence over a timeout, without extending it.
    stop = None if isinstance(error, subprocess.TimeoutExpired) else error
    sent = False
    deadline = time.monotonic() + 10
    while (remaining := deadline - time.monotonic()) > 0:
        try:
            if not sent:
                child.terminate()
                sent = True
            child.communicate(timeout=remaining)
            break
        except subprocess.TimeoutExpired:
            break
        except BaseException as exc:
            if stop is None:
                stop = exc
            if child.returncode is not None:
                break
    if child.returncode is None:
        killed = False
        deadline = time.monotonic() + 5
        while (remaining := deadline - time.monotonic()) > 0:
            try:
                if not killed:
                    with suppress(ProcessLookupError):
                        os.killpg(child.pid, signal.SIGKILL)
                    killed = True
                child.stdout.close()
                child.stderr.close()
                child.wait(timeout=remaining)
                break
            except subprocess.TimeoutExpired:
                if stop is not None:
                    break
                raise
            except BaseException as exc:
                if stop is None:
                    stop = exc
        else:
            if stop is None:
                raise subprocess.TimeoutExpired(child.args, 5)
    if stop is not None and stop is not error:
        raise stop


def _stat_identity(path: Path) -> tuple[int, int, int, int]:
    info = path.stat()
    return (info.st_dev, info.st_ino, info.st_mtime_ns, info.st_size)


def _require_executable(path: Path, label: str, *, resolve: bool = False) -> Path:
    try:
        info = path.stat()
    except OSError as exc:
        raise ValueError(f"{label} is not accessible: {path} ({exc})") from exc
    if not stat.S_ISREG(info.st_mode):
        raise ValueError(f"{label} must be a regular executable file: {path}")
    if not (info.st_mode & 0o111) or not os.access(path, os.X_OK):
        raise ValueError(f"{label} is not executable: {path}")
    return path.resolve() if resolve else Path(os.path.abspath(path))


def _resolve_override(raw: str) -> Path:
    if not isinstance(raw, str) or not raw.strip():
        raise ValueError(f"{GATE_BINARY_ENV} is set but empty")
    return _require_executable(Path(raw), GATE_BINARY_ENV)


def _hash_entry(digest, label: str, path: Path) -> None:
    digest.update(label.encode("utf-8", errors="surrogateescape") + b"\0")
    try:
        info = path.lstat()
    except OSError:
        digest.update(b"missing\0")
        return
    if stat.S_ISLNK(info.st_mode):
        try:
            target = os.readlink(path)
        except OSError:
            digest.update(b"unreadable\0")
            return
        digest.update(b"link:" + target.encode("utf-8", errors="surrogateescape") + b"\0")
    try:
        data = path.read_bytes()
    except OSError:
        digest.update(b"nonfile\0")
        return
    digest.update(f"file:{len(data)}:".encode() + data + b"\0")


def _source_fingerprint(root: Path) -> str:
    digest = hashlib.sha256()
    for rel in _FINGERPRINT_FILES:
        _hash_entry(digest, rel, root / rel)
    crate_dir = root / "rust" / PACKAGE
    if crate_dir.is_dir():
        for dirpath, dirnames, filenames in os.walk(crate_dir):
            dirnames[:] = sorted(name for name in dirnames if name != "target")
            base = Path(dirpath)
            for name in sorted(filenames):
                entry = base / name
                _hash_entry(digest, entry.relative_to(root).as_posix(), entry)
    return digest.hexdigest()


@contextmanager
def _bootstrap_lock(lock_path: Path):
    try:
        lock_path.parent.mkdir(parents=True, exist_ok=True)
        fd = os.open(lock_path, os.O_RDWR | os.O_CREAT, 0o644)
    except OSError as exc:
        raise ValueError(
            f"cannot build {PACKAGE}: cannot prepare target directory {lock_path.parent}: {exc}"
        ) from exc
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
        except OSError as exc:
            raise ValueError(f"cannot build {PACKAGE}: failed to lock {lock_path}: {exc}") from exc
        yield
    finally:
        os.close(fd)


def _set_linux_prctl(option: int, arg: int) -> None:
    libc = ctypes.CDLL(None, use_errno=True)
    libc.prctl.argtypes = [ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong]
    libc.prctl.restype = ctypes.c_int
    if libc.prctl(option, arg, 0, 0, 0) != 0:
        err = ctypes.get_errno()
        raise OSError(err, os.strerror(err))


def become_subreaper() -> None:
    """Adopt orphaned build processes for the lifetime of a dedicated launcher."""
    _set_linux_prctl(_PR_SET_CHILD_SUBREAPER, 1)


def stop_descendants() -> None:
    """Reap even detached compilers before the launcher exits or gives up a lock.

    Only the gate launcher and isolated Cargo supervisor own their entire
    process tree. Never run this in the process importing gate_binary.
    """
    signal.pthread_sigmask(signal.SIG_BLOCK, STOPS)
    while True:
        try:
            pid, _ = os.waitpid(-1, os.WNOHANG)
        except ChildProcessError:
            return
        if pid == 0:
            # After each direct child exits, its descendants become ours.
            # Discover those children through the kernel, never by scanning
            # or signalling arbitrary processes with a matching name.
            children = Path("/proc/thread-self/children").read_text().split()
            for child in children:
                with suppress(ProcessLookupError):
                    os.kill(int(child), signal.SIGKILL)
            if children:
                with suppress(ChildProcessError):
                    os.waitpid(-1, 0)


def _supervise_cargo(parent: int, argv: list[str]) -> int:
    """Isolate orphan handling from the caller's unrelated child processes."""
    def cancel(signum, _frame):
        raise SystemExit(128 + signum)

    signal.signal(signal.SIGTERM, cancel)
    signal.pthread_sigmask(signal.SIG_UNBLOCK, {signal.SIGTERM})
    _set_linux_prctl(_PR_SET_PDEATHSIG, signal.SIGTERM)
    if os.getppid() != parent:
        return 128 + signal.SIGTERM
    become_subreaper()
    try:
        try:
            cargo = subprocess.Popen(argv)
        except OSError as exc:
            print(f"failed to run cargo ({argv[0]}): {exc}", file=sys.stderr)
            return 127
        code = cargo.wait()
        return code if code >= 0 else 128 - code
    finally:
        stop_descendants()


def _stop_process_group(process: subprocess.Popen[str]) -> None:
    pgid = process.pid
    try:
        if process.poll() is None:
            with suppress(ProcessLookupError, PermissionError):
                os.killpg(pgid, signal.SIGTERM)
            try:
                process.wait(timeout=0.5)
            except BaseException:
                with suppress(ProcessLookupError, PermissionError):
                    os.killpg(pgid, signal.SIGKILL)
                with suppress(OSError):
                    process.wait(timeout=5.0)
        try:
            os.killpg(pgid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
        else:
            deadline = time.monotonic() + 1.0
            while time.monotonic() < deadline:
                try:
                    os.killpg(pgid, 0)
                except (ProcessLookupError, PermissionError):
                    break
                time.sleep(0.01)
    finally:
        for stream in (process.stdout, process.stderr):
            if stream is not None:
                with suppress(OSError):
                    stream.close()


def _parse_executable(stdout: str, target_dir: Path) -> Path:
    executable: Path | None = None
    for line in stdout.splitlines():
        if not line.strip():
            continue
        try:
            message = json.loads(line)
        except ValueError as exc:
            raise ValueError(
                f"cannot build {PACKAGE}: cargo wrote non-JSON output ({exc}): {line[:200]}"
            ) from exc
        if not isinstance(message, dict) or message.get("reason") != "compiler-artifact":
            continue
        target = message.get("target")
        reported = message.get("executable")
        if (
            isinstance(target, dict)
            and target.get("name") == PACKAGE
            and isinstance(reported, str)
            and reported
        ):
            executable = Path(reported)
    if executable is None:
        raise ValueError(f"cannot build {PACKAGE}: cargo reported no {PACKAGE} executable")
    resolved = _require_executable(executable, f"built {PACKAGE}", resolve=True)
    resolved_target = target_dir.resolve()
    if not resolved.is_relative_to(resolved_target):
        raise ValueError(
            f"cannot build {PACKAGE}: executable {resolved} is outside {resolved_target}"
        )
    return resolved


def _invoke_cargo(
    root: Path, cargo: Path, args: list[str], env: Mapping[str, str], *, capture: bool,
) -> str:
    """Reap the whole process tree on probe or build failure and interruption."""
    argv = [str(cargo), *args]
    stream = subprocess.PIPE if capture else subprocess.DEVNULL
    sub_env = {key: value for key, value in env.items() if key not in _IGNORED_CARGO_ENV}
    supervised = sys.platform == "linux"
    if supervised:
        # The isolated launcher inherits the Cargo environment and streams.
        # Passing the argument vector directly preserves non-UTF-8 paths.
        argv = [sys.executable, "-I", str(Path(__file__).resolve()),
                "--supervise", str(os.getpid()), *argv]
    try:
        process = subprocess.Popen(
            argv, cwd=str(root), env=sub_env, stdin=subprocess.DEVNULL,
            stdout=stream, stderr=stream, text=True, start_new_session=True,
        )
    except OSError as exc:
        raise ValueError(f"cannot build {PACKAGE}: failed to run cargo ({cargo}): {exc}") from exc
    try:
        stdout, stderr = process.communicate()
    except BaseException:
        if supervised:
            process.terminate()
            process.wait()
            for pipe in (process.stdout, process.stderr):
                if pipe is not None:
                    pipe.close()
        else:
            _stop_process_group(process)
        raise
    if process.returncode != 0:
        detail = (stderr or "").strip() or (stdout or "").strip()
        suffix = f": {detail}" if detail else ""
        raise ValueError(f"cannot build {PACKAGE} (cargo exit {process.returncode}){suffix}")
    return stdout or ""


def tool_usable(name: str, root: Path, env: Mapping[str, str]) -> bool:
    """Probe a tool with the same cancellation guarantees as a build."""
    executable = shutil.which(name, path=env.get("PATH", ""))
    if executable is None:
        return False
    try:
        _invoke_cargo(root, Path(executable), ["--version"], env, capture=False)
    except ValueError:
        return False
    return True


def _run_cargo(root: Path, manifest: Path, target_dir: Path, cargo: Path, env: Mapping[str, str]) -> Path:
    args = [
        "build", "--manifest-path", str(manifest), "--target-dir", str(target_dir),
        "--locked", "-j1", "--quiet", "-p", PACKAGE, "--bin", PACKAGE,
        "--message-format=json-render-diagnostics",
    ]
    stdout = _invoke_cargo(root, cargo, args, env, capture=True)
    return _parse_executable(stdout, target_dir)


def _cache_key(
    root: Path, target_dir: Path, cargo: Path, env: Mapping[str, str], fingerprint: str,
) -> tuple[object, ...]:
    cargo_env = tuple(sorted(
        (key, value) for key, value in env.items()
        if key.startswith(("CARGO_", "RUST")) and key not in _IGNORED_CARGO_ENV
    ))
    return (os.getpid(), str(root), str(target_dir), str(cargo), _stat_identity(cargo), cargo_env, fingerprint)


def _cached_binary(key: tuple[object, ...]) -> Path | None:
    entry = _CACHE.get(key)
    if entry is None:
        return None
    binary, expected_stat = entry
    try:
        resolved = _require_executable(binary, f"cached {PACKAGE}", resolve=True)
        if _stat_identity(resolved) == expected_stat:
            return resolved
    except (OSError, ValueError):
        pass
    _CACHE.pop(key, None)
    return None


def gate_binary(environ: Mapping[str, str] | None = None, *, allow_build: bool = True) -> Path:
    """Resolve the override or current worktree gate.

    Read-only requests need an explicit override or a current gate already
    bootstrapped by this process. Never trust a previous checkout's output.
    """
    env = os.environ if environ is None else environ
    if GATE_BINARY_ENV in env:
        return _resolve_override(env[GATE_BINARY_ENV])

    root = ROOT.resolve()
    manifest = root / "rust" / "Cargo.toml"
    if not manifest.is_file():
        raise ValueError(
            f"cannot build {PACKAGE}: missing manifest {manifest} "
            f"(set {GATE_BINARY_ENV} to a prebuilt executable)"
        )
    cargo_raw = shutil.which("cargo", path=env.get("PATH", ""))
    if cargo_raw is None:
        raise ValueError(
            f"cannot build {PACKAGE}: cargo not found on PATH "
            f"(set {GATE_BINARY_ENV} to a prebuilt executable)"
        )
    cargo = _require_executable(Path(cargo_raw), "cargo")
    target_dir = root / "rust" / "target" / PACKAGE

    try:
        with _cancel_on_default_signals(), _LOCK:
            fingerprint = _source_fingerprint(root)
            key = _cache_key(root, target_dir, cargo, env, fingerprint)
            cached = _cached_binary(key)
            if cached is not None:
                return cached
            if not allow_build:
                raise ValueError(f"{PACKAGE} is not prepared; prepare the verifier first "
                                 f"or set {GATE_BINARY_ENV} to a prebuilt executable")
            with _bootstrap_lock(target_dir / ".bootstrap.lock"):
                binary = _run_cargo(root, manifest, target_dir, cargo, env)
            if _source_fingerprint(root) == fingerprint:
                _CACHE[key] = (binary, _stat_identity(binary))
            return binary
    except _Cancelled as cancelled:
        os.kill(os.getpid(), cancelled.signum)
        raise


if __name__ == "__main__":
    if len(sys.argv) >= 4 and sys.argv[1] == "--supervise":
        raise SystemExit(_supervise_cargo(int(sys.argv[2]), sys.argv[3:]))
    raise SystemExit("gate_binary.py is an internal bootstrap module")
