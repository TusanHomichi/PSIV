#!/usr/bin/env python3
"""Compare six staff-roll captures with the pinned reference region."""

if __package__:
    from . import native_verifier
else:
    import native_verifier


def main(argv=None) -> int:
    return native_verifier.launch("ending", "staff", argv=argv)


if __name__ == "__main__":
    raise SystemExit(main())
