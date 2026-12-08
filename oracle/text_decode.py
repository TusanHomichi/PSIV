"""Window-font charset table (`general/tables/wincharset.asm`) and name decoder.

Standalone stdlib-only decoder for oracle capture scripts and fixture provenance
so `oracle/` has zero runtime imports from `psiv_tools`.
"""

from __future__ import annotations

from collections.abc import Iterable


class TextDecodeError(ValueError):
    """Raised when decoded menu/name bytes contain an invalid window glyph."""


def _charset(pairs: Iterable[tuple[int, str]]) -> dict[int, str]:
    table: dict[int, str] = {}
    for value, char in pairs:
        if value in table:
            raise TextDecodeError(f"charset value 0x{value:02X} assigned twice")
        table[value] = char
    return table


def _span(first: str, last: str, base: int) -> list[tuple[int, str]]:
    """One `charset 'a', 'z', base` directive."""
    return [(base + i, chr(c)) for i, c in enumerate(range(ord(first), ord(last) + 1))]


# `general/tables/wincharset.asm`, directive for directive. $56 is the
# middle dot (0xB7 in the iso-8859-1 source file).
WINDOW_CHARSET: dict[int, str] = _charset([
    *_span("A", "Z", 1),
    *_span("a", "z", 57),
    *_span("0", "9", 27),
    (0, " "),
    (0x31, "-"),
    (0x32, "!"),
    (0x33, "?"),
    (0x34, ":"),
    (0x53, "."),
    (0x54, "'"),
    (0x55, ","),
    (0x56, "·"),
])


def decode_name(data: bytes) -> str:
    """Decode a menu/character name-table byte sequence under WINDOW_CHARSET."""
    out = []
    for index, byte in enumerate(data):
        char = WINDOW_CHARSET.get(byte)
        if char is None:
            raise TextDecodeError(
                f"name byte 0x{byte:02X} at offset {index} is not in the window charset"
            )
        out.append(char)
    return "".join(out)
