#!/usr/bin/env python3
"""Check this repository's Markdown: relative links, heading anchors and command paths.

Run from the repository root:

    python3 tools/check_docs.py

Every Markdown file of the change - the paths `tools/repo_files.py` lists, what
a commit made with `git add -A` would contain, a new unstaged file included -
is scanned, and fenced code blocks and inline code are skipped as content:

- a relative `[text](target)` link, `target#anchor` included, must resolve to an
  existing file or directory; a bare `#anchor` points at the current file;
  links carrying a scheme or host (`https:`, `mailto:`, `//host/...`) and
  site-absolute links (`/docs/...`) are skipped;
- an anchor must name a heading of the target Markdown file, slugged the way
  GitHub does it: lowercase, everything but letters, digits, spaces, hyphens
  and underscores dropped, spaces turned into hyphens, and a repeated slug
  numbered `-1`, `-2`, ... in document order;
- every `yaml` (or `yml`) block must parse (PyYAML `safe_load`): a broken quote
  turns a YAML record into text no tool can read;
- no document is a run record (issue #119). Runs, receipts and task graphs
  live in commits, issues and pull requests (`docs/AGENT_WORKFLOW.md`), so the
  checker refuses the shapes the deleted records had: a file named or titled
  as a ledger, receipt, journal or archive (a word of its name or title is
  one of `RECORD_WORDS`: `LANE_LEDGER.md`, "Native playability - evidence
  ledger", "Implementation archive"), as a run log ("log" beside a
  `RUN_WORDS` word: `RUNNER_LOG_KURAN.md`, "Runner log"; a document about the
  game's message log, `MESSAGE_LOG.md`, is research and passes) or as a work
  history ("history" beside a `WORK_WORDS` word: `IMPLEMENTATION_HISTORY`,
  "Lane history"; a lore document, "The history of Algo", passes); a title
  carrying a date ("Dispatch tiers (2026-08-15)"); a table with
  `DATED_ROWS_LIMIT` or more rows that open with a date (`| 2026-09-23 |
  lane | ...`); and a `yaml` block that holds a task graph (a mapping anywhere
  in it with a `TASK_GRAPH_KEYS` key: `nodes`, `depends_on` or
  `next_action`); and a pointer to a run's evidence directory
  (`EVIDENCE_PATH_RE`: `build/lane-evidence/...`, `build/lanes/<id>/`, or a
  tool's timestamped receipt, `build/gate/20261018T025426Z-3bddaba`); and a
  lane's name or id (`LANE_NAME_RE`: `oracle-lane's`, `lane A4`; issue #120).
  The lane-name rule also reads the comments and docstrings of tracked
  Python, Rust, GDScript and shell (`CODE_PATTERNS`), with this checker's own
  examples exempt line by line (`LANE_NAME_EXEMPT`).
  Research documents pass: a dated heading or a dated
  chronology entry (`## 2026-10-03 - Rounds that open no party command
  window`), a date inside a table cell, and `CHANGELOG.md` (one word) are all
  allowed. A known limit: a record written as prose under a neutral title,
  with dated bold paragraphs (`**BioPlant checkpoint (2026-09-23):** ...`, as
  in BIOPLANT_NATIVE (commit 0faa91b^)), passes, because a rule against dated
  paragraphs would refuse research notes too;
- inside a `bash`, `sh`, `shell` or `console` block, every token naming a path
  under `docs/`, `godot/`, `oracle/`, `psiv_tools/`, `rust/`, `tests/` or
  `tools/` (optionally behind `./` or `$PWD/`) must exist, and a token with a
  `*` must match at least one file of the change;
- no line, fenced or not, names a host-absolute home path (`/home/<user>`,
  `/Users/<user>`, a `file://` URL's included; a network URL's path is not
  one): it works on one machine only. Write a `~/`-relative path,
  an environment variable such as `$PSIV_GODOT`, or a placeholder.

- no line, fenced or not, writes out a version a `PIN_FILES` file pins (the
  Godot version in `.godot-version`, the Rust toolchain in
  `rust-toolchain.toml`): a document points at the file, so a version bump
  changes one line (issue #133).

Paths written outside links are checked too: `tools/check_paths.py` (issue
#114) fails on a repository path, file name or Markdown section that Rust,
GDScript, Python, shell, C, a campaign route or Markdown prose and inline code
names and the tree does not have. It runs here so both gate tiers carry it
without a command of their own.

Retail citations are checked here for the same reason: `tools/check_citations.py`
(issue #158) reads every `ps4.asm:N` against the local disassembly when it is
present - the line exists, and a label named beside it opens or uses that line -
and prints its own summary line, `citations: skipped` on a clone without it.
`tools/check_rom_tables.py` (issue #149) runs here too: it fails a file that
carries a copy of the cartridge's battle tables, and says its record scan was
skipped on a clone without the runtime pack.

A path git ignores is a local input (`AGENTS.md`, "Protect local inputs and
evidence"), not repository content - and not a file of the change either: the
ROM, `reference/`, generated packs, saves and captures live outside Git, so a
link or a command path naming one resolves only in a prepared checkout. The
checker skips those wherever it meets them, and stays green in a fresh clone.

Problems print one per line as `path:line: message`, followed by a summary
count. The counts are of the links, anchors and paths inspected; a link with a
scheme or host is passed over without being counted. Exit status is 1 when a
problem was found, 0 when the tree is clean, and 2 when the checker cannot run
at all: no repository, not started from its root, or PyYAML missing.
"""

from __future__ import annotations

import fnmatch
import os
import re
import shlex
import subprocess
import sys
from pathlib import Path
from urllib.parse import unquote

try:
    import yaml
except ModuleNotFoundError:  # reported by `main`: the checker cannot run without it
    yaml = None

try:  # imported as `tools.check_docs`: the suite, and the gate's `PYTHONPATH=.`
    from tools.repo_files import ignored_paths, repo_files, select
except ModuleNotFoundError:  # `python3 tools/check_docs.py` puts `tools/` itself on sys.path
    from repo_files import ignored_paths, repo_files, select

CHECKED_PATH_PREFIXES = (
    "docs/",
    "godot/",
    "oracle/",
    "psiv_tools/",
    "rust/",
    "tests/",
    "tools/",
)

# `$PWD/` survives shell word splitting only when the quotes around it are
# stripped first; keep both spellings so either reading of a token works.
PATH_STRIPPED_PREFIXES = ("./", "$PWD/", "${PWD}/", '"$PWD/', '"${PWD}/')

COMMAND_FENCE_LANGS = frozenset({"bash", "sh", "shell", "console"})

#: Words of a file name or title (split on anything but letters and digits, any
#: case) that name a run record: a receipt ledger, a journal, a history or an
#: archive (issue #119).
RECORD_WORDS = frozenset({"RUNLOG", "JOURNAL", "LEDGER", "LEDGERS", "RECEIPT", "RECEIPTS",
                          "ARCHIVE", "ARCHIVED"})
#: "Log" names a run record only beside a word for a run or a lane (`RUNNER_LOG`,
#: "Run log"): the game has a message log, and a document about it is research.
LOG_WORDS = frozenset({"LOG", "LOGS"})
RUN_WORDS = frozenset({"RUN", "RUNS", "RUNNER", "LANE", "LANES"})
#: "History" names a run record only beside a word for the work
#: (`IMPLEMENTATION_HISTORY`, "Lane history"): the game's world has a history,
#: and a lore document about it is research.
HISTORY_WORDS = frozenset({"HISTORY", "HISTORIES"})
WORK_WORDS = RUN_WORDS | frozenset({"IMPLEMENTATION", "INTEGRATION"})
#: A date in a document's title marks it a dated record ("Dispatch tiers (2026-08-15)").
DATE_RE = re.compile(r"\b\d{4}-\d{2}-\d{2}\b")
#: Rows opening with a date that make a table a dated receipt ledger.
DATED_ROWS_LIMIT = 3
DATED_ROW_RE = re.compile(r"\A {0,3}\|\s*\d{4}-\d{2}-\d{2}\b")
#: A pointer to a run's evidence directory: local receipts no reader of the doc
#: can open. That is a lane's evidence (`build/lane-evidence/...`,
#: `build/x86-evidence/`), a lane's archived build (`build/lanes/<id>/`) and a
#: tool's timestamped receipt (`build/gate/20261018T025426Z-3bddaba`,
#: `build/certify/20261006T230810Z-1b01ee7/`). A template
#: (`build/gate/<UTC stamp>-<sha>/`) names where receipts go, and passes.
EVIDENCE_PATH_RE = re.compile(
    r"\bbuild/(?:[\w.-]*evidence\b|lanes\b|(?:[\w.-]+/)*\d{8}T\d{6}Z-[0-9a-f]{7,40}\b)")
#: The files that own a toolchain version, and how to read it from each. A
#: document points at the file, so a version bump is one line (issue #133).
PIN_FILES = {
    ".godot-version": re.compile(r"\A\s*(?P<version>\S+)\s*\Z"),
    "rust-toolchain.toml": re.compile(r"^channel\s*=\s*\"(?P<version>[^\"]+)\"", re.M),
}
#: A delivery lane's name, the attribution of a finding to whoever ran it
#: (issue #120): a hyphenated name ending in "lane" (`oracle-lane's`,
#: `battle-scout-lane`) or a lane id (`lane A4`, `lanes P88b`). A document says
#: what the cartridge does and how to reproduce it; who found it is in the Git log.
LANE_NAME_RE = re.compile(r"\b[\w-]+-lanes?(?:'s)?(?![\w-])|\b[Ll]anes? [A-Z]{1,4}\d+[a-z]?\b")
#: The code whose comments and docstrings are read for lane names too.
CODE_PATTERNS = ("*.py", "*.rs", "*.gd", "*.sh")
#: Lines that name a lane on purpose: this checker's own examples, by file and
#: exact line text. An entry that matches no line is itself a problem.
LANE_NAME_EXEMPT = {
    ("tools/check_docs.py",
     "lane's name or id (`LANE_NAME_RE`: `oracle-lane's`, `lane A4`; issue #120)."),
    ("tools/check_docs.py",
     '#: (issue #120): a hyphenated name ending in "lane" (`oracle-lane\'s`,'),
    ("tools/check_docs.py",
     "#: `battle-scout-lane`) or a lane id (`lane A4`, `lanes P88b`). A document says"),
}
#: Keys that make a `yaml` block a task graph.
TASK_GRAPH_KEYS = frozenset({"nodes", "depends_on", "next_action"})
YAML_FENCE_LANGS = frozenset({"yaml", "yml"})

SCHEME_RE = re.compile(r"\A[A-Za-z][A-Za-z0-9+.\-]*:")
FENCE_OPEN_RE = re.compile(r"\A {0,3}(?P<fence>`{3,}|~{3,})(?P<info>.*)\Z")
HEADING_RE = re.compile(r"\A {0,3}(?P<hashes>#{1,6})(?:[ \t]+(?P<text>.*?))?[ \t]*\Z")
CLOSING_HASHES_RE = re.compile(r"[ \t]+#+[ \t]*\Z")
INLINE_CODE_RE = re.compile(r"(`+).+?\1")
LINK_RE = re.compile(r"\[[^\]]*\]\((?P<target>[^()]*(?:\([^()]*\)[^()]*)*)\)")
SHELL_ASSIGNMENT_RE = re.compile(r"\A[A-Za-z_][A-Za-z0-9_]*=(?P<value>.+)\Z", re.DOTALL)
SHELL_PUNCTUATION = ".,;:)]}\"'"
# A home directory spelled out for one machine: `/home/<user>` or
# `/Users/<user>` ending in `/`, whitespace, punctuation or the line's end. A
# path inside a longer one (`a/home/b/`, `~/home/b/`) is not one; neither is the
# path of a network URL, which `host_home_paths` blanks out first.
HOST_HOME_RE = re.compile(
    r"(?<![\w.~/$-])/(?:home|Users)/[A-Za-z0-9._-]+?(?=[/\s.,;:)\]}>\"'`]|\Z)"
)
# A URL with a scheme; `file:` URLs name local paths and stay checked.
URL_RE = re.compile(r"\b(?P<scheme>[A-Za-z][A-Za-z0-9+.\-]*)://\S*")


def host_home_paths(text: str) -> list[str]:
    """The host-absolute home paths one line names.

    A network URL (`https://example.com/home/x`) is a remote path, so it is
    blanked before the scan; a `file://` URL keeps its path, which is local.
    """
    def blank(match: re.Match) -> str:
        if match["scheme"].lower() == "file":
            return " " * len("file://") + match.group(0)[len("file://"):]
        return " " * len(match.group(0))

    return [found.group(0) for found in HOST_HOME_RE.finditer(URL_RE.sub(blank, text))]


def git_stdout(*args: str) -> str:
    """`git args` output, run at the repository root."""
    proc = subprocess.run(
        ["git", *args], capture_output=True, text=True, cwd=Path.cwd(), check=False
    )
    if proc.returncode != 0:
        failure = f"check_docs: git {' '.join(args)} failed: {proc.stderr.strip()}"
        print(failure, file=sys.stderr)
        raise SystemExit(2)
    return proc.stdout


#: The answers `is_ignored` has given during one `check_tree` run, which reads
#: a tree that does not change under it; None outside a run.
_ignored_answers: dict[str, bool] | None = None


def is_ignored(path: str) -> bool:
    """True when git ignores `path`, which marks it a local input
    (`tools/repo_files.py` `ignored_paths`, asked at the repository root)."""
    if _ignored_answers is None:
        return path in ignored_paths([path])
    if path not in _ignored_answers:
        _ignored_answers[path] = path in ignored_paths([path])
    return _ignored_answers[path]


def iter_fenced_lines(lines: list[str]):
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
        elif re.match(
            rf"\A {{0,3}}{re.escape(fence[0])}{{{fence[1]},}}[ \t]*\Z", text
        ):
            fence = None
        else:
            delimiter = False
        yield index, text, current, delimiter


def fence_language(info: str) -> str:
    """The language an info string names, lowercase; `''` for a bare block."""
    return info.split()[0].lower() if info.split() else ""


def slugify(text: str) -> str:
    """GitHub's anchor slug for one heading's rendered text."""
    kept = [char for char in text.lower() if char.isalnum() or char in " -_"]
    return "".join(kept).replace(" ", "-")


def heading_slugs(lines: list[str]) -> set[str]:
    """Every anchor a file's headings define, duplicates numbered in order."""
    seen: dict[str, int] = {}
    slugs: set[str] = set()
    for _, text, info, _ in iter_fenced_lines(lines):
        if info is not None:
            continue
        match = HEADING_RE.match(text)
        if match is None:
            continue
        heading = CLOSING_HASHES_RE.sub("", match["text"] or "")
        slug = slugify(heading)
        if not slug:
            continue
        if slug in seen:
            seen[slug] += 1
            slug = f"{slug}-{seen[slug]}"
        else:
            seen[slug] = 0
        slugs.add(slug)
    return slugs


def strip_inline_code(text: str) -> str:
    """`text` with code spans blanked out, so their content is not read."""
    return INLINE_CODE_RE.sub(lambda match: " " * len(match.group(0)), text)


def link_targets(text: str) -> list[str]:
    """The raw targets of every inline `[text](target)` link on one line."""
    return [match["target"] for match in LINK_RE.finditer(text)]


def split_link_target(raw: str) -> tuple[str, str] | None:
    """`(path, fragment)` of a link target, or None when it is not checked.

    A target with a scheme, a host or a leading slash is not repository
    content, so it is skipped rather than resolved.
    """
    target = raw.strip()
    words = target.split()
    bracketed = target.startswith("<") and target.endswith(">")
    if bracketed:
        target = target[1:-1].strip()
    elif len(words) > 1:
        target = words[0]  # drop a `"title"` after the path
    if not target or target.startswith("/") or SCHEME_RE.match(target):
        return None  # `//host/...` starts with a slash and is skipped here too
    path, _, fragment = target.partition("#")
    return unquote(path), unquote(fragment)


def shell_words(line: str) -> list[str]:
    """One command line's words, quotes and comments removed."""
    try:
        return shlex.split(line, comments=True)
    except ValueError:  # an unbalanced quote: fall back to a plain split
        return line.split()


def path_token(word: str) -> str | None:
    """The repository path a shell word names, or None when it names none."""
    for prefix in PATH_STRIPPED_PREFIXES:
        if word.startswith(prefix):
            word = word[len(prefix) :]
            break
    word = word.rstrip(SHELL_PUNCTUATION)
    return word if word.startswith(CHECKED_PATH_PREFIXES) else None


def command_paths(line: str) -> list[str]:
    """The repository paths a command line names, in order."""
    found = []
    for word in shell_words(line):
        candidates = [word]
        assignment = SHELL_ASSIGNMENT_RE.match(word)
        if assignment:
            candidates.append(assignment["value"])
        for candidate in candidates:
            path = path_token(candidate)
            if path is not None:
                found.append(path)
    return found


def check_path(path: str, files: list[str]) -> str | None:
    """A message when `path` names nothing in the change, else None."""
    if "*" in path or "?" in path:
        if any(fnmatch.fnmatchcase(name, path) for name in files):
            return None
        if is_ignored(path):
            return None
        return f"command glob matches no tracked file: {path}"
    if Path(path).exists() or is_ignored(path):
        return None
    return f"command path not found: {path}"


def check_link(
    source: str, line: int, raw: str, slugs: dict[str, set[str]]
) -> tuple[list[str], int, int]:
    """Problems and the link/anchor counts for one link target."""
    parsed = split_link_target(raw)
    if parsed is None:
        return [], 0, 0
    path, fragment = parsed
    target = os.path.normpath(os.path.join(os.path.dirname(source), path)) if path else source
    if target == os.pardir or target.startswith(os.pardir + os.sep):
        return [f"{source}:{line}: link climbs out of the repository: {raw.strip()}"], 1, 0
    if path and not Path(target).exists():
        if is_ignored(target):
            return [], 1, 0
        return [f"{source}:{line}: broken link target: {raw.strip()}"], 1, 0
    anchors = slugs.get(target)
    if fragment and anchors is not None:
        if fragment not in anchors:
            where = f"{target}#{fragment}" if path else f"#{fragment}"
            return [f"{source}:{line}: broken anchor: {where}"], 1, 1
        return [], 1, 1
    return [], 1, 0


def check_yaml(name: str, line: int, body: list[str]) -> str | None:
    """A problem line when the `yaml` block opened at `line` does not parse,
    or parses to a task graph."""
    try:
        data = yaml.safe_load("\n".join(body))
    except yaml.YAMLError as error:
        # The context mark is where the broken construct opened (a quote's
        # first character), which is the line to fix; the problem mark can sit
        # at the end of the block.
        mark = getattr(error, "context_mark", None) or getattr(error, "problem_mark", None)
        at = line + 1 + mark.line if mark is not None else line
        reason = "; ".join(
            part for part in (getattr(error, "context", None), getattr(error, "problem", None))
            if part
        ) or str(error).splitlines()[0]
        return f"{name}:{at}: yaml block does not parse: {reason}"
    keys = task_graph_keys(data)
    if keys:
        return (f"{name}:{line}: yaml block is a task graph ({', '.join(sorted(keys))}): "
                "task graphs belong in issues and pull requests")
    return None


def record_words(text: str) -> list[str]:
    """The words of `text` that name a run record, sorted; empty when none do."""
    words = {word.upper() for word in re.split(r"[^A-Za-z0-9]+", text) if word}
    found = words & RECORD_WORDS
    if words & RUN_WORDS:
        found |= words & LOG_WORDS
    if words & WORK_WORDS:
        found |= words & HISTORY_WORDS
    return sorted(found)


def record_name_problem(name: str) -> str | None:
    """A message when the file `name` is named as a run record, else None."""
    found = record_words(Path(name).name.rsplit(".", 1)[0])
    if found:
        return (f"{name}:1: run record file name ({found[0]}): runs and receipts "
                "belong in commits, issues and pull requests")
    return None


def document_title(lines: list[str]) -> tuple[int, str] | None:
    """`(line, text)` of the document's title: its first `#` heading, or, in a
    document without one, its first non-blank line outside a fenced block (a
    chapter of a split record opened with an italic "part of the ... ledger")."""
    first = None
    for index, text, info, _ in iter_fenced_lines(lines):
        if info is not None or not text.strip():
            continue
        heading = HEADING_RE.match(text)
        if heading and len(heading["hashes"]) == 1:
            return index + 1, heading["text"] or ""
        if first is None:
            first = (index + 1, text)
    return first


def record_title_problem(name: str, lines: list[str]) -> str | None:
    """A message when the document's title names it a run record or dates it."""
    title = document_title(lines)
    if title is None:
        return None
    line, text = title
    found = record_words(text)
    if found:
        return (f"{name}:{line}: run record title ({found[0].lower()}): runs and receipts "
                "belong in commits, issues and pull requests")
    date = DATE_RE.search(text)
    if date:
        return (f"{name}:{line}: dated title ({date.group(0)}): a dated record belongs in "
                "commits, issues and pull requests")
    return None


def task_graph_keys(data) -> set[str]:
    """The `TASK_GRAPH_KEYS` that any mapping inside parsed yaml `data` holds."""
    found: set[str] = set()
    if isinstance(data, dict):
        found |= TASK_GRAPH_KEYS & {key for key in data if isinstance(key, str)}
        for value in data.values():
            found |= task_graph_keys(value)
    elif isinstance(data, list):
        for value in data:
            found |= task_graph_keys(value)
    return found


def pinned_versions(root: Path) -> dict[str, re.Pattern]:
    """The pin file of each version `PIN_FILES` pins at `root`, with the
    pattern that finds the version written out: not inside a longer number
    (`4.7.10`, `14.7.1`), but behind a `v` (`v4.7.1`)."""
    pins = {}
    for name, reader in PIN_FILES.items():
        try:
            found = reader.search((root / name).read_text(encoding="utf-8"))
        except OSError:
            continue
        if found:
            version = re.escape(found["version"])
            pins[name] = re.compile(rf"(?<![\d.]){version}(?!\d|\.\d)")
    return pins


def _quote_aware_comment(line: str, marker: str, state: dict) -> str | None:
    """The comment text of one code line, or None: from `marker` (`//` or `#`)
    outside a string literal to the end of the line. Rust's `/* */` blocks are
    followed across lines through `state`. A `#` counts only at the start of a
    word, so shell's `$#` and `${#x}` are not comments."""
    found, quote, index = [], None, 0
    while index < len(line):
        if state.get("block"):
            end = line.find("*/", index)
            found.append(line[index:] if end < 0 else line[index:end])
            if end < 0:
                return " ".join(found)
            state["block"], index = False, end + 2
            continue
        char = line[index]
        if quote:
            if char == "\\":
                index += 2
                continue
            if char == quote:
                quote = None
        elif marker == "//" and line.startswith("'\"'", index):
            index += 3  # Rust's character literal for a double quote
            continue
        elif char == '"' or (char == "'" and marker == "#"):
            quote = char
        elif line.startswith(marker, index) and (
                marker == "//" or index == 0 or line[index - 1] in " \t;"):
            found.append(line[index:])
            return " ".join(found)
        elif marker == "//" and line.startswith("/*", index):
            state["block"], index = True, index + 2
            continue
        index += 1
    return " ".join(found) or None


def code_comments(name: str, text: str, needles: tuple[str, ...] = ()):
    """`(line, text)` of every comment and docstring line in the code `name`.

    With `needles`, a caller looking only for comments that hold one of them
    gets those alone: a line holding none is not read for a comment, beyond
    what a Rust `/* */` block needs to be followed across it."""
    lines = text.splitlines()
    if name.endswith(".py"):
        import ast
        import io
        import tokenize
        import warnings
        try:
            for token in tokenize.generate_tokens(io.StringIO(text).readline):
                if token.type == tokenize.COMMENT:
                    yield token.start[0], token.string
            with warnings.catch_warnings():
                warnings.simplefilter("ignore", SyntaxWarning)  # another file's escapes
                tree = ast.parse(text)
        except (SyntaxError, tokenize.TokenError):
            return
        for node in ast.walk(tree):
            if isinstance(node, (ast.Module, ast.ClassDef, ast.FunctionDef,
                                 ast.AsyncFunctionDef)) and node.body:
                first = node.body[0]
                if (isinstance(first, ast.Expr) and isinstance(first.value, ast.Constant)
                        and isinstance(first.value.value, str)):
                    for number in range(first.lineno, first.end_lineno + 1):
                        yield number, lines[number - 1]
        return
    marker = "//" if name.endswith(".rs") else "#"
    state: dict = {}
    for number, line in enumerate(lines, 1):
        if needles and not any(needle in line for needle in needles) and (
                marker == "#" or ("*/" if state.get("block") else "/*") not in line):
            continue  # no needle, and the line cannot open or close a block
        comment = _quote_aware_comment(line, marker, state)
        if comment:
            yield number, comment


def lane_name_problems(root: Path, files: list[str] | None = None) -> list[str]:
    """Lane names in the comments and docstrings of tracked code (issue #120).
    `files` is `repo_files(root)` when the caller has listed it."""
    problems, matched = [], set()
    code = select(files, CODE_PATTERNS) if files is not None else repo_files(root, CODE_PATTERNS)
    for name in code:
        try:
            text = (root / name).read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        # Every match holds "lane" or "Lane", and a comment is text of its
        # line: a file without either has nothing to tokenize.
        if "lane" not in text and "Lane" not in text:
            continue
        lines = text.splitlines()
        for number, comment in code_comments(name, text, ("lane", "Lane")):
            if not LANE_NAME_RE.search(comment):
                continue
            key = (name, lines[number - 1].strip())
            if key in LANE_NAME_EXEMPT:
                matched.add(key)
                continue
            for found in LANE_NAME_RE.findall(comment):
                problems.append(f"{name}:{number}: lane name ({found}): say what the code "
                                "does or which document owns the finding")
    if Path(__file__).resolve().parents[1] == root.resolve():
        for name, line in sorted(LANE_NAME_EXEMPT - matched):
            problems.append(f"tools/check_docs.py: LANE_NAME_EXEMPT matches no line of {name}: "
                            f"{line}")
    return problems


def check_tree(files: list[str] | None = None) -> tuple[list[str], list[int]]:
    """Every problem in the tree, and the files/links/anchors/paths counts.

    The tree is the working directory, which `main` has checked is the
    repository root; `files` is `repo_files` there, listed here when the
    caller has not. Whether Git ignores a path is asked once per path.
    """
    global _ignored_answers
    _ignored_answers = {}
    try:
        return _check_tree(Path.cwd(), files)
    finally:
        _ignored_answers = None


def _markdown_problems(name: str, lines: list[str], slugs: dict[str, set[str]],
                       pins: dict[str, re.Pattern], files: list[str],
                       counts: list[int]) -> list[str]:
    """One Markdown file's problems, read in one pass over its lines."""
    problems = [message for message in (record_name_problem(name),
                                        record_title_problem(name, lines)) if message]
    home, evidence, fenced, dated = [], [], [], []
    block = None  # (opening line, body) of the yaml block being read
    for index, text, info, delimiter in iter_fenced_lines(lines):
        line = index + 1
        for path in host_home_paths(text):
            home.append(f"{name}:{line}: host-absolute home path: {path}")
        for pin, pattern in pins.items():
            found = pattern.search(text)
            if found:
                home.append(f"{name}:{line}: pinned version {found.group(0)} "
                            f"written out: point at {pin}, its one owner")
        for found in EVIDENCE_PATH_RE.findall(text):
            evidence.append(f"{name}:{line}: run evidence path ({found}): receipts "
                            "belong in commits, issues and pull requests")
        for found in LANE_NAME_RE.findall(text):
            evidence.append(f"{name}:{line}: lane name ({found}): say what was found "
                            "and how to reproduce it; who found it is in the Git log")
        if info is not None and fence_language(info) in YAML_FENCE_LANGS:
            if not delimiter:
                block[1].append(text)
            elif block is None:
                block = (line, [])
            else:
                counts[4] += 1
                message = check_yaml(name, *block)
                if message:
                    fenced.append(message)
                block = None
        elif info is None:
            if DATED_ROW_RE.match(text):
                dated.append(line)
            for raw in link_targets(strip_inline_code(text)):
                found, links, anchors = check_link(name, line, raw, slugs)
                fenced += found
                counts[1] += links
                counts[2] += anchors
        elif fence_language(info) in COMMAND_FENCE_LANGS:
            for path in command_paths(text):
                counts[3] += 1
                message = check_path(path, files)
                if message:
                    fenced.append(f"{name}:{line}: {message}")
    if len(dated) >= DATED_ROWS_LIMIT:
        evidence.append(f"{name}:{dated[0]}: dated receipt ledger ({len(dated)} table rows "
                        "open with a date): runs and receipts belong in commits, issues "
                        "and pull requests")
    return problems + home + evidence + fenced


def _check_tree(root: Path, files: list[str] | None) -> tuple[list[str], list[int]]:
    files = repo_files(root) if files is None else files
    texts = {}
    for name in select(files, ("*.md",)):
        try:
            texts[name] = Path(name).read_text(encoding="utf-8").splitlines()
        except (OSError, UnicodeDecodeError):
            continue  # not readable text: a binary blob, or a permission
    slugs = {name: heading_slugs(lines) for name, lines in texts.items()}
    pins = pinned_versions(root)

    problems: list[str] = []
    counts = [len(texts), 0, 0, 0, 0]  # files, links, anchors, command paths, yaml blocks
    for name, lines in texts.items():
        problems += _markdown_problems(name, lines, slugs, pins, files, counts)
    problems += lane_name_problems(root, files)
    return problems, counts


def main() -> int:
    top = git_stdout("rev-parse", "--show-toplevel").strip()
    root = Path(".").resolve()
    if Path(top).resolve() != root:
        print(f"check_docs: run from the repository root ({top})", file=sys.stderr)
        return 2
    if yaml is None:
        print("check_docs: PyYAML is required to parse yaml blocks (docs/DEVELOPMENT.md)",
              file=sys.stderr)
        return 2
    files = repo_files(root)
    problems, counts = check_tree(files)
    # Imported here: check_paths reads this module's slug rules at its import.
    try:
        from tools.check_paths import check as check_code_paths
    except ModuleNotFoundError:
        from check_paths import check as check_code_paths
    code_problems, code_paths = check_code_paths(root, files=files)
    problems += code_problems
    try:
        from tools.check_citations import run as check_citations
    except ModuleNotFoundError:
        from check_citations import run as check_citations
    citation_problems, citations = check_citations(root, files=files)
    problems += citation_problems
    try:
        from tools.check_rom_tables import run as check_rom_tables
    except ModuleNotFoundError:
        from check_rom_tables import run as check_rom_tables
    table_problems, tables = check_rom_tables(root, files=files)
    problems += table_problems
    for problem in problems:
        print(problem)
    files, links, anchors, paths, yaml_blocks = counts
    summary = (
        f"checked {files} files, {links} links, {anchors} anchors, {paths} command paths, "
        f"{yaml_blocks} yaml blocks, {code_paths} code paths"
    )
    print(citations)
    print(tables)
    print(f"{summary}; {len(problems)} problem(s)")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
