"""Subprocess glue for the Rust native-observation contract owner.

Local executables are explicit build prerequisites, like the campaign runner;
prepare() provisions one, and the Python suite provisions it with the other
Rust helpers before its workers start (tools/rust_helper.py).
The source-text handshake rejects stale local builds; packaged overrides are
explicit dependencies and need neither Cargo nor a build inside a Godot lock.
"""
from __future__ import annotations

from pathlib import Path

try:
    from tools import rust_helper
except ModuleNotFoundError:
    import rust_helper

ROOT = Path(__file__).resolve().parents[1]
INPUTS = (
    "rust/psiv-native-verify/src/identity.rs", "rust/psiv-native-verify/src/lib.rs",
    "rust/psiv-native-verify/src/main.rs", "rust/psiv-native-verify/src/memory_verdict.rs",
    "rust/psiv-native-verify/src/ending_credits.rs", "rust/psiv-native-verify/src/ending_staff.rs",
    "rust/psiv-native-verify/Cargo.toml", "rust/Cargo.toml", "rust/Cargo.lock",
    "rust-toolchain.toml",
)
HELPER = rust_helper.Helper("psiv-native-verify", "PSIV_NATIVE_VERIFY_BINARY",
                            "Rust native verifier", INPUTS)


def prepare():
    """Provision once before suite workers; verification itself never compiles."""
    return rust_helper.provision(ROOT, [HELPER])[HELPER.override]


def verify(request: dict):
    binary = rust_helper.resolve(HELPER, ROOT)
    if binary is None:
        raise ValueError("Rust native verifier missing or stale: build psiv-native-verify "
                         "under the build lock before entering a Godot or Python holder")
    return rust_helper.exchange(binary, request, HELPER.what)
