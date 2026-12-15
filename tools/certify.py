#!/usr/bin/env python3
"""Run the pinned comparison plan with the Rust verifier."""

if __package__:
    from . import native_verifier
else:
    import native_verifier


def main(argv=None):
    return native_verifier.launch("certify", argv=argv)


if __name__ == "__main__":
    raise SystemExit(main())
