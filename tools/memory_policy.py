"""Interpreted bootstrap for a Rust executable that may be absent or stale.

The current checkout must own the input manifest, candidate selection and
freshness check before invoking the compiled policy. An old executable cannot
choose the inputs against which it declares itself current. Exact input-text
comparison and executable/source cache invalidation establish freshness, not
protection against a hostile executable.

When no candidate matches, compilation needs a build-class reservation. A
second Rust bootstrap would itself need a current executable or compilation;
that repeats the same prerequisite and cannot run inside an inherited Godot
or Python hold. This interpreted boundary therefore owns discovery, reuse and
reserved rebuild decisions, which tools/rust_helper.py makes the same way for
every Rust helper. Counter availability and verdict acceptance stay
in Rust; the generic heavy-lock module owns reservation rules.
"""
from __future__ import annotations

import json
import os
from pathlib import Path
import subprocess

try:
    from tools import rust_helper
except ModuleNotFoundError:
    import rust_helper

ROOT = Path(__file__).resolve().parents[1]
BUILD_INPUTS = (
    "rust/psiv-memory-verdict/src/identity.rs",
    "rust/psiv-memory-verdict/src/lib.rs",
    "rust/psiv-memory-verdict/src/main.rs",
    "rust/psiv-memory-verdict/Cargo.toml",
    "rust/Cargo.toml", "rust/Cargo.lock", "rust-toolchain.toml",
)
HELPER = rust_helper.Helper("psiv-memory-verdict", "PSIV_MEMORY_VERDICT_BINARY",
                            "Rust memory policy", BUILD_INPUTS)
_policy_binary: Path | None = None
_policy_inputs: dict | None = None
_policy_stat: os.stat_result | None = None


def _exchange(binary: Path, request: dict) -> dict:
    output = rust_helper.exchange(binary, request, HELPER.what)
    if not isinstance(output, dict):
        raise ValueError(f"Rust memory policy answered {type(output).__name__}, not an object")
    return output


def _inputs(root: Path) -> dict:
    return rust_helper.source_inputs(root, BUILD_INPUTS)


def _workspace(root: Path) -> Path:
    """The target directory Cargo reports for the workspace, found without building."""
    metadata = subprocess.run(["cargo", "metadata", "--locked", "--offline", "--no-deps", "--format-version=1",
                               "--manifest-path", str(root / "rust/Cargo.toml")], capture_output=True,
                              text=True, check=False)
    if metadata.returncode:
        raise ValueError("cannot locate Rust memory policy: " + metadata.stderr.strip())
    return Path(json.loads(metadata.stdout)["target_directory"])


def _resolve(root: Path) -> Path:
    global _policy_binary, _policy_inputs, _policy_stat
    # A supplied derivation/release binary is an explicit dependency, not an
    # implicitly reused local artifact. It needs neither Cargo nor a build slot.
    override = os.environ.get(HELPER.override)
    if override:
        return Path(override)
    expected = _inputs(root)
    if (_policy_binary is not None and _policy_inputs == expected
            and _policy_binary.is_file() and _policy_binary.stat() == _policy_stat):
        return _policy_binary
    binary = rust_helper.provision(root, [HELPER], _workspace(root))[HELPER.override]
    _policy_binary, _policy_inputs, _policy_stat = binary, expected, binary.stat()
    return binary


def memory_policy(request: dict) -> dict:
    """Reuse an attested current artifact or build under its own reservation."""
    try:
        return _exchange(_resolve(ROOT), request)
    except (OSError, ValueError, KeyError) as error:
        return {"error": str(error)}
