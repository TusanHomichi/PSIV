"""The public certification launcher and the Rust plan used by oracle tools."""

import json
import subprocess
import sys
from pathlib import Path
import unittest

from tests.native_launcher import LauncherChecks, verifier_inputs
from tools import certify, native_verifier


ROOT = Path(__file__).resolve().parents[1]


class CertifyLauncher(LauncherChecks, unittest.TestCase):
    script = "certify.py"
    command = ("certify",)
    entry = staticmethod(certify.main)
    samples = ("--no-build", "--only", "title", "opening-p1", "--jobs", "2",
               "--receipt-dir", "capture results")
    retired = {"build_parser", "capture_group", "capture_timeout", "compare", "godot_command",
               "regenerate", "oracle_frame", "group_tasks", "run_captures", "xvfb_display"}

    def test_retired_workers_and_pair_table_have_no_python_owner(self):
        self.assertNotIn("certify_workers", {f.stem for f in (ROOT / "tools").glob("*.py")})
        self.assertFalse(hasattr(certify, "PAIRS"))


class PairTableCase(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # The suite prepares once for its workers. Standalone runs also
        # provision before issuing any check-only protocol requests.
        native_verifier.prepare()

    def test_native_identity_matches_the_inputs_used_by_the_driver(self):
        expected = verifier_inputs()
        actual = native_verifier.verify({"operation": "identity"})
        self.assertEqual(list(actual), list(expected))
        for path, contents in expected.items():
            self.assertTrue(actual[path] == contents, path)

    def test_native_plan_matches_the_running_driver(self):
        plan = native_verifier.verify({"operation": "certification-plan"})
        self.assertEqual(plan["flags"], json.loads((ROOT / "tools/certify_flags.json").read_text()))
        self.assertEqual(len(plan["pairs"]), 62)
        self.assertEqual(len(plan["groups"]), 24)
        # Compare the live CLI's selection and ordering with the JSON contract.
        proc = subprocess.run([sys.executable, str(ROOT / "tools/certify.py"), "--list"],
                              capture_output=True, text=True, check=True)
        rows = proc.stdout.splitlines()
        for row, pair in zip(rows, plan["pairs"], strict=True):
            env = ", ".join(f"{key}={value}" for key, value in sorted(pair["env"].items()))
            self.assertEqual(row, f"{pair['name']}: tick {pair['tick']} vs {pair['oracle_frame']} {{{env}}}")

    def test_oracle_tools_use_the_same_ship_and_scene_recipes_as_certification(self):
        names = ["ship-menu", "ending-elsydeon", "rykros-palette-cycle", "eclipse-torch-white"]
        plan = native_verifier.verify({"operation": "certification-plan"})
        rom, recipes = native_verifier.certification_recipes(*names)
        self.assertEqual(rom, plan["rom"])
        self.assertEqual(recipes, {pair["name"]: pair["recipe"] for pair in plan["pairs"]
                                   if pair["name"] in names})
        self.assertEqual(set(recipes), set(names))
        with self.assertRaises(ValueError):
            native_verifier.certification_recipes("title")


if __name__ == "__main__":
    unittest.main()
