#!/usr/bin/env python3
"""Replay campaign chapters with the Rust native verifier."""

if __package__:
    from . import native_verifier
else:
    import native_verifier


def main(argv=None) -> int:
    return native_verifier.launch("route", argv=argv)


if __name__ == "__main__":
    raise SystemExit(main())
