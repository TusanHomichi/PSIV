"""Add palette-index render inputs without changing accepted pack pictures.

Existing PNGs are indexed already. Replacing their PLTE with (index,0,0)
preserves exact pixel identity even when several CRAM slots share an RGB.
The renderer samples the index, never guesses a CRAM slot from an RGB value.
"""

from __future__ import annotations

from . import png


def index_png(data: bytes) -> bytes:
    """Preserve IDAT, dimensions and transparency; encode the CRAM index in R.
    A chunk that runs past the end of `data`, or an IHDR shorter than its 13
    bytes, raises `ValueError`."""
    if not data.startswith(png.PNG_SIGNATURE):
        raise ValueError("palette-index input is not a PNG")
    output = bytearray(data[:8])
    found = False
    for at, kind, payload in png.parse_chunks(data, check_crc=False):
        if kind == b"IHDR":
            if len(payload) < 13:
                raise ValueError(f"palette-index input has a {len(payload)}-byte IHDR")
            if payload[9] != 3:
                raise ValueError("palette-index input must be an indexed PNG")
        if kind == b"PLTE":
            output += png.chunk(kind, bytes(v for i in range(len(payload) // 3)
                                            for v in (i, 0, 0)))
            found = True
        else:
            output += data[at:at + len(payload) + 12]
    if not found:
        raise ValueError("palette-index input has no palette")
    return bytes(output)
