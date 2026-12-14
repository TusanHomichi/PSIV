"""Thin typed transport from Python oracle tools to the Rust `psiv-oracle` manager.

All host-binary policy (source fingerprinting, `PSIV_ORACLE_NO_REBUILD`,
rebuild locking, C compilation, and `--build-id` verification) lives in
`rust/psiv-oracle/`. This module resolves the `psiv-oracle` executable through
`tools/rust_helper.py` (honoring `PSIV_ORACLE_BINARY` and no-cargo Nix `PATH`
discovery, failing closed on missing or invalid binaries) and sends typed JSON
requests to `psiv-oracle rpc`.
"""
from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass
import os
from pathlib import Path
import shutil
import stat

try:
    from tools import rust_helper
except ModuleNotFoundError:
    import rust_helper

ROOT = Path(__file__).resolve().parents[1]
HELPER = rust_helper.Helper("psiv-oracle", "PSIV_ORACLE_BINARY", "oracle host manager")

_MANAGERS: dict[tuple[Path, str, str], Path] = {}
_ENSURED: dict[tuple[Path, str | None], ResolvedHost] = {}


class OracleHostError(ValueError):
    """The `psiv-oracle` manager could not be resolved or rejected a request."""


@dataclass(frozen=True)
class ResolvedHost:
    """Verified headless oracle host executable and its reported build id."""
    path: Path
    build_id: str


@dataclass(frozen=True)
class HostBuild:
    """Result of compiling and installing a headless oracle host binary."""
    binary: Path
    fingerprint: str
    source_count: int
    summary: str


def _require_executable(path: Path, label: str) -> Path:
    try:
        info = path.stat()
    except OSError as exc:
        raise OracleHostError(f"{label} is not accessible: {path} ({exc})") from exc
    if not stat.S_ISREG(info.st_mode):
        raise OracleHostError(f"{label} must be a regular executable file: {path}")
    if not (info.st_mode & 0o111) or not os.access(path, os.X_OK):
        raise OracleHostError(f"{label} is not executable: {path}")
    return path


def resolve_manager(
    root: Path = ROOT,
    environ: Mapping[str, str] | None = None,
) -> Path:
    """Resolve `psiv-oracle`: explicit override, no-cargo PATH, or `rust_helper`."""
    env = os.environ if environ is None else environ
    if HELPER.override in env:
        raw = env[HELPER.override]
        if not isinstance(raw, str) or not raw.strip():
            raise OracleHostError(f"{HELPER.override} is set but empty")
        return _require_executable(Path(raw), HELPER.override)

    resolved_root = Path(root).resolve()
    path_env = env.get("PATH", "")
    cache_key = (resolved_root, path_env, env.get("CARGO_TARGET_DIR", ""))
    if environ is None:
        cached = _MANAGERS.get(cache_key)
        if cached is not None:
            try:
                return _require_executable(cached, HELPER.what)
            except OracleHostError:
                _MANAGERS.pop(cache_key, None)

    if shutil.which("cargo", path=path_env) is None:
        discovered = shutil.which(HELPER.bin_name, path=path_env)
        if discovered is None:
            raise OracleHostError(
                f"{HELPER.what} not found: set {HELPER.override} or provide "
                f"{HELPER.bin_name} on PATH (cargo is unavailable)"
            )
        binary = _require_executable(Path(discovered), HELPER.bin_name)
    else:
        try:
            binary = rust_helper.provision(resolved_root, [HELPER])[HELPER.override]
        except ValueError as exc:
            raise OracleHostError(str(exc)) from exc
        binary = _require_executable(binary, HELPER.what)

    if environ is None:
        _MANAGERS[cache_key] = binary
    return binary


def prepare(root: Path = ROOT) -> Path:
    """Provision `psiv-oracle` before entering a Godot or Python lock holder."""
    return resolve_manager(root)


def _rpc(
    request: dict,
    *,
    root: Path = ROOT,
    environ: Mapping[str, str] | None = None,
) -> dict:
    manager = resolve_manager(root, environ=environ)
    try:
        answer = rust_helper.exchange(manager, request, HELPER.what, ("rpc",))
    except ValueError as exc:
        raise OracleHostError(str(exc)) from exc
    if not isinstance(answer, dict):
        raise OracleHostError(f"{HELPER.what} answered with unexpected JSON type: {type(answer).__name__}")
    return answer


def _require_str(answer: dict, key: str) -> str:
    value = answer.get(key)
    if not isinstance(value, str) or not value:
        raise OracleHostError(f"{HELPER.what} response missing non-empty string field {key!r}")
    return value


def _require_int(answer: dict, key: str) -> int:
    value = answer.get(key)
    if isinstance(value, bool) or not isinstance(value, int):
        raise OracleHostError(f"{HELPER.what} response missing integer field {key!r}")
    return value


def ensure(
    *,
    binary: Path | str | None = None,
    host_dir: Path | str | None = None,
    cc: Path | str | None = None,
    no_rebuild: bool = False,
    root: Path = ROOT,
) -> ResolvedHost:
    """Ensure the headless host binary matches its sources; return path and build id."""
    request: dict[str, object] = {"operation": "ensure", "repo_root": str(Path(root).resolve())}
    if binary is not None:
        request["binary"] = str(binary)
    if host_dir is not None:
        request["host_dir"] = str(host_dir)
    if cc is not None:
        request["cc"] = str(cc)
    if no_rebuild:
        request["no_rebuild"] = True
    answer = _rpc(request, root=root)
    return ResolvedHost(
        path=Path(_require_str(answer, "path")),
        build_id=_require_str(answer, "build_id"),
    )


def ensure_once(root: Path = ROOT) -> Path:
    """`ensure().path` for the default host, cached per process."""
    key = (Path(root).resolve(), os.environ.get(HELPER.override))
    cached = _ENSURED.get(key)
    if cached is None:
        cached = ensure(root=root)
        _ENSURED[key] = cached
    return cached.path


def build(
    *,
    binary: Path | str | None = None,
    host_dir: Path | str | None = None,
    cc: Path | str | None = None,
    root: Path = ROOT,
) -> HostBuild:
    """Compile and atomically install the headless host binary."""
    request: dict[str, object] = {"operation": "build", "repo_root": str(Path(root).resolve())}
    if binary is not None:
        request["binary"] = str(binary)
    if host_dir is not None:
        request["host_dir"] = str(host_dir)
    if cc is not None:
        request["cc"] = str(cc)
    answer = _rpc(request, root=root)
    return HostBuild(
        binary=Path(_require_str(answer, "binary")),
        fingerprint=_require_str(answer, "fingerprint"),
        source_count=_require_int(answer, "source_count"),
        summary=_require_str(answer, "summary"),
    )


def fingerprint(*, host_dir: Path | str | None = None, root: Path = ROOT) -> str:
    """Compute the SHA-256 fingerprint of the host C sources."""
    request: dict[str, object] = {
        "operation": "fingerprint",
        "repo_root": str(Path(root).resolve()),
    }
    if host_dir is not None:
        request["host_dir"] = str(host_dir)
    answer = _rpc(request, root=root)
    return _require_str(answer, "fingerprint")
