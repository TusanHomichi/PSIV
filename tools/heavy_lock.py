#!/usr/bin/env python3
"""Run the native lock command from a checkout.

    python3 tools/heavy_lock.py [--gate]
    python3 tools/heavy_lock.py status
    python3 tools/heavy_lock.py check-parent
    python3 tools/heavy_lock.py run [--priority] --class CLASS [--slots N] [--log FILE] -- <cmd...>

The Rust command owns the reservation and supervises the command it runs.
"""

from __future__ import annotations

import os
import sys
from collections.abc import Sequence
from contextlib import suppress

if __package__:
    from .gate_binary import gate_binary
else:
    # An absolute invocation may have a different checkout on PYTHONPATH.
    from gate_binary import gate_binary

EXIT_HELD_BY_PARENT = 2


def main(argv: Sequence[str] | None = None) -> int:
    """Replace this process with `psiv-gate lock <argv...>`."""
    args = list(sys.argv[1:] if argv is None else argv)
    try:
        binary = gate_binary()
    except ValueError as exc:
        print(f"heavy_lock.py: {exc}", file=sys.stderr, flush=True)
        return EXIT_HELD_BY_PARENT
    with suppress(OSError, ValueError):
        sys.stdout.flush()
    with suppress(OSError, ValueError):
        sys.stderr.flush()
    try:
        os.execv(os.fspath(binary), [os.fspath(binary), "lock", *args])
    except OSError as exc:
        print(f"heavy_lock.py: failed to exec {binary}: {exc}", file=sys.stderr, flush=True)
        return EXIT_HELD_BY_PARENT


if __name__ == "__main__":
    sys.exit(main())
