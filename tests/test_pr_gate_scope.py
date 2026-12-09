"""tools/pr_gate.py's scope: a clean pass, receipt attribution, and a step's
scope bound to the user unit a run is in.

    PYTHONPATH=. python3 -m unittest tests.test_pr_gate_scope -v
"""
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

from tests.pr_gate_support import ROOT, ScratchRepo, git


class PassCase(ScratchRepo):
    def test_a_full_clean_complete_pass_passes_at_the_commit_in_the_kept_worktree(self):
        commands = [
            {"command": "PYTHONPATH=. python3 tools/py_suite.py", "exit_code": 0, "duration_s": 300.4,
             "counts": {"tests_run": 812, "failures": 0, "errors": 0, "skipped": 3, "status": "OK"}},
            {"command": "cargo test --manifest-path rust/Cargo.toml --workspace", "exit_code": 0,
             "duration_s": 61, "counts": {"passed": 1204, "failed": 0, "ignored": 2, "suites": 40}},
        ]
        code, said, _ = self.run_pr_gate(self.gate(commands=commands, missing=[]))
        self.assertEqual(code, 0, said)
        self.assertEqual(self.ran(), {"cwd": str(self.gate_dir), "head": self.head})
        self.assertTrue((self.tmp / "gate.lock").is_file())
        self.assertEqual(said.splitlines()[0], f"**Full gate on {self.head[:12]}: passed, in 12m 34s.**")
        self.assertIn("| `PYTHONPATH=. python3 tools/py_suite.py` | 0 | 5m 00s "
                      "| 812 run, 0 failed, 0 errors, 3 skipped |", said)
        self.assertIn("| `cargo test --manifest-path rust/Cargo.toml --workspace` | 0 | 1m 01s "
                      "| 1204 passed, 0 failed, 2 ignored |", said)

    def test_the_next_commit_moves_the_same_worktree(self):
        self.assertEqual(self.run_pr_gate(self.gate(missing=[]))[0], 0)
        (self.repo / "change.txt").write_text("the next head\n")
        git(self.repo, "commit", "-q", "-am", "next")
        nxt = git(self.repo, "rev-parse", "HEAD")
        code, said, _ = self.run_pr_gate(self.gate(missing=[]), commit=nxt)
        self.assertEqual(code, 0, said)
        self.assertEqual(self.ran(), {"cwd": str(self.gate_dir), "head": nxt})

    def test_a_short_commit_is_judged_by_its_full_sha(self):
        code, said, _ = self.run_pr_gate(self.gate(missing=[]), commit=self.head[:10])
        self.assertEqual(code, 0, said)


PASSING = {"dirty": False, "tier": "full", "duration_s": 1, "exit_code": 0, "missing_inputs": [],
           "commands": []}
FAILING = {"dirty": False, "tier": "fast", "duration_s": 1, "exit_code": 1, "missing_inputs": [],
           "commands": [{"command": "x", "exit_code": 1, "duration_s": 1, "counts": {}}]}


class AttributionCase(ScratchRepo):
    """Only the receipt this run asked its gate for counts, never another in the
    shared build/gate/, however new and for whatever commit."""

    def plant(self, name, receipt):
        out = self.repo / "build" / "gate" / name
        out.mkdir(parents=True)
        (out / "receipt.json").write_text(json.dumps({**receipt, "candidate_sha": self.head}))

    def test_a_passing_receipt_an_earlier_run_left_never_counts(self):
        self.plant(f"29991231T235959Z-{self.head[:7]}", PASSING)
        code, said, _ = self.run_pr_gate(self.gate(write=False))
        self.assertEqual(code, 1, said)
        self.assertIn("wrote no receipt", said)

    def test_a_failing_receipt_another_run_writes_meanwhile_never_counts(self):
        """A fast run of the same commit, finished while this gate waited on it."""
        others = [{"name": f"29991231T235959Z-{self.head[:7]}-fast", "receipt": FAILING}]
        code, said, _ = self.run_pr_gate(self.gate(missing=[], others=others))
        self.assertEqual(code, 0, said)

    def test_a_passing_receipt_another_run_writes_meanwhile_never_counts(self):
        others = [{"name": f"29991231T235959Z-{self.head[:7]}", "receipt": PASSING}]
        code, said, _ = self.run_pr_gate(self.gate(missing=[], write=False, others=others))
        self.assertEqual(code, 1, said)

    def test_a_gate_from_before_it_could_be_asked_fails(self):
        """One that writes its receipt where it always did, ignoring PSIV_GATE_RECEIPT."""
        code, said, _ = self.run_pr_gate(self.gate(missing=[], old=True))
        self.assertEqual(code, 1, said)
        self.assertIn("needs main merged in", said)


class ScopeCase(unittest.TestCase):
    def test_a_steps_scope_stops_with_the_user_unit_it_runs_in(self):
        from tools import pr_gate
        with tempfile.TemporaryDirectory() as tmp:
            cgroups = Path(tmp) / "cgroup"
            cgroups.write_text("0::/user.slice/user-1001.slice/user@1001.service/app.slice/run-7.service\n")
            self.assertEqual(pr_gate.caller_unit(cgroups), "run-7.service")
            # A login session's scope is the system manager's: nothing to bind to.
            cgroups.write_text("0::/user.slice/user-1001.slice/session-3.scope\n")
            self.assertIsNone(pr_gate.caller_unit(cgroups))
            self.assertIsNone(pr_gate.caller_unit(Path(tmp) / "none"))

    def test_a_unit_name_with_escapes_reaches_systemd_whole(self):
        """#290: a proj job's unit is `proj-PSIV\\x2d….service`; systemd-run
        reads a property's value as words where a backslash escapes the next
        character, so the name's own backslashes must reach it doubled."""
        from tools import pr_gate
        name = "proj-PSIV\\x2d20261101\\x2d140449\\x2dFqXQ.service"
        with tempfile.TemporaryDirectory() as tmp:
            cgroups = Path(tmp) / "cgroup"
            cgroups.write_text(f"0::/user.slice/user-1001.slice/user@1001.service/claude.slice/{name}\n")
            self.assertEqual(pr_gate.caller_unit(cgroups), name)
        self.assertEqual(pr_gate.binds_to(name), "--property=BindsTo=" + name.replace("\\", "\\\\"))
        self.assertEqual(pr_gate.binds_to("run-7.service"), "--property=BindsTo=run-7.service")

    @unittest.skipUnless(shutil.which("systemd-run") and shutil.which("systemctl")
                         and subprocess.run(["systemctl", "--user", "show-environment"],
                                            capture_output=True).returncode == 0,
                         "needs the user's systemd manager")
    def test_a_step_runs_from_a_user_unit_whose_name_has_escapes(self):
        """A real step, run from a real user unit named `…\\x2d…`, which
        reports its result in a file (`--wait` needs the session bus, which
        a job may lack). The negative control, run from the same unit: its
        name undoubled, which systemd reports not found."""
        tag = f"psiv-test-pr-gate-{os.getpid()}"
        caller = f"{tag}\\x2dcaller.service"
        with tempfile.TemporaryDirectory() as tmp:
            result = Path(tmp) / "result.json"
            script = Path(tmp) / "caller.py"
            script.write_text(
                "import json, subprocess, sys\n"
                "from pathlib import Path\n"
                "from tools import pr_gate\n"
                "said = {'unit': pr_gate.caller_unit()}\n"
                "try:\n"
                f"    said['step'] = pr_gate.run_step([sys.executable, '-c', 'pass'], Path('.'), {tag + '.scope'!r})\n"
                "except Exception as error:\n"
                "    said['step'] = repr(error)\n"
                f"raw = subprocess.run(['systemd-run', '--user', '--scope', '--quiet', '--collect', '--unit={tag}-raw.scope',\n"
                "                       '--property=BindsTo=' + said['unit'], '--', 'true'], capture_output=True, text=True)\n"
                "said['raw'] = [raw.returncode, raw.stderr]\n"
                f"Path({str(result) + '.part'!r}).write_text(json.dumps(said))\n"
                f"Path({str(result) + '.part'!r}).rename({str(result)!r})\n")
            started = subprocess.run(
                ["systemd-run", "--user", "--quiet", "--collect", f"--unit={caller}",
                 f"--working-directory={ROOT}", f"--setenv=PYTHONPATH={ROOT}",
                 *(f"--setenv={var}" for var in ("PATH", "XDG_RUNTIME_DIR") if var in os.environ),
                 "--", sys.executable, str(script)],
                capture_output=True, text=True, timeout=60)
            self.assertEqual(started.returncode, 0, started.stderr)
            self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", caller], capture_output=True)
            for _ in range(600):
                if result.exists():
                    break
                time.sleep(0.1)
            said = json.loads(result.read_text())
        self.assertEqual(said["unit"], caller)
        self.assertEqual(said["step"], 0)
        self.assertNotEqual(said["raw"][0], 0, said["raw"][1])
        self.assertIn("not found", said["raw"][1])

    def stop(self, show, events=None):
        """stop_scope against a systemctl that shows `show`, and a cgroup
        tree where the scope's cgroup.events reads `events` (None: gone)."""
        from tools import pr_gate
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            (tmp / "systemctl").write_text(f"#!/bin/sh\n[ \"$2\" = show ] && printf '%s' {shlex.quote(show)}\nexit 0\n")
            (tmp / "systemctl").chmod(0o755)
            if events is not None:
                (tmp / "cg" / "app.slice" / "s.scope").mkdir(parents=True)
                (tmp / "cg" / "app.slice" / "s.scope" / "cgroup.events").write_text(events)
            with mock.patch.dict(os.environ, {"PATH": f"{tmp}:{os.environ['PATH']}"}):
                pr_gate.stop_scope("s.scope", cgroups=tmp / "cg")

    def test_a_stop_counts_only_once_its_cgroup_is_gone_or_empty(self):
        from tools import pr_gate
        group = "ControlGroup=/app.slice/s.scope\n"
        self.stop("ActiveState=inactive\nControlGroup=\n")
        self.stop("ActiveState=inactive\n" + group)
        self.stop("ActiveState=failed\n" + group, "populated 0\nfrozen 0\n")
        # Processes that outlived SIGKILL: the scope failed, its cgroup still full.
        with self.assertRaisesRegex(pr_gate.Unsupervised, "outlived its stop"):
            self.stop("ActiveState=failed\n" + group, "populated 1\nfrozen 0\n")
        with self.assertRaisesRegex(pr_gate.Unsupervised, "outlived its stop"):
            self.stop("ActiveState=deactivating\n" + group)
