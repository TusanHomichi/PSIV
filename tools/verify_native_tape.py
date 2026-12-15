#!/usr/bin/env python3
"""Replay and verify a campaign tape using the Rust native verifier."""

if __package__:
    from . import native_verifier
else:
    import native_verifier


def main(argv=None) -> int:
    return native_verifier.launch("tape", argv=argv)


if __name__ == "__main__":
    raise SystemExit(main())
