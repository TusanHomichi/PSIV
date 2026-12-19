"""Trusted pinned-main worktree materialization in tools/pr_gate.py.

    PYTHONPATH=. python3 -m unittest tests.test_gate_pr_worktree -v

Exercises the `git archive` + Cargo `psiv-gate` build contract with real
`git`/`tar` and fake `cargo`, isolated candidate worktrees, dirty/wrong-branch
main checkouts, poisoned candidate controls, inherited `PSIV_*_BINARY` and
`CARGO_TARGET_DIR` isolation, temporary build-dir lifetime and cleanup,
machine-failure exits (126), and signal cancellation mid-`cargo build`.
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
    def assert_no_build_dirs_left(self):
        left = list(self.isolated_tmp.glob("pr-gate-main-*"))
        self.assertEqual(left, [], f"temporary build dir leaked: {left}")

    def test_isolated_candidate_worktree_and_dirty_wrong_branch_main_use_pinned_odb(self):
        """Running from an isolated poisoned candidate worktree while the main
        checkout is on another branch with dirty poisoned edits still archives
        exact pinned origin/main from Git ODB and runs its `psiv-gate worktree`."""
        candidate_wt = self.tmp / "candidate-wt"
        git(self.repo, "worktree", "add", "-q", "--detach", str(candidate_wt), self.head)
        # Switch main checkout to another branch and dirty every sensitive file.
        git(self.repo, "checkout", "-q", "-b", "other-branch", self.head)
        (self.repo / MAIN_GATE_SPEC_PATH).write_text(
            json.dumps({"tag": "dirty-main-working-tree", "mode": "build_fail"}) + "\n"
        )
        (self.repo / "tools" / "pr_gate.py").write_text(BROKEN_TOOL)
        (self.repo / "tools" / "gate_binary.py").write_text(BROKEN_TOOL)
        (self.repo / "tools" / "local_inputs.py").write_text(BROKEN_TOOL)
        (self.repo / "rust" / "psiv-gate" / "src").mkdir(parents=True, exist_ok=True)
        (self.repo / "rust" / "psiv-gate" / "src" / "worktree.rs").write_text("poisoned\n")
        # Also dirty the isolated candidate worktree.
        (candidate_wt / MAIN_GATE_SPEC_PATH).write_text(POISONED_CANDIDATE_SPEC)

        code, said, output = self.run_pr_gate(
            self.gate(missing=[]),
            cwd=candidate_wt,
            env={"CARGO_TARGET_DIR": str(self.tmp / "poisoned-target")},
        )
        self.assertEqual(code, 0, output)
        self.assertEqual(self.ran(), {"cwd": str(self.gate_dir), "head": self.head})

        cargo_calls = self.cargo_calls()
        self.assertEqual(len(cargo_calls), 1, cargo_calls)
        call = cargo_calls[0]
        self.assertEqual(call["tag"], "trusted-main-v1")
        self.assertEqual(call["rev"], self.main_sha)
        # Cargo must build in the isolated extracted tree, never in the candidate checkout.
        src_dir = Path(call["cwd"])
        target_dir = Path(call["target_dir"])
        self.assertEqual(src_dir.parent, target_dir.parent)
        self.assertNotEqual(src_dir, candidate_wt)
        self.assertNotEqual(src_dir, self.repo)
        self.assertNotEqual(target_dir, self.tmp / "poisoned-target")

        wt_calls = self.worktree_calls()
        li_calls = self.local_inputs_calls()
        self.assertEqual(len(wt_calls), 1, wt_calls)
        self.assertEqual(len(li_calls), 1, li_calls)
        self.assertEqual(wt_calls[0]["tag"], "trusted-main-v1")
        self.assertEqual(wt_calls[0]["rev"], self.main_sha)
        self.assertEqual(wt_calls[0]["argv"], ["worktree", str(self.gate_dir), self.head])
        self.assertTrue(wt_calls[0]["build_dir_exists"], "build dir must stay alive during worktree step")
        self.assertEqual(li_calls[0]["tag"], "trusted-main-v1")
        self.assertEqual(li_calls[0]["rev"], self.main_sha)
        self.assertEqual(li_calls[0]["argv"], ["local-inputs", "link"])
        self.assertEqual(Path(li_calls[0]["cwd"]), self.gate_dir)
        self.assertEqual(li_calls[0]["exe"], wt_calls[0]["exe"], "worktree and local-inputs must reuse one main binary")
        self.assertTrue(li_calls[0]["build_dir_exists"], "build dir must stay alive during local-inputs step")
        self.assertFalse(os.path.exists(wt_calls[0]["build_dir"]), "build dir must be removed after scope")
        self.assert_no_build_dirs_left()
        self.assertIn(": passed, in ", said)

    def test_ignores_and_scrubs_inherited_binary_overrides(self):
        """Inherited `PSIV_GATE_BINARY`, `PSIV_MAIN_GATE_BINARY`, and other
        `PSIV_*_BINARY` overrides are never trusted by pr_gate and are scrubbed
        from cargo, psiv-gate worktree, and the candidate gate."""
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
            "PSIV_SCENE_LOADS_BINARY": str(poison_bin),
        }

        code, said, output = self.run_pr_gate(
            self.gate(missing=[], env_out=str(env_out)),
            env=poisoned_env,
        )
        self.assertEqual(code, 0, output)
        self.assertFalse(poison_hit.exists(), "pr_gate must never execute inherited PSIV_*_BINARY")
        self.assertEqual(self.cargo_calls()[-1]["leaked_binary_env"], {})
        self.assertEqual(self.worktree_calls()[-1]["leaked_binary_env"], {})
        self.assertEqual(self.local_inputs_calls()[-1]["leaked_binary_env"], {})
        gate_env = json.loads(env_out.read_text())
        self.assertEqual(gate_env["binary_env"], {})
        self.assertTrue(gate_env["has_receipt_env"])
        self.assert_no_build_dirs_left()
        self.assertIn(": passed, in ", said)

    def test_missing_or_failing_cargo_or_bad_binary_exits_126_and_cleans_build_dir(self):
        """Machine/infrastructure failures building pinned main's psiv-gate
        exit 126 without running the candidate gate or leaking build dirs."""
        bare = self.tmp / "bare-no-cargo"
        bare.mkdir()
        for tool in ("git", "tar"):
            (bare / tool).symlink_to(shutil.which(tool))
        (bare / "systemd-run").symlink_to(self.bin / "systemd-run")
        (bare / "systemctl").symlink_to(self.bin / "systemctl")

        cases = (
            ("missing-cargo", {"PATH": str(bare)}, "couldn't be built"),
            ("cargo-fails", {"FAKE_CARGO_FAIL": "1"}, "couldn't be built"),
            ("missing-exe", {"FAKE_CARGO_BAD_BIN": "missing"}, "missing its executable"),
            ("symlink-exe", {"FAKE_CARGO_BAD_BIN": "symlink"}, "is a symlink"),
            ("nonexec-exe", {"FAKE_CARGO_BAD_BIN": "nonexec"}, "isn't executable"),
        )
        for label, extra_env, words in cases:
            with self.subTest(label=label):
                code, said, output = self.run_pr_gate(self.gate(missing=[]), env=extra_env)
                self.assertEqual(code, 126, (label, output))
                self.assertIn("it couldn't run:", said)
                self.assertIn(words, said)
                self.assertIsNone(self.ran())
                self.assert_no_build_dirs_left()

    def test_stop_during_cargo_build_stops_scope_cleans_build_dir_and_releases_lock(self):
        """A stop signal mid-`cargo build` stops the scope (including cargo's
        children), removes the temporary build dir, releases DIR.lock, and exits
        128 + signal."""
        cargo_pid = self.tmp / "cargo-pid"
        cargo_child = self.tmp / "cargo-child"
        cargo_hold = self.tmp / "cargo-hold"
        process = self.start(
            self.gate(missing=[]),
            env={
                "FAKE_CARGO_HOLD": str(cargo_hold),
                "FAKE_CARGO_PID": str(cargo_pid),
                "FAKE_CARGO_CHILD": str(cargo_child),
            },
        )
        wait_for(cargo_pid)
        wait_for(cargo_child)
        pids = [int(cargo_pid.read_text()), int(cargo_child.read_text())]
        process.send_signal(signal.SIGTERM)
        output, _ = process.communicate(timeout=60)
        self.assertEqual(process.returncode, 128 + signal.SIGTERM, output)
        self.assertFalse(any(alive(pid) for pid in pids), pids)
        self.assertIsNone(self.ran())
        self.assert_no_build_dirs_left()
        with open(self.tmp / "gate.lock", "a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            fcntl.flock(lock, fcntl.LOCK_UN)
        self.assertIn("stopped by signal 15", self.summary_file.read_text())

    def test_poisoned_main_odb_binary_failure_fails_before_gate_with_exit_1(self):
        """If pinned main's `psiv-gate worktree` itself exits nonzero (< 126),
        pr_gate fails before the gate with exit 1 and cleans up the build dir."""
        self.advance_main(MAIN_GATE_SPEC_PATH, POISONED_CANDIDATE_SPEC)
        code, said, output = self.run_pr_gate(self.gate(missing=[]))
        self.assertEqual(code, 1, output)
        self.assertIn("failed before it ran: the gate's worktree couldn't be prepared", said)
        self.assertIsNone(self.ran())
        self.assert_no_build_dirs_left()

    def test_signal_during_worktree_preparation_does_not_blame_the_commit(self):
        spec = json.dumps({"tag": "worker", "mode": "worktree_signal"})
        self.advance_main(MAIN_GATE_SPEC_PATH, spec)
        code, said, output = self.run_pr_gate(self.gate(missing=[]))
        self.assertEqual(code, 128 + signal.SIGTERM, output)
        self.assertIn("stopped by signal 15", said)
        self.assertIsNone(self.ran())
        self.assert_no_build_dirs_left()

    def test_local_inputs_step_failure_and_126_exit_clean_build_dir(self):
        """A nonzero (< 126) `psiv-gate local-inputs link` fails with exit 1;
        exit >= 126 reports machine failure (126) without running candidate gate."""
        code, said, output = self.run_pr_gate(
            self.gate(missing=[]), env={"PR_GATE_TEST_INPUTS": "126"}
        )
        self.assertEqual(code, 126, output)
        self.assertIn("it couldn't run:", said)
        self.assertIn("couldn't run (exit 126)", said)
        self.assertIsNone(self.ran())
        self.assert_no_build_dirs_left()

        moved = self.advance_main(MAIN_GATE_SPEC_PATH, POISONED_INPUTS_SPEC)
        code, said, output = self.run_pr_gate(self.gate(missing=[]), commit=moved)
        self.assertEqual(code, 1, output)
        self.assertIn("failed before it ran: the local inputs couldn't be prepared", said)
        self.assertIsNone(self.ran())
        self.assert_no_build_dirs_left()


class HelperUnitCase(unittest.TestCase):
    def test_validate_main_sha_accepts_full_hex_and_rejects_non_sha(self):
        sha = "a" * 40
        self.assertEqual(pr_gate.validate_main_sha(sha), sha)
        for bad in ("main", "origin/main", "a" * 39, "A" * 40, "z" * 40, f"{sha}&impure=1"):
            with self.assertRaises(pr_gate.Unsupervised):
                pr_gate.validate_main_sha(bad)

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
