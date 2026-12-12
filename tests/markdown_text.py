"""Read a Markdown file's fenced blocks, for the tests that look inside one
document (a quick start's shell block). The repository's documentation check
owns the full rules in rust/psiv-check/src/markdown.rs; this is the part those
tests need.
"""
from __future__ import annotations

import re
from collections.abc import Iterator

#: The info strings that mark a block of shell commands.
COMMAND_FENCE_LANGS = frozenset({"bash", "sh", "shell", "console"})

FENCE_OPEN_RE = re.compile(r"\A {0,3}(?P<fence>`{3,}|~{3,})(?P<info>.*)\Z")


def iter_fenced_lines(lines: list[str]) -> Iterator[tuple[int, str, str | None, bool]]:
    """`(index, text, info, delimiter)` per line; `info` is None outside a fenced block.

    A fence delimiter line reports the info string of the block it belongs to,
    so no content is ever read off a delimiter; `delimiter` marks those lines.
    """
    fence = None  # (character, length, info string)
    for index, text in enumerate(lines):
        current = None if fence is None else fence[2]
        delimiter = fence is not None
        if fence is None:
            open_match = FENCE_OPEN_RE.match(text)
            if open_match:
                fence_text, info = open_match["fence"], open_match["info"]
                # An info string may not contain a backtick in a backtick fence.
                if not (fence_text[0] == "`" and "`" in info):
                    fence = (fence_text[0], len(fence_text), info.strip())
                    current = fence[2]
                    delimiter = True
        elif re.match(rf"\A {{0,3}}{re.escape(fence[0])}{{{fence[1]},}}[ \t]*\Z", text):
            fence = None
        else:
            delimiter = False
        yield index, text, current, delimiter


def fence_language(info: str) -> str:
    """The language an info string names, lowercase; `''` for a bare block."""
    words = info.split()
    return words[0].lower() if words else ""
