#!/usr/bin/env python3
"""Check flash-only enemy attack observations with the Rust native verifier."""

if __package__:
    from . import native_verifier
else:
    import native_verifier


def main(argv=None) -> int:
    return native_verifier.launch("flash-attack", argv=argv)


if __name__ == "__main__":
    raise SystemExit(main())
