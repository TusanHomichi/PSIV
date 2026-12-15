"""The public tape command provisions and executes the Rust verifier."""

import unittest

from tests.native_launcher import LauncherChecks
from tools import verify_native_tape


class TapeLauncher(LauncherChecks, unittest.TestCase):
    script = "verify_native_tape.py"
    command = ("tape",)
    entry = staticmethod(verify_native_tape.main)
    samples = ("--tape", "campaign run.tape", "--out", "my run",
               "--rss-every", "2500", "--observations", "observe.json",
               "--from-save", "save.sram", "--render-capture", "--drop-pad-at", "185")
    retired = {"replay", "replay_from", "prepare_memory_policy", "prepare_native_verifier",
               "parser", "host_power", "checkpoints_passed", "mapped_extension",
               "read_json_report", "file_identity", "source_identity"}


if __name__ == "__main__":
    unittest.main()
