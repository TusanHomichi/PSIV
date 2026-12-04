#!/usr/bin/env python3
"""The files in the change: one answer to "which files belong to the repository".

`git ls-files` lists the index, so a new file nobody has staged used to be
invisible to the guards that answered this question for themselves
(tools/check_docs.py, tools/size_guard.py and tests/test_feature_map.py), and a
lane worker - who cannot stage - could not check the file just written (issue
#30). They all read `repo_files` now, which is the question's one owner and
looks at the working tree as well:

    python3 -c "from tools.repo_files import repo_files; print(*repo_files())"

Its other half is `ignored_paths`, the one answer to "is this path a local
input Git ignores", which the documentation and code-path guards
(tools/check_docs.py, tools/check_paths.py) ask about the paths they cannot
resolve.

Stdlib only, Python 3.
"""

from __future__ import annotations

import fnmatch
import os
import subprocess
from collections.abc import Iterable
from pathlib import Path


class RepoFilesError(RuntimeError):
    """`git` could not list the files: no repository at the root, or a refusal."""


def repo_files(root: Path | str = Path("."), patterns: Iterable[str] = ()) -> list[str]:
    """The repository-relative paths of the files in the change at `root`.

    That is what `git ls-files -z --cached --others --exclude-standard
    [-- patterns]` lists: every tracked file, plus every working-tree file Git
    does not ignore. It is exactly the set a commit made with `git add -A`
    would contain, so a file nobody has staged is in it, and a local input Git
    ignores is not. The result is de-duplicated and sorted. A tracked file
    deleted from the working tree is dropped, but a dangling symlink remains:
    its directory entry and link text still belong to the change.

    `patterns` filters the paths the way pathspecs do: `("*.md",)` is the
    Markdown of the change. `RepoFilesError` is raised when Git cannot list
    `root` at all.
    """
    root = Path(root)
    patterns = list(patterns)
    command = ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"]
    if patterns:
        command += ["--", *patterns]
    try:
        proc = subprocess.run(
            command, cwd=root, capture_output=True, text=True, check=False
        )
    except OSError as error:
        raise RepoFilesError(f"cannot run git in {root}: {error}") from error
    if proc.returncode != 0:
        raise RepoFilesError(
            f"git {' '.join(command[1:])} failed in {root}: {proc.stderr.strip()}"
        )
    listed = {record for record in proc.stdout.split("\0") if record}
    return sorted(path for path in listed if os.path.lexists(root / path))


def select(files: Iterable[str], patterns: Iterable[str]) -> list[str]:
    """The members of `files` that `patterns` match the way `repo_files`'s
    pathspecs do, so a caller holding the full list filters it instead of
    asking Git again: a wildcard matches across `/` (`*.md` is every
    Markdown file), and a pattern without one names a file or a directory."""
    patterns = list(patterns)
    globs = [pattern for pattern in patterns if any(char in pattern for char in "*?[")]
    literals = [pattern.rstrip("/") for pattern in patterns if pattern not in globs]
    return sorted(path for path in files
                  if any(fnmatch.fnmatchcase(path, pattern) for pattern in globs)
                  or any(path == literal or path.startswith(literal + "/")
                         for literal in literals))


def _check_ignore(root: Path, spellings: list[str]) -> set[str] | None:
    """The members of `spellings` Git ignores at `root`, asked in one
    `git check-ignore --stdin -z`; None when Git refused the batch, as it
    does for a path beyond a symbolic link or outside the repository."""
    proc = subprocess.run(
        ["git", "check-ignore", "--stdin", "-z"], cwd=root,
        input="".join(spelling + "\0" for spelling in spellings),
        capture_output=True, text=True, check=False,
    )
    if proc.returncode not in (0, 1):  # 1: none of them is ignored
        return None
    return {record for record in proc.stdout.split("\0") if record}


def ignored_paths(paths: Iterable[str], root: Path | str = Path(".")) -> set[str]:
    """The members of `paths` (repository-relative) that Git ignores at `root`,
    themselves or through a parent directory.

    A parent is asked first: in a checkout whose ignored input directories are
    symbolic links (a lane worktree's `oracle/states`), Git refuses to answer
    for a path beyond one ("is beyond a symbolic link") and fails the whole
    question. So the paths are asked one directory level at a time, each level
    in one batch, and a path whose parent is ignored is not asked again. A
    directory-only pattern (`oracle/frames/`) matches a path that does not
    exist only when it is spelled with a trailing slash, so both spellings are
    asked. When Git refuses a level's batch, its prefixes are asked one at a
    time, so one path Git cannot answer for fails only itself. A path that
    climbs out of the repository is never ignored.
    """
    root = Path(root)
    answers: dict[str, bool] = {}

    def ask_one(prefix: str) -> bool:
        return any(
            subprocess.run(
                ["git", "check-ignore", "-q", "--", spelling], cwd=root,
                capture_output=True, check=False,
            ).returncode == 0
            for spelling in (prefix, prefix + "/")
        )

    def ask(prefixes: set[str]) -> None:
        asked = sorted(prefix for prefix in prefixes if prefix)
        for prefix in prefixes - set(asked):
            answers[prefix] = False  # an empty component: no path to ask about
        ignored = _check_ignore(root, [*asked, *(prefix + "/" for prefix in asked)]) \
            if asked else set()
        for prefix in asked:
            answers[prefix] = (ask_one(prefix) if ignored is None
                               else prefix in ignored or prefix + "/" in ignored)

    pending = {path: path.rstrip("/").split("/") for path in set(paths)}
    found = set()
    depth = 1
    while pending:
        level = {"/".join(parts[:depth]) for parts in pending.values()} - answers.keys()
        if level:
            ask(level)
        later = {}
        for path, parts in pending.items():
            if answers["/".join(parts[:depth])]:
                found.add(path)
            elif depth < len(parts):
                later[path] = parts
        pending, depth = later, depth + 1
    return found
