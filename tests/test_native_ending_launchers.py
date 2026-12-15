"""Each ending command must select its own Rust scene and preserve the caller."""

import unittest

from tests.native_launcher import LauncherChecks
from tools import verify_ending_credits, verify_ending_staff


class EndingLauncherChecks(LauncherChecks):
    samples = ("--no-build", "--receipt-dir", "capture results", "--display", ":44")
    retired = {"EndingScene", "native_run", "reexec_under_heavy", "verify", "run"}


class StaffLauncher(EndingLauncherChecks, unittest.TestCase):
    script = "verify_ending_staff.py"
    command = ("ending", "staff")
    entry = staticmethod(verify_ending_staff.main)


class CreditsLauncher(EndingLauncherChecks, unittest.TestCase):
    script = "verify_ending_credits.py"
    command = ("ending", "credits")
    entry = staticmethod(verify_ending_credits.main)


if __name__ == "__main__":
    unittest.main()
