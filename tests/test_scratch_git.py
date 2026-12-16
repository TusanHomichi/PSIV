"""tests/scratch_git.py: a test's throwaway repository runs no automatic
Git maintenance, and every test module starts its repositories through it.

    PYTHONPATH=. python3 -m unittest tests.test_scratch_git -v

`MaintenanceCase` traces a commit in a repository `init` started: Git starts
no `git maintenance run --auto` there, where its negative control, a plain
`git init`, does. The Rust repository check guards the helper's callers
against starting a second test repository with automatic maintenance (#371).
"""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from tests import scratch_git


def traced_commit(repo: Path) -> str:
    """GIT_TRACE's lines for one commit in `repo`."""
    env = dict(os.environ, GIT_TRACE="1", GIT_CONFIG_NOSYSTEM="1",
               GIT_CONFIG_GLOBAL=os.devnull, HOME=str(repo))
    (repo / "file").write_text("one\n")
    for args in (["add", "-A"], ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q",
                                 "-m", "one"]):
        done = subprocess.run(["git", "-C", str(repo), *args], capture_output=True, text=True,
                              env=env, check=True)
    return done.stderr


class MaintenanceCase(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="scratch-git-")
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)

    def test_a_commit_starts_no_maintenance(self):
        repo = scratch_git.init(self.tmp / "repo")
        self.assertNotIn("maintenance run", traced_commit(repo))
        self.assertEqual(subprocess.run(["git", "-C", str(repo), "branch", "--show-current"],
                                        capture_output=True, text=True, check=True).stdout,
                         "main\n")

    def test_negative_control_a_plain_init_starts_maintenance(self):
        repo = self.tmp / "plain"
        subprocess.run(["git", "init", "-q", "-b", "main", str(repo)], check=True,
                       capture_output=True)
        self.assertIn("maintenance run --auto", traced_commit(repo))

    def test_a_failed_init_says_why(self):
        (self.tmp / "file").write_text("not a directory\n")
        with self.assertRaisesRegex(RuntimeError, "exited"):
            scratch_git.init(self.tmp / "file" / "repo")


if __name__ == "__main__":
    unittest.main()
