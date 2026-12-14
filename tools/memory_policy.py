"""Resolve the native verifier before a restricted replay and send RSS requests.

The checkout supplies the source identity. The helper target and workspace
are both searched, with a reserved build only when neither has a current
artifact. A packaged binary is an explicit input and needs no Cargo.
The verifier owns measurement, counter availability and acceptance.
"""
from __future__ import annotations

import json
import os
from pathlib import Path
import subprocess

if __package__:
    from . import native_verifier, rust_helper
else:
    import native_verifier
    import rust_helper

ROOT = native_verifier.ROOT
BUILD_INPUTS = native_verifier.INPUTS
HELPER = native_verifier.HELPER
_policy_binary: Path | None = None
_policy_inputs: dict | None = None
_policy_stat: os.stat_result | None = None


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


def _rss_exchange(request: dict) -> dict:
    output = rust_helper.exchange(_resolve(ROOT), request, HELPER.what)
    if not isinstance(output, dict):
        raise ValueError(f"{HELPER.what} answered {type(output).__name__}, expected an object")
    return output


def rss_config() -> dict:
    """Read Rust-owned RSS constants (`rss-config`) without duplicating them in Python."""
    return _rss_exchange({"operation": "rss-config"})


def cadence_error(cadence: int, floor_frames: int | None = None) -> str | None:
    """Why `cadence` cannot be judged, or None (`rss-cadence`)."""
    request: dict = {"operation": "rss-cadence", "cadence": cadence}
    if floor_frames is not None:
        request["floor_frames"] = floor_frames
    answer = _rss_exchange(request)
    if "error" not in answer:
        raise ValueError(f"{HELPER.what} omitted the cadence result")
    error = answer["error"]
    if error is not None and not isinstance(error, str):
        raise ValueError(f"{HELPER.what} answered invalid cadence error: {error!r}")
    return error


def rss_verdict(samples, warmup_frames: int, bound_mb: float,
                object_bound: int | None = None, floor_frames: int | None = None,
                gap_limit_frames: int | None = None, probes=None) -> dict:
    """Evaluate native replay memory samples and bracket probes (`rss-verdict`)."""
    request: dict = {
        "operation": "rss-verdict",
        "samples": samples,
        "warmup_frames": warmup_frames,
        "bound_mb": bound_mb,
        "probes": probes,
    }
    if object_bound is not None:
        request["object_bound"] = object_bound
    if floor_frames is not None:
        request["floor_frames"] = floor_frames
    if gap_limit_frames is not None:
        request["gap_limit_frames"] = gap_limit_frames
    try:
        answer = _rss_exchange(request)
    except (OSError, ValueError, KeyError) as error:
        return {"pass": False, "reason": str(error)}
    if not isinstance(answer.get("pass"), bool):
        return {"pass": False,
                "reason": str(answer.get("error") or f"{HELPER.what} answered without boolean pass")}
    return answer
