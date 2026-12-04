#!/usr/bin/env python3
"""Check retail `ps4.asm:N` citations against the local disassembly (issue #158).

    python3 tools/check_citations.py [--disasm PATH]

The disassembly is a local input (`reference/ps4disasm/ps4.asm`); on a public
clone the check says it was skipped and passes. When it is present, every
citation in the change's text files (every readable file without a NUL
byte, whatever its suffix) is read:

- `ps4.asm:N` and `ps4.asm:N-M` (or `N–M`, `N..M`) must name existing lines
  (`1..line count`), as must the compact `:N` that follows one in the same
  file (`ps4.asm:N` and `:M`; `Label`, `:N`) and a bare offset continuing a
  citation's list (`ps4.asm:N,M`; `ps4.asm:N/M`; `ps4.asm:N`, `M` with M of
  three digits or more, since a short number after a space is a count:
  `ps4.asm:N`, 20 entries), which has no label;
- where a label is named beside the citation (the forms in use: a backticked
  label then the citation, `Label (ps4.asm:N)`, `ps4.asm:N (Label)`,
  `Label, :N`), the citation must sit inside the routine the label opens or
  name a line that *uses* the label (the cited lines mention it, e.g. a
  `jsr`). A routine runs from its label to the next separator comment or the
  next label that is not a branch target inside it (`labels`). A citation that
  neither defines nor uses the label beside it is a mismatch;
- a citation without a neighbouring label is counted unverified, not failed;
  the count is printed;
- `ps4.asm:` then a digit that is not a citation (a ROM address written
  after it) fails: a citation is a line, and the check never reads a
  form it lacks as its leading number.

The label beside a citation is the word right before it, so prose puts each
label next to its own line, `` `A` (`ps4.asm:N`) and `B` (`ps4.asm:M`) ``;
`` `A` and `B` (`ps4.asm:N`, `ps4.asm:M`) `` reads `B` against N. A citation
split across two lines is unverified.

Exit 1 on a mismatch. Only label names and line numbers are printed; the
disassembly's content never leaves the process. `check_docs.py` runs this
after its other checks, prints its summary line (`citations: skipped` on a
clone without the disassembly) and folds the mismatches into its exit code.
"""

from __future__ import annotations

import argparse
import bisect
import re
import sys
from pathlib import Path

try:  # imported as `tools.check_citations` by tests and check_docs
    from tools.repo_files import repo_files
except ModuleNotFoundError:  # direct `python3 tools/check_citations.py`
    from repo_files import repo_files

DISASM = Path("reference") / "ps4disasm" / "ps4.asm"

#: A global label in the disassembly: column 0, name, colon.
LABEL = re.compile(r"^([A-Za-z_][A-Za-z0-9_]*):")
#: A label that names a branch target inside a routine, not a routine: the
#: disassembly's anonymous `loc_<address>` and its named loops.
LOCAL = re.compile(r"^loc_[0-9A-Fa-f]+$|Loop$")
#: The comment rule the disassembly puts between routines.
SEPARATOR = re.compile(r"^;\s*[-=]{10,}")
#: The range forms in use: `N-M`, `N–M` (an en dash) and `N..M`.
RANGE = r"(?:-|\u2013|\.\.)"
#: What may not follow a number: a word character, or a range whose end is
#: malformed (`N-Mx`), which would otherwise be read as the bare `N`.
END = rf"(?!\w|{RANGE}\d)"
#: A citation: `ps4.asm:N` or a range, or the compact follow-on `:N` / `:N-M`
#: (`ps4.asm:147452` and `:147483`; `loc_646DA`, `:134274-134292`) after a
#: space, a backtick, a bracket, a comma or a semicolon. The compact form
#: counts only in a file that also cites `ps4.asm:N`, so a `:12` elsewhere is
#: not read as one. A number runs to a non-word character, so a hex address
#: after `ps4.asm:` is never read as its leading digits (`TOKEN`); a full
#: citation may end in grep's colon (`ps4.asm:N: <the line>`).
CITATION = re.compile(rf"(?:(?P<full>ps4\.asm)|(?<=[\s`(,;])|^):(\d+)(?:{RANGE}(\d+))?"
                      rf"{END}(?(full)|(?!:))")
#: A bare offset continuing a citation's list (`ps4.asm:11213-11217,11250`;
#: `ps4.asm:2195`, `2598`; `ps4.asm:358/561`). It must end the list item (a
#: backtick, a comma, a slash, a semicolon, a bracket or the line's end
#: follows). Written tight against the separator (`N,M`, `N/M`) it is any
#: line; after a space or a backtick it has three digits or more, so a count
#: or a value after a citation (`ps4.asm:19206`, 153 entries;
#: `Cutscene_Reunion` (`:157791`, 0)) is not read as one.
SPACED = r"`?\s*[,/]\s*`?(?=\d{3})"
CONTINUATION = re.compile(rf"(?:[,/]|{SPACED})(\d+)(?:{RANGE}(\d+))?{END}(?!:)"
                          r"(?=[`\"']|\s*[,/;)\]}]|\.?\s*$|\.\s)")
#: A list item where a continuation would be, but with a tail the grammar does
#: not read (`N,999oops`, `N,99-`, `N / 999x` after `ps4.asm:`): it fails
#: like a malformed token. A spaced item with no tail (`N, 153 entries`) is
#: prose; a bare `N/M` is inside one token, which `TOKEN` checks.
BAD_CONTINUATION = re.compile(r"(?:,|(?:`?\s*,|`\s*/|\s+/|/(?=[\s`]))\s*`?(?=\d{3}))"
                              r"(\d+(?!\d)[^\s`),;\"'\]}]+)")
#: The token a citation is read from: `ps4.asm:` (or, in a citing file, the
#: compact `:`) then everything up to a space, a backtick, a bracket, a comma
#: or a semicolon.
TOKEN = re.compile(r"(?:(?P<full>ps4\.asm)|(?<=[\s`(,;])|^):(\d[^\s`),;\"'\]}]*)")
#: The whole of a token the check reads: a line or a range, a slash list
#: (`358/561`), an open end (`N+`, the table from N on) and a sentence's full
#: stop, or grep's colon after `ps4.asm:N`. A range split across two lines
#: (`N-` then `M`) is not one: write it on one line.
#: Any other token (a ROM address, `N-abc`, `N/999oops`) fails, so a form
#: the check cannot read is never passed over as its leading number.
ITEM = rf"\d+(?:{RANGE}\d+)?(?:/\d+(?:{RANGE}\d+)?)*"
WELL_FORMED = {True: re.compile(rf"{ITEM}\+?[.:]?"), False: re.compile(rf"{ITEM}\+?\.?")}

#: A citation may carry the disassembly's path (`reference/ps4disasm/ps4.asm:N`);
#: `\b` keeps the path from starting inside the label before it.
HEAD = r"(?:(?:\b[\w.-]+/)*ps4\.asm)?"
#: A label before a citation: a whole word, so the `asm` of `ps4.asm:N` and a
#: path segment are not read as one.
NAME = r"(?<![\w./])([A-Za-z_][A-Za-z0-9_]*)"
#: The label-beside-citation forms, tried in order on the citation's line. A
#: form names a citation when its line number starts where the citation's does.
PAIRS = (
    # `loc_5366`, ps4.asm:7596  /  `Label`; `ps4.asm:N`  /  `Label`, `:N`
    re.compile(rf"`?{NAME}`?\s*[,;]?\s*`?{HEAD}:(\d+)"),
    # Label (ps4.asm:N) / `Label` (`reference/ps4disasm/ps4.asm:N`)
    re.compile(rf"`?{NAME}`?\s*\(\s*`?{HEAD}:(\d+)"),
    # ps4.asm:N (Label)
    re.compile(rf"ps4\.asm:(\d+)(?:{RANGE}\d+)?`?\s*\(\s*`?([A-Za-z_][A-Za-z0-9_]*)`?\s*\)"),
)
#: The form whose label comes after the citation.
AFTER = 2


def labels(path: Path, rows: list[str] | None = None) -> dict[str, tuple[int, int]]:
    """`name -> (label line, body end)`, the body being the routine the label
    opens or sits in. `rows` is the file's lines when the caller has read them.

    A retail routine carries its own branch targets (`loc_51818`,
    `Title_LoadArtPtrsLoop`), so the body does not end at the next label: it
    ends before the next separator comment (`; ----`, `; ====`) or the next
    label that is not local (`LOCAL`), whichever comes first, and at the
    file's end for the last."""
    if rows is None:
        rows = path.read_text(errors="replace").splitlines()
    found = []
    separators = []  # 0-based rows holding a separator comment, ascending
    for row, line in enumerate(rows):
        match = LABEL.match(line)
        if match:
            found.append((match.group(1), row + 1))
        if SEPARATOR.match(line):
            separators.append(row)
    ends = {}
    following = None  # line of the next label that is not local, scanning back
    bounds = []
    for name, number in reversed(found):
        bounds.append(len(rows) if following is None else following - 1)
        if not LOCAL.search(name):
            following = number
    for (name, number), end in zip(found, reversed(bounds)):
        # The first separator at 0-based row `number` (line number + 1) or later.
        index = bisect.bisect_left(separators, number)
        if index < len(separators) and separators[index] < end:
            end = separators[index]
        ends.setdefault(name, (number, end))
    return ends


def paired_label(line: str, citation: re.Match) -> str | None:
    """The label named beside the citation on `line`, when the form names one."""
    for index, pattern in enumerate(PAIRS):
        number, name = (1, 2) if index == AFTER else (2, 1)
        for match in pattern.finditer(line):
            if match.start(number) == citation.start(2):
                return match.group(name)
    return None


def cited(line: str):
    """`(start, end, citation)` for each citation on `line`, in order; the
    citation is the match a label pairs with, None for a bare continuation,
    which is checked against the line count but has no label beside it. A
    malformed continuation is `(None, its text, None)`."""
    for cite in CITATION.finditer(line):
        start = int(cite.group(2))
        yield start, int(cite.group(3)) if cite.group(3) else start, cite
        position = cite.end()
        while more := CONTINUATION.match(line, position):
            start = int(more.group(1))
            yield start, int(more.group(2)) if more.group(2) else start, None
            position = more.end()
        if bad := BAD_CONTINUATION.match(line, position):
            yield None, bad.group(1), None


def text_of(path: Path) -> str | None:
    """A file's text, or None for a binary file (one holding a NUL byte) or one
    that cannot be read, such as a dangling link: every text file of the
    change is scanned, C, patches and tapes included, whatever its suffix."""
    try:
        data = path.read_bytes()
    except OSError:
        return None
    if b"\0" in data:
        return None
    return data.decode("utf-8", errors="replace")


def run(root: Path = Path("."), disasm: Path | None = None,
        files: list[str] | None = None) -> tuple[list[str], str]:
    """`(mismatch lines, summary)` for the change at `root`; an absent
    disassembly is reported as skipped and has no mismatches."""
    disasm = disasm or root / DISASM
    if not disasm.is_file():
        return [], f"citations: skipped (no {DISASM})"
    disasm_lines = disasm.read_text(errors="replace").splitlines()
    bodies = labels(disasm, disasm_lines)
    lines_total = len(disasm_lines)
    citations = verified = use_sites = unverified = 0
    mismatches = []
    for name in (files if files is not None else repo_files(root)):
        path = Path(name)
        text = text_of(root / path)
        if text is None:
            continue
        if "ps4.asm:" not in text:
            continue
        for number, line in enumerate(text.splitlines(), start=1):
            for token in TOKEN.finditer(line):
                if not WELL_FORMED[bool(token["full"])].fullmatch(token.group(2)):
                    mismatches.append(f"{path}:{number}: {token.group(0)} is not a "
                                      f"line citation")
            for start, end, cite in cited(line):
                if start is None:
                    mismatches.append(f"{path}:{number}: {end} is not a line citation")
                    continue
                citations += 1
                if start < 1 or end > lines_total or start > end:
                    mismatches.append(f"{path}:{number}: ps4.asm:{start}-{end} is past the "
                                      f"disassembly's {lines_total} lines")
                    continue
                label = cite and paired_label(line, cite)
                if label is None or label not in bodies:
                    unverified += 1
                    continue
                first, last = bodies[label]
                if first <= start and end <= last:
                    verified += 1
                elif re.search(rf"\b{re.escape(label)}\b",
                               "\n".join(disasm_lines[start - 1:end])):
                    use_sites += 1
                else:
                    mismatches.append(
                        f"{path}:{number}: {label} is at line {first}-{last}, not "
                        f"ps4.asm:{start}-{end}")
    summary = (f"citations: {citations} citation(s), {verified} label-verified, "
               f"{use_sites} use-site, {unverified} unverified, "
               f"{len(mismatches)} mismatch(es)")
    return mismatches, summary


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--disasm", type=Path, help=f"the disassembly (default {DISASM})")
    args = parser.parse_args(argv)
    mismatches, summary = run(Path("."), args.disasm)
    for line in mismatches:
        print(line)
    print(summary)
    return 1 if mismatches else 0


if __name__ == "__main__":
    sys.exit(main())

