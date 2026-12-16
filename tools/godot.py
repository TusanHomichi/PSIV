#!/usr/bin/env python3
"""Run the Rust verifier’s Godot commands."""

if __package__:
    from . import native_verifier
else:
    import native_verifier


def main(argv=None) -> int:
    return native_verifier.launch("godot", argv=argv)


if __name__ == "__main__":
    raise SystemExit(main())
