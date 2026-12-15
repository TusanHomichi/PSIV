"""The project route command delegates every replay to the Rust verifier."""

import unittest

from tests.native_launcher import LauncherChecks
from tools import verify_native_route


class RouteLauncher(LauncherChecks, unittest.TestCase):
    script = "verify_native_route.py"
    command = ("route",)
    entry = staticmethod(verify_native_route.main)
    samples = ("--run-dir", "saved run", "--until-chapter=--help", "--out", "my output",
               "--rss-every", "2500", "--rss-bound-mb", "48")
    retired = {"verify_route", "load_chapters", "probe_chapter", "continue_probes",
               "fnv1a64", "chapter_receipts", "replay", "checkpoints"}


if __name__ == "__main__":
    unittest.main()
