"""Subprocess glue for the Rust native-observation contract owner.

Local executables are explicit build prerequisites, like the campaign runner;
prepare() provisions one, and the Python suite provisions it with the other
Rust helpers before its workers start (tools/rust_helper.py).
The source-text handshake rejects stale local builds; packaged overrides are
explicit dependencies and need neither Cargo nor a build inside a Godot lock.
"""
from __future__ import annotations

import subprocess
from pathlib import Path

try:
    from tools import rust_helper
except ModuleNotFoundError:
    import rust_helper

ROOT = Path(__file__).resolve().parents[1]
INPUTS = (
    "rust/psiv-native-verify/src/alarm.rs",
    "rust/psiv-native-verify/src/certification/flags.rs",
    "rust/psiv-native-verify/src/certification/mod.rs",
    "rust/psiv-native-verify/src/certification/plan.rs",
    "rust/psiv-native-verify/src/certification/recipes.rs",
    "rust/psiv-native-verify/src/certification/schedule.rs",
    "rust/psiv-native-verify/src/certification/types.rs",
    "rust/psiv-native-verify/src/certification/verify.rs",
    "rust/psiv-native-verify/src/ending_credits.rs",
    "rust/psiv-native-verify/src/ending_staff.rs",
    "rust/psiv-native-verify/src/godot.rs",
    "rust/psiv-native-verify/src/godot/command.rs",
    "rust/psiv-native-verify/src/godot/pins.rs",
    "rust/psiv-native-verify/src/godot/probe.rs",
    "rust/psiv-native-verify/src/godot/resolve.rs",
    "rust/psiv-native-verify/src/godot/version.rs",
    "rust/psiv-native-verify/src/identity.rs",
    "rust/psiv-native-verify/src/lib.rs",
    "rust/psiv-native-verify/src/main.rs",
    "rust/psiv-native-verify/src/memory_verdict.rs",
    "rust/psiv-native-verify/src/native_rss.rs",
    "rust/psiv-native-verify/src/native_rss/bracket.rs",
    "rust/psiv-native-verify/src/order.rs",
    "rust/psiv-native-verify/src/run_root.rs",
    "rust/psiv-native-verify/src/run_root/cleanup.rs",
    "rust/psiv-native-verify/src/run_root/create.rs",
    "rust/psiv-native-verify/src/run_root/git_files.rs",
    "rust/psiv-native-verify/src/run_root/prepare.rs",
    "rust/psiv-native-verify/src/run_root/snapshot.rs",
    "rust/psiv-native-verify/src/zema.rs",
    "rust/psiv-native-verify/Cargo.toml",
    "rust/Cargo.toml",
    "rust/Cargo.lock",
    "rust-toolchain.toml",
    "tools/certify_flags.json",
)
HELPER = rust_helper.Helper("psiv-native-verify", "PSIV_NATIVE_VERIFY_BINARY",
                            "Rust native verifier", INPUTS)


def utc_stamp(when):
    """`YYYYmmddTHHMMSSZ`, the UTC stamp a receipt directory is named with.

    Retained here only for the Python native verifiers (`tools/certify.py`,
    `tools/ending_verify.py`, `tools/verify_native_flash_attack.py`) until
    those callers move to Rust.
    """
    return when.strftime("%Y%m%dT%H%M%SZ")


def display_path(path, root):
    """`path` relative to `root` when it is inside, else the path itself."""
    path, root = Path(path), Path(root)
    return str(path.relative_to(root)) if path.is_relative_to(root) else str(path)


def _git(root, *args):
    """(exit code, stdout, stderr) of a git command run in `root`."""
    completed = subprocess.run(["git", *args], cwd=str(root), stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, text=True)
    return completed.returncode, completed.stdout.strip(), completed.stderr.strip()


def git_info(root):
    """The candidate SHA, dirty flag and `git status --porcelain` paths of `root`.

    A root git cannot describe (a test fixture, an exported tree) still yields a
    receipt: sha null, dirty null, no paths, and the reason in `git_error`.
    Retained here only for the Python native verifiers until those callers move
    to Rust.
    """
    code, head, err = _git(root, "rev-parse", "HEAD")
    if code != 0 or not head:
        return {"candidate_sha": None, "short_sha": "nogit", "dirty": None,
                "dirty_paths": [], "git_error": err or "git cannot describe this tree"}
    _, short, _ = _git(root, "rev-parse", "--short", "HEAD")
    code, status, err = _git(root, "status", "--porcelain")
    if code != 0:
        return {"candidate_sha": head, "short_sha": short or head[:7], "dirty": None,
                "dirty_paths": [], "git_error": err or "git status failed"}
    paths = status.splitlines()
    return {"candidate_sha": head, "short_sha": short or head[:7],
            "dirty": bool(paths), "dirty_paths": paths}


def prepare():
    """Provision once before suite workers; verification itself never compiles."""
    return rust_helper.provision(ROOT, [HELPER])[HELPER.override]


def verify(request: dict):
    binary = rust_helper.resolve(HELPER, ROOT)
    if binary is None:
        raise ValueError("Rust native verifier missing or stale: build psiv-native-verify "
                         "under the build lock before entering a Godot or Python holder")
    return rust_helper.exchange(binary, request, HELPER.what)
