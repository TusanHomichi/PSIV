"""Subprocess glue for the Rust native-observation contract owner.

Local executables are explicit build prerequisites, like the campaign runner;
prepare() provisions the Python suite before its workers start.
The source-text handshake rejects stale local builds; packaged overrides are
explicit dependencies and need neither Cargo nor a build inside a Godot lock.
"""
from __future__ import annotations

import os
from pathlib import Path
import subprocess

try:
    from tools import rust_helper
except ModuleNotFoundError:
    import rust_helper

ROOT = Path(__file__).resolve().parents[1]
INPUTS = (
    "rust/psiv-native-verify/src/lib.rs", "rust/psiv-native-verify/src/main.rs",
    "rust/psiv-native-verify/src/ending_credits.rs", "rust/psiv-native-verify/src/ending_staff.rs",
    "rust/psiv-native-verify/Cargo.toml", "rust/Cargo.toml", "rust/Cargo.lock",
    "rust-toolchain.toml",
)


def _exchange(binary: Path, request: dict):
    return rust_helper.exchange(binary, request, "Rust native verifier")


def _inputs():
    return rust_helper.source_inputs(ROOT, INPUTS)


def _current(binary, expected):
    try:
        return binary.is_file() and _exchange(binary, {"operation": "identity"}) == expected
    except (OSError, ValueError):
        return False


def _target():
    # The Python gate lane may rebuild while workspace tests are executing.
    # Its stale-output cleanup must never remove those test executables.
    return Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "rust/target")).resolve() / "native-verifier"


def _candidates():
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "rust/target")).resolve()
    name = "psiv-native-verify.exe" if os.name == "nt" else "psiv-native-verify"
    return [base / profile / name for base in (_target(), target) for profile in ("debug", "release")]


def _resolve(expected=None):
    override = os.environ.get("PSIV_NATIVE_VERIFY_BINARY")
    if override:
        return Path(override)
    if expected is None:
        expected = _inputs()
    for binary in _candidates():
        if _current(binary, expected):
            return binary
    return None


def prepare():
    """Provision once before suite workers; verification itself never compiles."""
    binary = _resolve()
    if binary is not None:
        return binary
    expected = _inputs()
    try:
        from tools.heavy_lock import BUILD, heavy_lock_path, hold_heavy_lock
    except ModuleNotFoundError:
        from heavy_lock import BUILD, heavy_lock_path, hold_heavy_lock
    with hold_heavy_lock(heavy_lock_path(ROOT), lock_class=BUILD):
        binary = _resolve(expected)
        if binary is not None:
            return binary
        # Cargo timestamps can call a stale executable fresh after a kept
        # target moved between checkouts. Invalidate only this crate's output.
        if any(path.is_file() for path in _candidates()):
            cleaned = subprocess.run(["cargo", "clean", "--manifest-path",
                                      str(ROOT / "rust/Cargo.toml"), "--target-dir", str(_target()),
                                      "-p", "psiv-native-verify"],
                                     capture_output=True, text=True, check=False)
            if cleaned.returncode:
                raise ValueError("cannot clean stale Rust native verifier: " + cleaned.stderr.strip())
        binary = rust_helper.cargo_build(
            ["--quiet", "--locked", "--manifest-path", str(ROOT / "rust/Cargo.toml"),
             "--target-dir", str(_target()), "-p", "psiv-native-verify"],
            "psiv-native-verify", "Rust native verifier")
    if not _current(binary, expected):
        raise ValueError("built Rust native verifier does not match current source inputs")
    return binary


def verify(request: dict):
    binary = _resolve()
    if binary is None:
        raise ValueError("Rust native verifier missing or stale: build psiv-native-verify "
                         "under the build lock before entering a Godot or Python holder")
    return _exchange(binary, request)
