"""Launchers and JSON requests for the Rust native verifier.

Local executables are explicit build prerequisites, like the campaign runner;
prepare() provisions one, and the Python suite provisions it with the other
Rust helpers before its workers start (tools/rust_helper.py).
The build-digest handshake rejects stale local builds; packaged overrides are
explicit dependencies and need neither Cargo nor a build inside a Godot lock.
"""
from __future__ import annotations

import os
import re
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


def prepare():
    """Provision once before suite workers; verification itself never compiles."""
    return rust_helper.provision(ROOT, [HELPER])[HELPER.override]


def launch(command: str, *subcommands: str, argv=None) -> int:
    """Replace this process with a verifier from the launcher's checkout.

    Relative inputs stay relative to the caller. The checkout supplies the
    default pack and tools, even if the script was invoked by absolute path.
    The verifier takes its own reservations after provisioning completes.
    """
    args = list(sys.argv[1:] if argv is None else argv)
    # Forwarded game arguments cannot select the source tree. The standalone
    # log scanner takes only paths and has no checkout to resolve.
    options = args[:args.index("--")] if "--" in args else args
    scan_logs = command == "godot" and options[:1] == ["exit-leaks"]
    if not scan_logs and not any(arg == "--root" or arg.startswith("--root=") for arg in options):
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
        os.execv(os.fspath(binary), [os.fspath(binary), command, *subcommands, *args])
    except (OSError, ValueError) as error:
        name = " ".join((command, *subcommands))
        print(f"psiv-native-verify {name}: {error}", file=sys.stderr)
        return 2


def verify(request: dict):
    binary = rust_helper.resolve(HELPER, ROOT)
    if binary is None:
        raise ValueError("Rust native verifier missing or stale: build psiv-native-verify "
                         "under the build lock before entering a Godot or Python holder")
    return rust_helper.exchange(binary, request, HELPER.what)


def certification_recipes(*names: str) -> tuple[str, dict]:
    """Read the selected oracle inputs from the verifier that runs certification."""
    request = {"operation": "certification-plan", "only": list(names)}
    plan = rust_helper.exchange(prepare(), request, HELPER.what)
    recipes = {pair["name"]: pair["recipe"] for pair in plan["pairs"]}
    if recipes.keys() != set(names) or not all(recipes.values()):
        raise ValueError(f"missing certification recipe for {names}")
    return plan["rom"], recipes
