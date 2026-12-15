"""The files in the change: `tools/repo_files.py`, the Python tools' one listing.

    PYTHONPATH=. python3 -m unittest tests.test_repo_files -v

`repo_files(root, patterns)` owns the question "which files belong to the
repository" for the Python tools. An index-only listing missed unstaged
files in the change (issue #30). The cases here cover tracked, ignored, new
and deleted files, dangling symlinks, path filters and a non-repository.

The Rust repository check in rust/psiv-check/src/repo_files.rs also checks
the remaining Python callers for independent Git listings or ignore queries.
"""
from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from tests import scratch_git
from tests.scratch_git import git_env
from tools.repo_files import RepoFilesError, repo_files


def lines(*parts):
    """A file body, one newline-terminated line per part."""
    return "".join(part + "\n" for part in parts)


class HomeCase(unittest.TestCase):
    """A throwaway HOME, and no user or system Git config, for the whole case."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="repo-files-")
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name) / "home"
        self.home.mkdir()
        patched = patch.dict(os.environ, git_env(self.home))
        patched.start()
        self.addCleanup(patched.stop)


class RepoCase(HomeCase):
    """A throwaway Git repository, holding what a case writes into it."""

    def setUp(self):
        super().setUp()
        self.root = self.home.parent / "repo"
        self.root.mkdir()

    def git(self, *args):
        """`git args` in the fixture repository."""
        return subprocess.run(
            ["git", "-C", str(self.root), *args], capture_output=True, text=True,
            check=True,
        ).stdout

    def write(self, name, content):
        """Write one file of the fixture, its parents created."""
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8")
        return path

    def start(self, files):
        """Write `files`, init the repository and track them; nothing after is staged."""
        for name, content in files.items():
            self.write(name, content)
        scratch_git.init(self.root)
        self.git("add", "-A")

    def files(self, *patterns):
        """`repo_files` of the fixture, the call the guards make."""
        return repo_files(self.root, patterns)


class TheChangeSet(RepoCase):
    """What a `git add -A` commit would contain, and nothing else."""

    def test_a_tracked_an_unstaged_and_an_ignored_file(self):
        self.start({".gitignore": lines("local/"), "docs/tracked.md": lines("# Tracked")})
        self.write("docs/unstaged.md", lines("# Unstaged"))
        self.write("local/capture.md", lines("# A local input"))
        self.assertEqual(
            self.files(),
            [".gitignore", "docs/tracked.md", "docs/unstaged.md"],  # never the ignored one
        )

    def test_a_tracked_file_deleted_from_disk_is_dropped(self):
        self.start({"docs/kept.md": lines("# Kept"), "docs/gone.md": lines("# Gone")})
        (self.root / "docs" / "gone.md").unlink()  # still in the index, not on disk
        self.assertEqual(self.files(), ["docs/kept.md"])

    def test_a_dangling_unstaged_symlink_remains_in_the_change(self):
        self.start({"docs/kept.md": lines("# Kept")})
        link = self.root / "runtime-pack"
        link.symlink_to(self.root / "missing-protected-pack", target_is_directory=True)
        self.assertTrue(link.is_symlink())
        self.assertFalse(link.exists())
        self.assertEqual(self.files(), ["docs/kept.md", "runtime-pack"])
        old_exists_filter = [path for path in self.files()
                             if (self.root / path).exists()]
        self.assertEqual(old_exists_filter, ["docs/kept.md"])

    def test_patterns_filter_the_change(self):
        self.start({"docs/one.md": lines("# One"), "tools/one.py": lines("# One")})
        self.write("docs/two.md", lines("# Two"))
        self.assertEqual(self.files("*.md"), ["docs/one.md", "docs/two.md"])
        self.assertEqual(self.files("docs/one.md"), ["docs/one.md"])
        self.assertEqual(self.files("*.md", "docs/*"), ["docs/one.md", "docs/two.md"])

    def test_a_directory_that_is_no_repository_is_refused(self):
        """The helper has no empty answer to give: a tree it cannot list raises."""
        plain = self.home.parent / "plain"
        plain.mkdir()
        with self.assertRaises(RepoFilesError) as caught:
            repo_files(plain)
        self.assertIn(str(plain), str(caught.exception))


if __name__ == "__main__":
    unittest.main()
