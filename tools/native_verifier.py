"""Subprocess glue for the Rust native-observation contract owner.

Local executables are explicit build prerequisites, like the campaign runner;
prepare() provisions one, and the Python suite provisions it with the other
Rust helpers before its workers start (tools/rust_helper.py).
The build-digest handshake rejects stale local builds; packaged overrides are
explicit dependencies and need neither Cargo nor a build inside a Godot lock.
"""
from __future__ import annotations

import os
import re
import subprocess
import sys
from pathlib import Path

if __package__:
    from . import rust_helper
else:
    # Executing a launcher through an absolute path can put another
    # checkout's "tools" package on PYTHONPATH. Use our own siblings.
    import rust_helper

ROOT = Path(__file__).resolve().parents[1]
IDENTITY_SOURCE = Path("rust/psiv-native-verify/build-inputs.txt")


def load_inputs(root: Path = ROOT) -> tuple[str, ...]:
    """Read the same build manifest as Cargo, without invoking Cargo."""
    source = root / IDENTITY_SOURCE
    if not source.exists() and not source.with_name("Cargo.toml").exists():
        return ()  # A packaged executable may be distributed without sources.
    names = tuple(source.read_text(encoding="utf-8").splitlines())
    if IDENTITY_SOURCE.as_posix() not in names or names != tuple(sorted(set(names))):
        raise ValueError(f"incomplete, duplicate or unordered build inputs in {source}")
    for name in names:
        if (not re.fullmatch(r"[a-zA-Z0-9._/-]+", name)
                or any(part in ("", ".", "..") for part in name.split("/"))):
            raise ValueError(f"invalid build input {name!r} in {source}")
    return names


INPUTS = load_inputs(ROOT)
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


def launch(*command: str, argv=None) -> int:
    """Replace this process with a verifier from the launcher's checkout.

    Relative inputs stay relative to the caller. The checkout supplies the
    default pack and tools, even if the script was invoked by absolute path.
    The verifier takes its own reservations after provisioning completes.
    """
    args = list(sys.argv[1:] if argv is None else argv)
    if not any(arg == "--root" or arg.startswith("--root=") for arg in args):
        args[:0] = ["--root", os.fspath(ROOT)]
    try:
        override = os.environ.get(HELPER.override)
        if override is not None and not override.strip():
            raise ValueError(f"{HELPER.override} must name an executable file")
        binary = prepare().absolute()
        if not binary.is_file() or not os.access(binary, os.X_OK):
            origin = HELPER.override if override is not None else HELPER.what
            raise ValueError(f"{origin} is not an executable file: {binary}")
        sys.stdout.flush()
        sys.stderr.flush()
        os.execv(os.fspath(binary), [os.fspath(binary), *command, *args])
    except (OSError, ValueError) as error:
        print(f"psiv-native-verify {' '.join(command)}: {error}", file=sys.stderr)
        return 2


def verify(request: dict):
    binary = rust_helper.resolve(HELPER, ROOT)
    if binary is None:
        raise ValueError("Rust native verifier missing or stale: build psiv-native-verify "
                         "under the build lock before entering a Godot or Python holder")
    return rust_helper.exchange(binary, request, HELPER.what)
