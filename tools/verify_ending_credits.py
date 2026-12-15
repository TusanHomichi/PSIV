#!/usr/bin/env python3
"""Compare eight credits captures with the pinned reference frames."""

if __package__:
    from . import native_verifier
else:
    import native_verifier


def main(argv=None) -> int:
    return native_verifier.launch("ending", "credits", argv=argv)


if __name__ == "__main__":
    raise SystemExit(main())
