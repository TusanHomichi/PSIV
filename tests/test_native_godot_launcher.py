"""Process tests for the Godot development launcher and log scanner."""

import json
import unittest

from tests.native_launcher import LauncherChecks, ROOT
from tools import godot, native_verifier


class GodotLauncher(LauncherChecks, unittest.TestCase):
    script = "godot.py"
    command = ("godot",)
    entry = staticmethod(godot.main)
    samples = ("run", "--dir", "my run", "--keep", "--library", "my library")
    retired = {"GodotError", "RunRoot", "resolve", "required_version", "prepare", "check",
               "create_run_root", "godot_command", "release_run_root", "remove_run_root",
               "pins_from_sums", "pin", "logged_exit_leaks", "exit_leaks_binary"}

    def test_only_the_launchers_root_before_the_separator_selects_a_checkout(self):
        (self.work / "godot").write_text("import json, sys\nprint(json.dumps(sys.argv))\n")
        for args, prefix in [
                (["run", "--", "--root", "game"], ["--root", str(ROOT)]),
                (["run", "--", "--root=game", "--help"], ["--root", str(ROOT)]),
                (["run", "--root=checkout", "--", "--root=game"], []),
                (["exit-leaks", "--", "--root=log"], []),
                (["exit-leaks", "two words.log"], []),
                ([], ["--root", str(ROOT)])]:
            with self.subTest(args=args):
                _, code, stdout, stderr = self.invoke(*args)
                self.assertEqual(code, 0, stderr)
                self.assertEqual(json.loads(stdout), ["godot", *prefix, *args])

    def test_exit_leaks_needs_no_checkout_and_preserves_dash_prefixed_paths(self):
        self.env["PSIV_NATIVE_VERIFY_BINARY"] = str(native_verifier.prepare().absolute())
        for contents, status in [("clean", 0), ("WARNING: ObjectDB instances leaked at exit", 1)]:
            (self.work / "--root=log").write_text(contents + "\n")
            _, code, stdout, stderr = self.invoke("exit-leaks", "--", "--root=log")
            self.assertEqual(code, status, (stdout, stderr))
            self.assertEqual(contents in stdout, status == 1)


if __name__ == "__main__":
    unittest.main()
