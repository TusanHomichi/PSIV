"""tools/pr_gate.py's steps: a worktree and inputs prepared first, the worktree's
lock, machine failures passed through, and everything a run starts stopped.

    PYTHONPATH=. python3 -m unittest tests.test_pr_gate_steps -v
"""
import fcntl
import json
import os
import shlex
import shutil
import signal
import subprocess
import sys
import time

from tests.pr_gate_support import ScratchRepo, git


class MachineCase(ScratchRepo):
    def test_a_signal_is_128_plus_it(self):
        code, said, _ = self.run_pr_gate(self.gate(signal=signal.SIGTERM, missing=[]))
        self.assertEqual(code, 128 + signal.SIGTERM, said)
        self.assertIn(f"stopped by signal {int(signal.SIGTERM)}", said)

    def test_126_and_up_pass_through(self):
        code, said, _ = self.run_pr_gate(self.gate(missing=[], exit=126))
        self.assertEqual(code, 126, said)

    def test_a_gate_that_cant_start_is_127(self):
        code, said, output = self.run_pr_gate([str(self.tmp / "no-such-gate")])
        self.assertEqual(code, 127, said)
        self.assertIn("couldn't start", output)


class StepCase(ScratchRepo):
    def test_inputs_that_cant_be_linked_fail_before_the_gate(self):
        code, said, _ = self.run_pr_gate(self.gate(missing=[]), env={"PR_GATE_TEST_INPUTS": "fail"})
        self.assertEqual(code, 1, said)
        self.assertEqual(said, f"**Full gate on {self.head[:12]}: failed before it ran: "
                               "the local inputs couldn't be prepared.**\n")
        self.assertIsNone(self.ran())

    def test_a_worktree_that_cant_be_prepared_fails_before_the_gate(self):
        """The main checkout is never the gate's worktree: pinned main's psiv-gate worktree refuses it."""
        code, said, _ = self.run_pr_gate(self.gate(missing=[]), directory=self.repo)
        self.assertEqual(code, 1, said)
        self.assertIn("failed before it ran: the gate's worktree couldn't be prepared", said)
        self.assertIsNone(self.ran())
        self.assertEqual(git(self.repo, "rev-parse", "HEAD"), self.head)

    def test_a_commit_this_checkout_lacks_fails_before_anything(self):
        code, said, _ = self.run_pr_gate(self.gate(missing=[]), commit="1" * 40)
        self.assertEqual(code, 1, said)
        self.assertIn("the commit isn't in this checkout", said)
        self.assertFalse(self.gate_dir.exists())

    def test_a_call_it_cant_read_is_2(self):
        for args in ([], ["DIR", "COMMIT"], ["DIR", "COMMIT", "--"], ["DIR", "--"]):
            source = git(self.repo, "show", "origin/main:tools/pr_gate.py")
            done = subprocess.run([sys.executable, "-", *args], cwd=self.repo, input=source,
                                  capture_output=True, text=True)
            self.assertEqual(done.returncode, 2, (args, done.stderr))


class LockCase(ScratchRepo):
    def test_it_waits_for_the_worktrees_lock(self):
        with open(self.tmp / "gate.lock", "a") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            process, printed = self.start_at_lock(self.gate(missing=[]))
            self.assertIsNone(self.ran())
            self.assertFalse(self.gate_dir.exists())
            fcntl.flock(held, fcntl.LOCK_UN)
            output = printed + process.communicate(timeout=120)[0]
            self.assertEqual(process.returncode, 0, output)
        self.assertEqual(self.ran()["head"], self.head)


def alive(pid):
    """Whether pid is a process that hasn't ended (a zombie has)."""
    try:
        with open(f"/proc/{pid}/stat") as stat:
            return stat.read().rsplit(")", 1)[1].split()[0] != "Z"
    except FileNotFoundError:
        return False


def wait_for(path, timeout=60):
    deadline = time.monotonic() + timeout
    while not path.exists():
        if time.monotonic() > deadline:
            raise AssertionError(f"{path} never came")
        time.sleep(0.05)


class StopCase(ScratchRepo):
    """The worktree stays the run's till everything it started has stopped."""

    def held(self, **spec):
        return self.gate(missing=[], hold=str(self.tmp / "release"), child=str(self.tmp / "child"),
                         me=str(self.tmp / "gate-pid"),
                         mark=str(self.tmp / "started"), ended=str(self.tmp / "ended"), **spec)

    def lock_is_free(self):
        with open(self.tmp / "gate.lock", "a") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                return False
            fcntl.flock(lock, fcntl.LOCK_UN)
            return True

    def test_a_stopped_run_stops_its_gate_and_all_it_started_before_the_lock_goes(self):
        for signum in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            for name in ("started", "gate-pid", "child", "detached", "ended"):
                (self.tmp / name).unlink(missing_ok=True)
            process = self.start(self.held(detach=str(self.tmp / "detached")))
            wait_for(self.tmp / "child")
            gate = int((self.tmp / "gate-pid").read_text())
            started = [gate, int((self.tmp / "child").read_text()), int((self.tmp / "detached").read_text())]
            process.send_signal(signum)
            output, _ = process.communicate(timeout=60)
            self.assertEqual(process.returncode, 128 + signum, output)
            self.assertFalse(any(alive(pid) for pid in started), signum)
            self.assertFalse((self.tmp / "ended").exists())
            self.assertTrue(self.lock_is_free())
            self.assertIn(f"stopped by signal {int(signum)}", self.summary_file.read_text())

    def test_a_run_killed_outright_has_all_it_left_stopped_before_the_next_touches_the_worktree(self):
        first = self.start(self.held(detach=str(self.tmp / "detached")))
        wait_for(self.tmp / "child")
        wait_for(self.tmp / "detached")
        gate = int((self.tmp / "gate-pid").read_text())
        left = [gate, int((self.tmp / "child").read_text()), int((self.tmp / "detached").read_text())]
        first.kill()
        first.wait(timeout=60)
        # Its gate lives on, holding the other end of this.
        first.stdout.close()
        self.assertTrue(all(alive(pid) for pid in left))
        before = len(self.systemd_log.read_text().splitlines())
        code, said, output = self.run_pr_gate(self.gate(missing=[], mark=str(self.tmp / "second")),
                                              summary=self.tmp / "second.md")
        self.assertEqual(code, 0, output)
        self.assertFalse(any(alive(pid) for pid in left))
        self.assertFalse((self.tmp / "ended").exists())
        # The first thing the next run did, once it held the lock: stop what was left.
        first_call = self.systemd_log.read_text().splitlines()[before]
        self.assertTrue(first_call.startswith("stop ") and not first_call.endswith(" 0"), first_call)

    def test_a_stop_before_the_lock_is_a_stop_too(self):
        """A stop while it reads the commit, before any step: a git that waits."""
        bin_dir = self.tmp / "git-bin"
        bin_dir.mkdir()
        asked = self.tmp / "asked"
        real = shutil.which("git")
        (bin_dir / "git").write_text(
            f'#!/bin/sh\ncase "$1" in rev-parse) : >{shlex.quote(str(asked))}; exec sleep 300;; esac\n'
            f'exec {shlex.quote(real)} "$@"\n')
        (bin_dir / "git").chmod(0o755)
        process = self.start(self.gate(missing=[]), env={"PATH": f"{bin_dir}:{self.bin}:{os.environ['PATH']}"})
        wait_for(asked)
        process.send_signal(signal.SIGTERM)
        output, _ = process.communicate(timeout=60)
        self.assertEqual(process.returncode, 128 + signal.SIGTERM, output)
        self.assertIn("stopped by signal 15", self.summary_file.read_text())
        self.assertIsNone(self.ran())

    def test_no_user_manager_is_the_machine_failing(self):
        code, said, output = self.run_pr_gate(self.gate(missing=[]), env={"FAKE_NO_MANAGER": "1"})
        self.assertEqual(code, 126, output)
        self.assertIn("no user systemd manager", said)
        self.assertIsNone(self.ran())

    def test_no_systemctl_is_the_machine_failing(self):
        """A PATH with git and systemd-run but no systemctl."""
        bare = self.tmp / "bare"
        bare.mkdir()
        (bare / "git").symlink_to(shutil.which("git"))
        (bare / "systemd-run").symlink_to(self.bin / "systemd-run")
        code, said, output = self.run_pr_gate(self.gate(missing=[]), env={"PATH": str(bare)})
        self.assertEqual(code, 126, output)
        self.assertIn("no user systemd manager", said)
        self.assertIsNone(self.ran())

    def test_a_scope_that_never_ran_its_command_is_the_machine_failing(self):
        code, said, output = self.run_pr_gate(self.gate(missing=[]), env={"FAKE_SCOPE_FAILS": "1"})
        self.assertEqual(code, 126, output)
        self.assertIn("never ran its command", said)
        self.assertIsNone(self.ran())

    def test_arguments_reach_the_step_as_they_are(self):
        got = self.tmp / "argv.json"
        script = self.tmp / "argv.py"
        script.write_text(f"import json, sys\nopen({str(got)!r}, 'w').write(json.dumps(sys.argv[1:]))\n")
        literal = ["${HOME}", "$HOME", "${PR_GATE_UNSET}", "a $b ${c}"]
        self.run_pr_gate([sys.executable, str(script), *literal])
        self.assertEqual(json.loads(got.read_text()), literal)

    def test_every_spelling_of_the_worktree_shares_its_lock_and_scope(self):
        (self.tmp / "sub").mkdir()
        (self.tmp / "alias").symlink_to(self.tmp)
        with open(self.tmp / "gate.lock", "a") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            process, printed = self.start_at_lock(self.gate(missing=[]),
                                                  directory=self.tmp / "sub" / ".." / "gate")
            self.assertIsNone(self.ran())
            fcntl.flock(held, fcntl.LOCK_UN)
            output = printed + process.communicate(timeout=120)[0]
            self.assertEqual(process.returncode, 0, output)
        code, _, output = self.run_pr_gate(self.gate(missing=[]), directory=self.tmp / "alias" / "gate")
        self.assertEqual(code, 0, output)
        code, _, output = self.run_pr_gate(self.gate(missing=[]))
        self.assertEqual(code, 0, output)
        units = {word for line in self.systemd_log.read_text().splitlines()
                 for word in line.split() if word.startswith("--unit=") or line.startswith("stop ") and
                 word.endswith(".scope")}
        self.assertEqual(len({u.removeprefix("--unit=") for u in units}), 1, units)
        self.assertFalse((self.tmp / "sub" / "gate").exists() or (self.tmp / "sub" / "gate.lock").exists())

    def test_whatever_a_step_left_running_is_stopped_before_the_next_step(self):
        """A gate that exits leaving a process behind: one of its session, and
        one of a session of its own that kept none of its descriptors."""
        orphans = [self.tmp / "orphan", self.tmp / "detached"]
        script = self.tmp / "leave.py"
        script.write_text(
            "import subprocess, sys\n"
            "child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(300)'])\n"
            f"open({str(orphans[0])!r}, 'w').write(str(child.pid))\n"
            "child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(300)'],\n"
            "                         start_new_session=True, close_fds=True)\n"
            f"open({str(orphans[1])!r}, 'w').write(str(child.pid))\n")
        code, said, output = self.run_pr_gate([sys.executable, str(script)])
        self.assertEqual(code, 1, output)
        self.assertFalse(any(alive(int(orphan.read_text())) for orphan in orphans))
