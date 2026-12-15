"""The public flash verification command hands its cases to Rust."""

import unittest

from tests.native_launcher import LauncherChecks
from tools import verify_native_flash_attack


class FlashLauncher(LauncherChecks, unittest.TestCase):
    script = "verify_native_flash_attack.py"
    command = ("flash-attack",)
    entry = staticmethod(verify_native_flash_attack.main)
    samples = ("--no-build", "--case", "locusta=12", "--case", "zoran=0x8a",
               "--receipt-dir", "case results")
    retired = {"verdict", "receipt_enemy_ids", "case_env", "run_case", "parse_case",
               "build_parser"}


if __name__ == "__main__":
    unittest.main()
