#!/usr/bin/env python3
"""Thin CLI forwarder for `psiv-gate local-inputs`.

    python3 tools/local_inputs.py link
    python3 tools/local_inputs.py prune

All cache policy, key hashing, snapshot isolation, symlink rules, locking, and
pruning live in `rust/psiv-gate/src/local_inputs.rs`. For interactive worktree
runs this adapter resolves `psiv-gate` from `PSIV_GATE_BINARY` or its sibling
`tools/gate_binary.py` and replaces itself with `psiv-gate local-inputs
<args...>`.

Steward runs invoke pinned `origin/main`'s `psiv-gate local-inputs link`
directly (never via stdin). Executing this wrapper on `<stdin>` without an
explicit `PSIV_GATE_BINARY` fails closed with exit 2 rather than loading
checkout Python from disk.
"""

from __future__ import annotations

import importlib.util
import os
import stat
import sys
from collections.abc import Sequence
from contextlib import suppress
from pathlib import Path

EXIT_REFUSED = 2
GATE_BINARY_ENV = "PSIV_GATE_BINARY"


def _resolve_override(raw: str) -> Path:
    if not raw.strip():
        raise ValueError(f"{GATE_BINARY_ENV} is set but empty")
    path = Path(raw)
    try:
        info = path.stat()
    except OSError as exc:
        raise ValueError(f"{GATE_BINARY_ENV} is not accessible: {path} ({exc})") from exc
    if not stat.S_ISREG(info.st_mode):
        raise ValueError(f"{GATE_BINARY_ENV} must be a regular executable file: {path}")
    if not (info.st_mode & 0o111) or not os.access(path, os.X_OK):
        raise ValueError(f"{GATE_BINARY_ENV} is not executable: {path}")
    return Path(os.path.abspath(path))


def _load_gate_binary(helper: Path) -> Path:
    if not helper.is_file():
        raise ValueError(f"trusted gate bootstrap missing: {helper}")
    spec = importlib.util.spec_from_file_location("_psiv_trusted_gate_binary", helper)
    if spec is None or spec.loader is None:
        raise ValueError(f"cannot load trusted gate bootstrap: {helper}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return Path(module.gate_binary())


def _trusted_gate_binary() -> Path:
    if GATE_BINARY_ENV in os.environ:
        return _resolve_override(os.environ[GATE_BINARY_ENV])
    script = globals().get("__file__")
    if isinstance(script, str) and script != "<stdin>":
        script_path = Path(script)
        if script_path.is_file():
            return _load_gate_binary(script_path.resolve().parent / "gate_binary.py")
    raise ValueError(
        f"stdin execution requires {GATE_BINARY_ENV}; "
        "run pinned main's `psiv-gate local-inputs` directly"
    )


def main(argv: Sequence[str] | None = None) -> int:
    """Replace this process with `psiv-gate local-inputs <argv...>`."""
    args = list(sys.argv[1:] if argv is None else argv)
    try:
        binary = _trusted_gate_binary()
    except (OSError, ValueError) as exc:
        print(f"local inputs: refused: {exc}", file=sys.stderr, flush=True)
        return EXIT_REFUSED
    with suppress(OSError, ValueError):
        sys.stdout.flush()
    with suppress(OSError, ValueError):
        sys.stderr.flush()
    try:
        os.execv(os.fspath(binary), [os.fspath(binary), "local-inputs", *args])
    except OSError as exc:
        print(f"local inputs: refused: failed to exec {binary}: {exc}", file=sys.stderr, flush=True)
        return EXIT_REFUSED


if __name__ == "__main__":
    sys.exit(main())
