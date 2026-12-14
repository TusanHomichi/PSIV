"""Trusted pinned-main worktree materialization in tools/pr_gate.py.

    PYTHONPATH=. python3 -m unittest tests.test_gate_pr_worktree -v

Exercises the Nix Git ODB `psiv-gate` build contract with fake `nix`, isolated
candidate worktrees, dirty/wrong-branch main checkouts, poisoned candidate
controls, inherited `PSIV_*_BINARY` override scrubbing, temporary `--out-link`
GC-root lifetime and cleanup, machine-failure exits (126), and signal
cancellation mid-`nix build`.
"""
import fcntl
import json
import os
import shutil
import signal
import unittest
from pathlib import Path

from tests.pr_gate_support import (
    BROKEN_TOOL,
    MAIN_GATE_SPEC_PATH,
    POISONED_CANDIDATE_SPEC,
    POISONED_INPUTS_SPEC,
    ScratchRepo,
    git,
)
from tests.test_pr_gate_steps import alive, wait_for
from tools import pr_gate


class TrustedMainWorktreeCase(ScratchRepo):
    def assert_no_gc_roots_left(self):
        left = list(self.isolated_tmp.glob("pr-gate-main-*"))
        self.assertEqual(left, [], f"temporary GC root dir leaked: {left}")

    def test_isolated_candidate_worktree_and_dirty_wrong_branch_main_use_pinned_odb(self):
        """Running from an isolated poisoned candidate worktree while the main
        checkout is on another branch with dirty poisoned edits still builds
        exact pinned origin/main from Git ODB and runs its `psiv-gate worktree`."""
        candidate_wt = self.tmp / "candidate-wt"
        git(self.repo, "worktree", "add", "-q", "--detach", str(candidate_wt), self.head)
        # Switch main checkout to another branch and dirty every sensitive file.
        git(self.repo, "checkout", "-q", "-b", "other-branch", self.head)
        (self.repo / "flake.nix").write_text("throw \"dirty main flake\"\n")
        (self.repo / MAIN_GATE_SPEC_PATH).write_text(
            json.dumps({"tag": "dirty-main-working-tree", "mode": "build_fail"}) + "\n"
        )
        (self.repo / "tools" / "pr_gate.py").write_text(BROKEN_TOOL)
        (self.repo / "tools" / "gate_binary.py").write_text(BROKEN_TOOL)
        (self.repo / "tools" / "local_inputs.py").write_text(BROKEN_TOOL)
        (self.repo / "rust" / "psiv-gate" / "src").mkdir(parents=True, exist_ok=True)
        (self.repo / "rust" / "psiv-gate" / "src" / "worktree.rs").write_text("poisoned\n")
        # Also dirty the isolated candidate worktree.
        (candidate_wt / "flake.nix").write_text("throw \"dirty candidate flake\"\n")
        (candidate_wt / MAIN_GATE_SPEC_PATH).write_text(POISONED_CANDIDATE_SPEC)

        code, said, output = self.run_pr_gate(self.gate(missing=[]), cwd=candidate_wt)
        self.assertEqual(code, 0, output)
        self.assertEqual(self.ran(), {"cwd": str(self.gate_dir), "head": self.head})

        nix_calls = self.nix_calls()
        self.assertEqual(len(nix_calls), 1, nix_calls)
        call = nix_calls[0]
        expected_common = (self.repo / ".git").resolve()
        expected_uri = f"git+{expected_common.as_uri()}?rev={self.main_sha}&allRefs=1#psiv-gate"
        self.assertEqual(call["installable"], expected_uri)
        self.assertEqual(call["common_dir"], str(expected_common))
        self.assertEqual(call["rev"], self.main_sha)
        self.assertEqual(call["tag"], "trusted-main-v1")
        self.assertNotIn("--offline", call["argv"])
        # Nix must evaluate in the isolated GC root dir, never in the candidate checkout.
        self.assertEqual(Path(call["cwd"]), Path(call["out_link"]).parent)
        self.assertNotEqual(Path(call["cwd"]), candidate_wt)
        self.assertNotEqual(Path(call["cwd"]), self.repo)

        wt_calls = self.worktree_calls()
        li_calls = self.local_inputs_calls()
        self.assertEqual(len(wt_calls), 1, wt_calls)
        self.assertEqual(len(li_calls), 1, li_calls)
        self.assertEqual(wt_calls[0]["tag"], "trusted-main-v1")
        self.assertEqual(wt_calls[0]["rev"], self.main_sha)
        self.assertEqual(wt_calls[0]["argv"], ["worktree", str(self.gate_dir), self.head])
        self.assertTrue(wt_calls[0]["out_link_exists"], "GC root link must stay alive during worktree step")
        self.assertEqual(li_calls[0]["tag"], "trusted-main-v1")
        self.assertEqual(li_calls[0]["rev"], self.main_sha)
        self.assertEqual(li_calls[0]["argv"], ["local-inputs", "link"])
        self.assertEqual(Path(li_calls[0]["cwd"]), self.gate_dir)
        self.assertEqual(li_calls[0]["exe"], wt_calls[0]["exe"], "worktree and local-inputs must reuse one main binary")
        self.assertTrue(li_calls[0]["out_link_exists"], "GC root link must stay alive during local-inputs step")
        self.assertFalse(os.path.lexists(call["out_link"]), "GC root link must be removed after scope")
        self.assert_no_gc_roots_left()
        self.assertIn(": passed, in ", said)

    def test_ignores_and_scrubs_inherited_binary_overrides(self):
        """Inherited `PSIV_GATE_BINARY`, `PSIV_MAIN_GATE_BINARY`, and other
        `PSIV_*_BINARY` overrides are never trusted by pr_gate and are scrubbed
        from nix, psiv-gate worktree, and the candidate gate."""
        poison_hit = self.tmp / "poison-hit"
        poison_bin = self.tmp / "poison-gate"
        poison_bin.write_text(
            f"#!/bin/sh\necho hit > {str(poison_hit)!r}\nexit 9\n"
        )
        poison_bin.chmod(0o755)
        env_out = self.tmp / "env-out.json"
        poisoned_env = {
            "PSIV_GATE_BINARY": str(poison_bin),
            "PSIV_MAIN_GATE_BINARY": str(poison_bin),
            "PSIV_NATIVE_VERIFY_BINARY": str(poison_bin),
            "PSIV_EXIT_LEAKS_BINARY": str(poison_bin),
            "PSIV_SCENE_LOADS_BINARY": str(poison_bin),
        }

        code, said, output = self.run_pr_gate(
            self.gate(missing=[], env_out=str(env_out)),
            env=poisoned_env,
        )
        self.assertEqual(code, 0, output)
        self.assertFalse(poison_hit.exists(), "pr_gate must never execute inherited PSIV_*_BINARY")
        self.assertEqual(self.nix_calls()[-1]["leaked_binary_env"], {})
        self.assertEqual(self.worktree_calls()[-1]["leaked_binary_env"], {})
        self.assertEqual(self.local_inputs_calls()[-1]["leaked_binary_env"], {})
        gate_env = json.loads(env_out.read_text())
        self.assertEqual(gate_env["binary_env"], {})
        self.assertTrue(gate_env["has_receipt_env"])
        self.assert_no_gc_roots_left()
        self.assertIn(": passed, in ", said)

    def test_missing_or_failing_nix_or_bad_out_link_exits_126_and_cleans_gc_root(self):
        """Machine/infrastructure failures building pinned main's psiv-gate
        exit 126 without running the candidate gate or leaking GC roots."""
        bare = self.tmp / "bare-no-nix"
        bare.mkdir()
        (bare / "git").symlink_to(shutil.which("git"))
        (bare / "systemd-run").symlink_to(self.bin / "systemd-run")
        (bare / "systemctl").symlink_to(self.bin / "systemctl")

        cases = (
            ("missing-nix", {"PATH": str(bare)}, "couldn't be built"),
            ("nix-fails", {"FAKE_NIX_FAIL": "1"}, "couldn't be built"),
            ("no-out-link", {"FAKE_NIX_NO_LINK": "1"}, "left no GC root link"),
            ("missing-exe", {"FAKE_NIX_BAD_BIN": "missing"}, "missing its executable"),
            ("nonexec-exe", {"FAKE_NIX_BAD_BIN": "nonexec"}, "isn't executable"),
        )
        for label, extra_env, words in cases:
            with self.subTest(label=label):
                code, said, output = self.run_pr_gate(self.gate(missing=[]), env=extra_env)
                self.assertEqual(code, 126, (label, output))
                self.assertIn("it couldn't run:", said)
                self.assertIn(words, said)
                self.assertIsNone(self.ran())
                self.assert_no_gc_roots_left()

    def test_stop_during_nix_build_stops_scope_cleans_gc_root_and_releases_lock(self):
        """A stop signal mid-`nix build` stops the scope (including nix's
        children), removes the temporary GC root, releases DIR.lock, and exits
        128 + signal."""
        nix_pid = self.tmp / "nix-pid"
        nix_child = self.tmp / "nix-child"
        nix_hold = self.tmp / "nix-hold"
        process = self.start(
            self.gate(missing=[]),
            env={
                "FAKE_NIX_HOLD": str(nix_hold),
                "FAKE_NIX_PID": str(nix_pid),
                "FAKE_NIX_CHILD": str(nix_child),
            },
        )
        wait_for(nix_pid)
        wait_for(nix_child)
        pids = [int(nix_pid.read_text()), int(nix_child.read_text())]
        process.send_signal(signal.SIGTERM)
        output, _ = process.communicate(timeout=60)
        self.assertEqual(process.returncode, 128 + signal.SIGTERM, output)
        self.assertFalse(any(alive(pid) for pid in pids), pids)
        self.assertIsNone(self.ran())
        self.assert_no_gc_roots_left()
        with open(self.tmp / "gate.lock", "a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            fcntl.flock(lock, fcntl.LOCK_UN)
        self.assertIn("stopped by signal 15", self.summary_file.read_text())

    def test_poisoned_main_odb_binary_failure_fails_before_gate_with_exit_1(self):
        """If pinned main's `psiv-gate worktree` itself exits nonzero (< 126),
        pr_gate fails before the gate with exit 1 and cleans up the GC root."""
        self.advance_main(MAIN_GATE_SPEC_PATH, POISONED_CANDIDATE_SPEC)
        code, said, output = self.run_pr_gate(self.gate(missing=[]))
        self.assertEqual(code, 1, output)
        self.assertIn("failed before it ran: the gate's worktree couldn't be prepared", said)
        self.assertIsNone(self.ran())
        self.assert_no_gc_roots_left()

    def test_signal_during_worktree_preparation_does_not_blame_the_commit(self):
        spec = json.dumps({"tag": "worker", "mode": "worktree_signal"})
        self.advance_main(MAIN_GATE_SPEC_PATH, spec)
        code, said, output = self.run_pr_gate(self.gate(missing=[]))
        self.assertEqual(code, 128 + signal.SIGTERM, output)
        self.assertIn("stopped by signal 15", said)
        self.assertIsNone(self.ran())
        self.assert_no_gc_roots_left()

    def test_local_inputs_step_failure_and_126_exit_clean_gc_root(self):
        """A nonzero (< 126) `psiv-gate local-inputs link` fails with exit 1;
        exit >= 126 reports machine failure (126) without running candidate gate."""
        code, said, output = self.run_pr_gate(
            self.gate(missing=[]), env={"PR_GATE_TEST_INPUTS": "126"}
        )
        self.assertEqual(code, 126, output)
        self.assertIn("it couldn't run:", said)
        self.assertIn("couldn't run (exit 126)", said)
        self.assertIsNone(self.ran())
        self.assert_no_gc_roots_left()

        moved = self.advance_main(MAIN_GATE_SPEC_PATH, POISONED_INPUTS_SPEC)
        code, said, output = self.run_pr_gate(self.gate(missing=[]), commit=moved)
        self.assertEqual(code, 1, output)
        self.assertIn("failed before it ran: the local inputs couldn't be prepared", said)
        self.assertIsNone(self.ran())
        self.assert_no_gc_roots_left()


class HelperUnitCase(unittest.TestCase):
    def test_main_gate_installable_uses_path_as_uri_and_rejects_non_sha(self):
        common = Path("/tmp/psiv test/.git")
        sha = "a" * 40
        self.assertEqual(
            pr_gate.main_gate_installable(common, sha),
            f"git+file:///tmp/psiv%20test/.git?rev={sha}&allRefs=1#psiv-gate",
        )
        for bad in ("main", "origin/main", "a" * 39, "A" * 40, "z" * 40, f"{sha}&impure=1"):
            with self.assertRaises(pr_gate.Unsupervised):
                pr_gate.main_gate_installable(common, bad)

    def test_scrubbed_env_strips_psiv_binary_overrides_only(self):
        cleaned = pr_gate.scrubbed_env(
            {
                "PATH": "/usr/bin",
                "PSIV_GATE_BINARY": "/poison/a",
                "PSIV_MAIN_GATE_BINARY": "/poison/b",
                "PSIV_NATIVE_VERIFY_BINARY": "/poison/c",
                "PSIV_KEEP_ME": "1",
            },
            PSIV_GATE_RECEIPT="/tmp/receipt",
        )
        self.assertEqual(cleaned, {
            "PATH": "/usr/bin",
            "PSIV_KEEP_ME": "1",
            "PSIV_GATE_RECEIPT": "/tmp/receipt",
        })


if __name__ == "__main__":
    unittest.main()
