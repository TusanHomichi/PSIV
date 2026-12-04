"""Read a Markdown file's fenced blocks and heading anchors, for the tests
that look inside one document (the feature map's ledger, a quick start's
shell block). The repository's documentation check owns the full rules in
rust/psiv-check/src/markdown.rs; this is the part those tests need.
"""
from __future__ import annotations

import re
from collections.abc import Iterator

#: The info strings that mark a block of shell commands.
COMMAND_FENCE_LANGS = frozenset({"bash", "sh", "shell", "console"})

FENCE_OPEN_RE = re.compile(r"\A {0,3}(?P<fence>`{3,}|~{3,})(?P<info>.*)\Z")
HEADING_RE = re.compile(r"\A {0,3}#{1,6}(?:[ \t]+(?P<text>.*?))?[ \t]*\Z")
CLOSING_HASHES_RE = re.compile(r"[ \t]+#+[ \t]*\Z")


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


def slugify(text: str) -> str:
    """GitHub's anchor slug for one heading's rendered text."""
    kept = [char for char in text.lower() if char.isalnum() or char in " -_"]
    return "".join(kept).replace(" ", "-")


def heading_slugs(lines: list[str]) -> set[str]:
    """Every anchor a file's headings define, duplicates numbered in order."""
    seen: dict[str, int] = {}
    slugs: set[str] = set()
    for _, text, info, _ in iter_fenced_lines(lines):
        match = HEADING_RE.match(text) if info is None else None
        slug = slugify(CLOSING_HASHES_RE.sub("", match["text"] or "")) if match else ""
        if not slug:
            continue
        if slug in seen:
            seen[slug] += 1
            slug = f"{slug}-{seen[slug]}"
        else:
            seen[slug] = 0
        slugs.add(slug)
    return slugs
