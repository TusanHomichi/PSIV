"""tools/pr_gate.py's verdict: a head behind main, each way a gate falls short,
and a summary that leaks nothing from the receipt.

    PYTHONPATH=. python3 -m unittest tests.test_pr_gate_verdict -v
"""
import fcntl
import os
import subprocess

from tests.pr_gate_support import (
    BROKEN_TOOL,
    MAIN_GATE_SPEC_PATH,
    POISONED_CANDIDATE_SPEC,
    ScratchRepo,
    git,
)


class BehindMainCase(ScratchRepo):
    """A head from before main moved on is gated merged with main (#278)."""

    def advance_main(self, name, text):
        """Move origin/main on by a commit that writes `name`, leaving the head where it is."""
        main = git(self.repo, "rev-parse", "origin/main")
        env = {**os.environ, "GIT_INDEX_FILE": str(self.tmp / "main-index")}
        blob = subprocess.run(["git", "hash-object", "-w", "--stdin"], cwd=self.repo, input=text,
                              capture_output=True, text=True, check=True).stdout.strip()
        for args in (["read-tree", main], ["update-index", "--add", "--cacheinfo", f"100644,{blob},{name}"]):
            subprocess.run(["git", *args], cwd=self.repo, env=env, check=True, capture_output=True)
        tree = subprocess.run(["git", "write-tree"], cwd=self.repo, env=env, capture_output=True,
                              text=True, check=True).stdout.strip()
        moved = git(self.repo, "commit-tree", tree, "-p", main, "-m", "main moves on")
        git(self.repo, "update-ref", "refs/remotes/origin/main", moved)
        return moved

    def test_a_head_behind_main_is_gated_merged_with_it(self):
        main = self.advance_main("main.txt", "main's own change\n")
        code, said, _ = self.run_pr_gate(self.gate(missing=[]))
        self.assertEqual(code, 0, said)
        ran = self.ran()
        self.assertEqual(ran["cwd"], str(self.gate_dir))
        self.assertEqual(git(self.gate_dir, "rev-list", "--parents", "-n", "1", ran["head"]).split()[1:],
                         [self.head, main])
        self.assertTrue((self.gate_dir / "main.txt").is_file())
        self.assertTrue(said.startswith(f"**Full gate on {self.head[:12]} merged with main at "
                                        f"{main[:12]}: passed, in "), said)

    def test_the_next_head_that_has_main_moves_the_worktree_off_the_merge(self):
        main = self.advance_main("main.txt", "main's own change\n")
        self.assertEqual(self.run_pr_gate(self.gate(missing=[]))[0], 0)
        git(self.repo, "merge", "-q", "--no-edit", main)
        merged = git(self.repo, "rev-parse", "HEAD")
        code, said, _ = self.run_pr_gate(self.gate(missing=[]), commit=merged)
        self.assertEqual(code, 0, said)
        self.assertEqual(self.ran()["head"], merged)
        self.assertTrue(said.startswith(f"**Full gate on {merged[:12]}: passed, in "), said)

    def main_moves_while_it_waits(self, commit):
        """A run on commit started while the lock is held, then main moves on
        to a commit whose synthetic psiv-gate spec and input tool both fail:
        the run uses the main it started with throughout."""
        with open(self.tmp / "gate.lock", "a") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            process, printed = self.start_at_lock(self.gate(missing=[]), commit=commit)
            self.advance_main(MAIN_GATE_SPEC_PATH, POISONED_CANDIDATE_SPEC)
            self.advance_main("tools/local_inputs.py", BROKEN_TOOL)
            fcntl.flock(held, fcntl.LOCK_UN)
            output = printed + process.communicate(timeout=120)[0]
        return process.returncode, self.summary_file.read_text(), output

    def test_a_head_behind_main_uses_one_main_though_the_ref_moves_while_it_waits(self):
        main = self.advance_main("main.txt", "main's own change\n")
        code, said, output = self.main_moves_while_it_waits(self.head)
        self.assertEqual(code, 0, output)
        self.assertEqual(self.worktree_calls()[-1]["rev"], main)
        self.assertEqual(self.worktree_calls()[-1]["tag"], "trusted-main-v1")
        self.assertEqual(self.local_inputs_calls()[-1]["rev"], main)
        self.assertEqual(self.local_inputs_calls()[-1]["tag"], "trusted-main-v1")
        self.assertEqual(self.local_inputs_calls()[-1]["exe"], self.worktree_calls()[-1]["exe"])
        self.assertEqual(git(self.gate_dir, "rev-list", "--parents", "-n", "1", self.ran()["head"]).split()[1:],
                         [self.head, main])
        self.assertTrue(said.startswith(f"**Full gate on {self.head[:12]} merged with main at {main[:12]}: "
                                        "passed, in "), said)

    def test_a_head_that_has_main_uses_one_main_though_the_ref_moves_while_it_waits(self):
        code, said, output = self.main_moves_while_it_waits(self.head)
        self.assertEqual(code, 0, output)
        self.assertEqual(self.worktree_calls()[-1]["rev"], self.main_sha)
        self.assertEqual(self.worktree_calls()[-1]["tag"], "trusted-main-v1")
        self.assertEqual(self.local_inputs_calls()[-1]["rev"], self.main_sha)
        self.assertEqual(self.local_inputs_calls()[-1]["tag"], "trusted-main-v1")
        self.assertEqual(self.local_inputs_calls()[-1]["exe"], self.worktree_calls()[-1]["exe"])
        self.assertEqual(self.ran()["head"], self.head)
        self.assertTrue(said.startswith(f"**Full gate on {self.head[:12]}: passed, in "), said)

    def test_a_head_that_conflicts_with_main_fails_before_the_gate(self):
        main = self.advance_main("change.txt", "main's own change.txt\n")
        code, said, _ = self.run_pr_gate(self.gate(missing=[]))
        self.assertEqual(code, 1, said)
        self.assertEqual(said, f"**Full gate on {self.head[:12]} merged with main at {main[:12]}: "
                               f"failed before it ran: it doesn't merge cleanly with main at "
                               f"{main[:12]}; merge main into the branch.**\n")
        self.assertIsNone(self.ran())
        mid_merge = subprocess.run(["git", "rev-parse", "-q", "--verify", "MERGE_HEAD"],
                                   cwd=self.gate_dir, capture_output=True)
        self.assertNotEqual(mid_merge.returncode, 0, "the worktree was left mid-merge")


class VerdictCase(ScratchRepo):
    def assertFails(self, gate, words):
        code, said, _ = self.run_pr_gate(gate)
        self.assertEqual(code, 1, said)
        self.assertIn(words, said.splitlines()[0])
        self.assertNotIn(": passed", said.splitlines()[0])

    def test_a_failed_command_fails(self):
        commands = [{"command": "a", "exit_code": 0, "duration_s": 1, "counts": {}},
                    {"command": "b", "exit_code": 101, "duration_s": 1, "counts": {}}]
        self.assertFails(self.gate(commands=commands, missing=[], exit=1), "failed, 1 of 2 commands")

    def test_the_fast_tier_fails(self):
        self.assertFails(self.gate(tier="fast", missing=[]), "the fast tier, not the full gate")

    def test_a_dirty_tree_fails(self):
        self.assertFails(self.gate(dirty=True, missing=[]), "wasn't clean")

    def test_a_tree_git_could_not_describe_fails(self):
        self.assertFails(self.gate(dirty=None, missing=[]), "wasn't clean")

    def test_a_partial_gate_fails_and_names_what_it_lacked(self):
        self.assertFails(self.gate(missing=["reference/ps4disasm", "runtime-pack"]),
                         "partial, without `reference/ps4disasm`, `runtime-pack`")

    def test_a_gate_that_doesnt_say_what_it_had_fails(self):
        self.assertFails(self.gate(), "doesn't say which inputs it had")

    def test_no_receipt_fails(self):
        self.assertFails(self.gate(write=False), "wrote no receipt")

    def test_a_receipt_for_another_commit_fails(self):
        self.assertFails(self.gate(sha="0" * 40, missing=[]), "wrote no receipt")

    def test_a_gate_exiting_nonzero_after_every_command_passed_fails(self):
        self.assertFails(self.gate(missing=[], exit=1), "every command passed, but the gate exited 1")


class PostCase(ScratchRepo):
    def test_the_summary_holds_nothing_but_commands_exits_times_and_counts(self):
        log = str(self.tmp / "build" / "gate" / "SECRET-LOG.log")
        commands = [{"command": "echo `a|b`", "exit_code": 1, "duration_s": 2, "counts": {},
                     "log": log, "stdout": "SECRET-OUTPUT"}]
        extra = {"summary": f"gate FAILED; receipt={log}", "dirty_paths": ["?? SECRET-PATH"],
                 "receipt_dir": log, "git_error": "SECRET-GIT"}
        code, said, _ = self.run_pr_gate(self.gate(commands=commands, missing=[], extra=extra, exit=1))
        self.assertEqual(code, 1, said)
        self.assertIn("| `echo 'a\\|b'` | 1 | 2s |  |", said)
        for leak in ("SECRET", str(self.tmp), "receipt="):
            self.assertNotIn(leak, said)
