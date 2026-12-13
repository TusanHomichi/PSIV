"""Gate bootstrap, toolchain, inventory and real lock admission in scratch repos.

Execution and receipt controls live in psiv-gate's Rust tests. Hosted bootstrap
tests need only Python and git, including on a machine without Cargo.
"""
import contextlib
import fcntl
import io
import os
import shlex
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

from tests import scratch_git
from tools.gate import (EXIT_UNEQUIPPED, FAST_COMMANDS, GATE_COMMANDS, GATE_MEASURED_PARALLELISM,
                        GATE_RUST_PROBES, RECEIPT_ENV, GateRefused, admission, cargo_parallelism,
                        gate_environment, gate_lock, git_info, main, receipt_dir_for, toolchain_missing)
from tools.heavy_lock import (HEAVY_LOCK_ENV, HELD_CLASS_ENV, HELD_ENV, HELD_SLOTS_ENV,
                              PRIORITY_ENV, gate_lock_path, heavy_lock_path)

REPO_ROOT = Path(__file__).resolve().parents[1]
DEVELOPMENT = REPO_ROOT / "docs" / "DEVELOPMENT.md"

(CHECKS_COMMAND, UNITTEST_COMMAND, FMT_COMMAND, CARGO_TEST_COMMAND, CLIPPY_COMMAND,
 CERTIFY_COMMAND) = GATE_COMMANDS
#: Holds `argv[1]` exclusively, says `held`, and keeps it until stdin closes.
HEAVY_HOLDER = """
import fcntl, sys
held = open(sys.argv[1], "a")
fcntl.flock(held, fcntl.LOCK_EX)
print("held", flush=True)
sys.stdin.readline()
"""

#: A gate from before the lock queue: the gate lock, then (on a line from
#: stdin) the heavy lock, both by raw flock; prints `gate`, then `ran`.
OLD_GATE = """
import fcntl, sys
gate = open(sys.argv[1], "a")
fcntl.flock(gate, fcntl.LOCK_EX)
print("gate", flush=True)
sys.stdin.readline()
heavy = open(sys.argv[2], "a")
fcntl.flock(heavy, fcntl.LOCK_EX)
print("ran", flush=True)
"""

MMAP_CHILD = """
import mmap, sys, time
handle = open(sys.argv[1], "r+b")
mapping = mmap.mmap(handle.fileno(), 0)
print("mapped", flush=True)
time.sleep(60)
"""


def run_checks_blocks(text):
    """The command lines of each fenced `bash` block under `## Run checks`.

    The first block is the full gate, the second the fast tier. Every
    non-empty line of a block is a command, so a comment or an extra command
    there shows up as a mismatch against GATE_COMMANDS or FAST_COMMANDS.
    """
    lines = text.splitlines()
    heading = next((i for i, line in enumerate(lines) if line.strip() == "## Run checks"), None)
    if heading is None:
        raise AssertionError("docs/DEVELOPMENT.md has no `## Run checks` heading")
    blocks, inside, collected = [], False, []
    for line in lines[heading + 1:]:
        if inside:
            if line.strip() == "```":
                blocks.append(collected)
                inside, collected = False, []
            elif line.strip():
                collected.append(line.rstrip())
        elif line.strip() == "```bash":
            inside = True
        elif line.startswith("## "):
            break
    if inside:
        raise AssertionError("a `## Run checks` fenced bash block is unclosed")
    return blocks


class DocAgreementCase(unittest.TestCase):
    """GATE_COMMANDS and the documented Run checks block are the same list."""

    def test_gate_commands_are_the_run_checks_block(self):
        block = run_checks_blocks(DEVELOPMENT.read_text())[0]
        for command in GATE_COMMANDS:
            self.assertIn(command, block)
        self.assertEqual(block, GATE_COMMANDS)

    def test_the_full_gate_certifies_and_the_fast_tier_does_not(self):
        # #269: a pair drifted for three days because no merge ran certify.
        self.assertEqual(CERTIFY_COMMAND,
                         "PSIV_GODOT_SLOTS=4 nix develop --command python3 tools/certify.py --jobs 4")
        self.assertNotIn(CERTIFY_COMMAND, FAST_COMMANDS)

    def test_fast_commands_are_the_second_run_checks_block(self):
        blocks = run_checks_blocks(DEVELOPMENT.read_text())
        self.assertGreaterEqual(len(blocks), 2, "no fast-tier block under `## Run checks`")
        self.assertEqual(blocks[1], FAST_COMMANDS)

    def test_the_fast_tier_runs_the_full_gates_static_checks(self):
        """fmt, clippy and the repository checks are the same commands in both tiers."""
        for command in (CHECKS_COMMAND, FMT_COMMAND, CLIPPY_COMMAND):
            self.assertIn(command, FAST_COMMANDS)

    def test_both_tiers_run_all_cargo_test_binaries_after_a_failure(self):
        for commands in (GATE_COMMANDS, FAST_COMMANDS):
            with self.subTest(commands=commands):
                cargo_test, = (
                    command.split()
                    for command in commands
                    if command.startswith("cargo test ")
                )
                self.assertIn("--no-fail-fast", cargo_test)


class EntryPointCase(unittest.TestCase):
    """The `--list` path: print the commands, run none of them."""

    def test_list_prints_the_commands_and_exits_zero(self):
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            code = main(["--list"])
        self.assertEqual(code, 0)
        self.assertEqual(buffer.getvalue().splitlines(), GATE_COMMANDS)

    def test_fast_list_prints_the_fast_commands(self):
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            code = main(["--fast", "--list"])
        self.assertEqual(code, 0)
        self.assertEqual(buffer.getvalue().splitlines(), FAST_COMMANDS)


class ToolchainCase(unittest.TestCase):
    """The preflight: a shell without the gate's toolchain is the machine failing.

    Without it, every command the toolchain is missing for fails, and the gate
    exits 1: a red verdict on a commit for the machine's reason (#286, the
    steward's gates on #279 and #282).
    """

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.env = {"PATH": str(self.bin)}

    def put(self, name, body):
        program = self.bin / name
        program.write_bytes(body.encode() if isinstance(body, str) else body)
        program.chmod(0o755)

    def put_python(self):
        # A script, not a link: a link to a virtual environment's python
        # elsewhere would lose the environment.
        self.put("python3", f'#!/bin/sh\nexec {shlex.quote(sys.executable)} "$@"\n')

    def put_cargo(self, failing=()):
        """A cargo whose subcommands in `failing` fail, as a rustup shim does without
        its toolchain or component; `--version` alone is cargo's own."""
        cases = "".join(f"  {sub}) exit 1 ;;\n" for sub in failing)
        self.put("cargo", f'#!/bin/sh\ncase "$1" in\n{cases}  *) exit 0 ;;\nesac\n')

    def missing(self, modules=None):
        return toolchain_missing(self.env, self.root, {"json": "JSON"} if modules is None else modules)

    def test_a_full_toolchain_is_missing_nothing(self):
        self.put_python()
        self.put_cargo()
        self.assertEqual(self.missing(), [])

    def test_each_missing_module_and_rust_part_is_named(self):
        self.put_python()
        self.put_cargo(failing=("fmt", "clippy"))
        modules = {"json": "JSON", "a_package_nobody_has_286": "Nobody's"}
        self.assertEqual(self.missing(modules), ["Nobody's", "rustfmt", "clippy"])
        self.assertEqual(list(GATE_RUST_PROBES), ["cargo", "rustfmt", "clippy"])

    def test_a_shim_without_its_toolchain_is_missing_it(self):
        self.put_python()
        self.put("cargo", "#!/bin/sh\necho 'error: toolchain is not installed' >&2\nexit 1\n")
        self.assertEqual(self.missing(), ["cargo", "rustfmt", "clippy"])

    def test_no_cargo_is_missing_all_of_rust(self):
        self.put_python()
        self.assertEqual(self.missing(), ["cargo", "rustfmt", "clippy"])

    def test_a_module_that_fails_its_import_is_missing(self):
        self.put_python()
        self.put_cargo()
        # Found where the commands run from, and broken when imported: what a
        # package built for another interpreter does.
        (self.root / ("broken_286" + ".py")).write_text("raise RuntimeError('built for another python')\n")
        # And a package that imports while the submodule that loads its native
        # extension doesn't, as Pillow's `PIL.Image` does with `_imaging`.
        package = self.root / "half_286"
        package.mkdir()
        (package / ("__init__" + ".py")).write_text("")
        (package / ("Image" + ".py")).write_text("raise ImportError('no _imaging')\n")
        modules = {"broken_286": "Broken", "half_286": "Half", "half_286.Image": "Half's images"}
        self.assertEqual(self.missing(modules), ["Broken", "Half's images"])

    def test_a_python3_that_is_absent_or_wont_start_is_missing(self):
        self.put_cargo()
        self.assertEqual(self.missing(), ["python3"])
        for broken in ("#!/no/such/interpreter\n",   # its interpreter is gone
                       b"\x7fELF\x02\x01\x01garbage",  # a binary the kernel can't load
                       "print('no shebang')\n"):    # not executable as it stands
            with self.subTest(broken=broken):
                self.put("python3", broken)
                self.assertEqual(self.missing(), ["python3"])
        self.put_python()
        (self.bin / "python3").chmod(0o644)     # there, but not executable
        self.assertEqual(self.missing(), ["python3"])

    def test_main_exits_126_and_runs_nothing_without_it(self):
        errors = io.StringIO()
        with mock.patch("tools.gate.toolchain_missing", return_value=["Pillow", "cargo"]), \
                mock.patch("tools.gate.run_gate") as gate, contextlib.redirect_stderr(errors):
            code = main(["--wait"])
        self.assertEqual(code, EXIT_UNEQUIPPED)
        self.assertEqual(code, 126)
        gate.assert_not_called()
        said = errors.getvalue()
        for words in ("nothing was run", "no Pillow, cargo", "nix develop", "Current environment"):
            self.assertIn(words, said)

    def test_main_runs_the_gate_with_it(self):
        with mock.patch("tools.gate.toolchain_missing", return_value=[]) as check, \
                mock.patch("tools.gate.receipt_dir_for", return_value=self.root / "receipt"), \
                mock.patch("tools.gate.run_gate", return_value=0) as gate:
            self.assertEqual(main(["--wait"]), 0)
        gate.assert_called_once()
        # It asks of the environment the commands get, not the caller's own.
        env = check.call_args.args[0]
        self.assertIn("CARGO_BUILD_JOBS", env)
        self.assertNotIn(RECEIPT_ENV, env)


class GateRunCase(unittest.TestCase):
    """A throwaway git repo, a receipt directory and an admission probe."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name).resolve()
        self.receipt_dir = self.root / "build" / "gate" / "20260101T000000Z-fixture"
        self.head_sha = self.init_repo()
        # The run's heavy lock is the fixture repo's own, never the real one.
        environ = {key: value for key, value in os.environ.items()
                   if key not in (HEAVY_LOCK_ENV, HELD_ENV, HELD_CLASS_ENV, HELD_SLOTS_ENV,
                                  PRIORITY_ENV)}
        patcher = mock.patch.dict(os.environ, environ, clear=True)
        patcher.start()
        self.addCleanup(patcher.stop)

    def git(self, *args):
        completed = subprocess.run(["git", *args], cwd=self.root, check=True,
                                   stdout=subprocess.PIPE, text=True)
        return completed.stdout.strip()

    def init_repo(self):
        """A committed repo whose `build/` is ignored, so only real edits are dirty."""
        scratch_git.init(self.root)
        self.git("config", "user.email", "gate@example.invalid")
        self.git("config", "user.name", "gate test")
        self.git("config", "commit.gpgsign", "false")
        (self.root / ".gitignore").write_text("build/\n")
        (self.root / "README.md").write_text("# throwaway repo\n")
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "init")
        return self.git("rev-parse", "HEAD")

    def probe(self, marker="ran.txt", **kwargs):
        """A child sees the admission markers while both locks are held."""
        with admission(self.root, **kwargs):
            return subprocess.run([sys.executable, "-c",
                                   "import os, sys; open(sys.argv[1], 'w').write("
                                   f"os.environ.get('{HELD_ENV}', '') + '\\n' + "
                                   f"os.environ.get('{HELD_CLASS_ENV}', ''))", marker],
                                  cwd=self.root).returncode

    def test_the_run_holds_the_heavy_lock_and_exports_the_marker(self):
        self.assertEqual(self.probe(), 0)
        self.assertEqual((self.root / "ran.txt").read_text().splitlines(),
                         [str(self.root / "build" / "continuation-heavy.lock"), "exclusive"])

    def test_git_snapshot_is_clean_until_the_tree_changes(self):
        self.assertEqual(git_info(self.root), {"candidate_sha": self.head_sha,
                         "short_sha": self.git("rev-parse", "--short", "HEAD"),
                         "dirty": False, "dirty_paths": []})
        (self.root / "scratch.txt").write_text("uncommitted\n")
        self.assertTrue(git_info(self.root)["dirty"])
        self.assertEqual(git_info(self.root)["dirty_paths"], ["?? scratch.txt"])

    def test_negative_control_a_gate_under_a_build_holder_is_refused(self):
        """The class is real: under a holder that excludes nobody the gate's
        exclusive request exits 2 and runs nothing."""
        heavy = heavy_lock_path(self.root)
        with mock.patch.dict(os.environ, {HELD_ENV: str(heavy.resolve()),
                                          HELD_CLASS_ENV: "build"}), \
                contextlib.redirect_stdout(io.StringIO()) as out, \
                self.assertRaises(SystemExit) as refused:
            self.probe()
        self.assertEqual(refused.exception.code, 2)
        self.assertIn("an exclusive run was started under a build-class holder",
                      out.getvalue())
        self.assertFalse((self.root / "ran.txt").exists())

    def gate_beside(self, lock_class, tier):
        """Read the actual queue rank between the wait notice and the grant."""
        heavy = heavy_lock_path(self.root)
        heavy.parent.mkdir(parents=True, exist_ok=True)
        holder = subprocess.Popen(
            [sys.executable, str(REPO_ROOT / "tools" / "heavy_lock.py"), "run", "--class",
             lock_class, "--", sys.executable, "-c",
             'import sys; print("held", flush=True); sys.stdin.readline()'],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
            env={**os.environ, HEAVY_LOCK_ENV: str(heavy)})
        self.addCleanup(holder.wait, 30)
        self.addCleanup(holder.stdout.close)
        self.assertEqual(holder.stdout.readline().strip(), "held")
        announced = threading.Event()

        class WaitNotice(io.StringIO):
            def write(self, text):
                result = super().write(text)
                if f"waiting for {heavy}" in self.getvalue():
                    announced.set()
                return result

        outcome = {}
        gate = threading.Thread(target=lambda: outcome.update(
            code=self.probe(tier=tier, heavy_lock=heavy)))
        with contextlib.redirect_stdout(WaitNotice()) as output:
            gate.start()
            try:
                self.assertTrue(announced.wait(30), output.getvalue())
                self.assertFalse((self.root / "ran.txt").exists(),
                                 "the gate is exclusive: it waits for every shared holder")
                entries = list(Path(f"{heavy}.queue").glob("*-exclusive"))
                self.assertEqual(len(entries), 1, entries)
                rank = int(entries[0].name.partition("-")[0])
            finally:
                holder.stdin.close()
                gate.join(30)
        self.assertFalse(gate.is_alive())
        self.assertEqual(outcome["code"], 0)
        self.assertTrue((self.root / "ran.txt").is_file())
        return rank

    def test_the_gate_waits_for_a_python_suite_holder(self):
        self.assertEqual(self.gate_beside("python", "full"), 0)

    def test_negative_control_the_fast_tier_queues_below_the_full_gate(self):
        self.assertEqual(self.gate_beside("python", "fast"), 2)

    def test_negative_control_a_build_beside_the_python_holder_does_not_wait(self):
        """The same shape with a shared request instead of the gate proceeds, so
        the wait above is the gate's class."""
        heavy = heavy_lock_path(self.root)
        heavy.parent.mkdir(parents=True, exist_ok=True)
        env = {**os.environ, HEAVY_LOCK_ENV: str(heavy)}
        tool = str(REPO_ROOT / "tools" / "heavy_lock.py")
        holder = subprocess.Popen(
            [sys.executable, tool, "run", "--class", "python", "--", sys.executable, "-c",
             'import sys; print("held", flush=True); sys.stdin.readline()'],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, env=env)
        self.addCleanup(holder.wait, 30)
        self.addCleanup(holder.stdout.close)
        self.assertEqual(holder.stdout.readline().strip(), "held")
        done = subprocess.run([sys.executable, tool, "run", "--class", "build", "--", "true"],
                              capture_output=True, text=True, timeout=30, env=env)
        holder.stdin.close()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertNotIn("waiting", done.stderr)

    def test_a_held_lock_refuses_the_second_gate(self):
        lock_file = gate_lock_path(self.root)
        lock_file.parent.mkdir(parents=True, exist_ok=True)
        with lock_file.open("a") as held:
            fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
            with self.assertRaises(GateRefused) as caught:
                self.probe("refused.txt")
        self.assertEqual(caught.exception.exit_code, 2)
        self.assertIn(str(lock_file), str(caught.exception))
        self.assertFalse((self.root / "refused.txt").exists())  # nothing ran
        self.assertFalse((self.receipt_dir / "receipt.json").exists())
        code = self.probe("after.txt")  # released: it starts again
        self.assertEqual(code, 0)
        code = self.probe("again.txt")  # and the run released its own
        self.assertEqual(code, 0)

    def gate_lock_holder(self):
        lock_file = gate_lock_path(self.root)
        lock_file.parent.mkdir(parents=True, exist_ok=True)
        holder = subprocess.Popen([sys.executable, "-c", HEAVY_HOLDER, str(lock_file)],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.addCleanup(self.stop, holder)
        self.assertEqual(holder.stdout.readline().strip(), "held")
        return lock_file, holder

    def test_a_nested_gate_refuses_a_busy_gate_lock_even_with_wait(self):
        """Under a heavy holder the heavy lock is already taken; waiting for the
        gate lock would invert the lock order, so the gate refuses at once."""
        heavy = heavy_lock_path(self.root)
        heavy.parent.mkdir(parents=True, exist_ok=True)
        lock_file, holder = self.gate_lock_holder()
        outcome = {}

        def gate():
            try:
                self.probe("nested.txt", wait=True)
            except GateRefused as refusal:
                outcome["refused"] = refusal

        with mock.patch.dict(os.environ, {HELD_ENV: str(heavy.resolve()),
                                          HELD_CLASS_ENV: "exclusive"}), \
                contextlib.redirect_stdout(io.StringIO()):
            thread = threading.Thread(target=gate, daemon=True)
            thread.start()
            thread.join(timeout=10)
        self.assertFalse(thread.is_alive(), "the nested gate waited for the gate lock")
        self.assertEqual(outcome["refused"].exit_code, 2)
        self.assertIn(f"pid {holder.pid}", str(outcome["refused"]))
        self.assertFalse((self.root / "nested.txt").exists())

    def test_negative_control_a_blocking_gate_lock_acquire_there_hangs(self):
        lock_file, holder = self.gate_lock_holder()

        def acquire():
            with gate_lock(lock_file, wait=True):
                pass

        with contextlib.redirect_stdout(io.StringIO()):
            thread = threading.Thread(target=acquire, daemon=True)
            thread.start()
            thread.join(timeout=1.0)
            self.assertTrue(thread.is_alive(), "a blocking acquire waits on the holder")
            holder.stdin.close()
            thread.join(timeout=30)
        self.assertFalse(thread.is_alive())

    def test_the_gate_lock_is_taken_before_the_heavy_lock(self):
        """One order everywhere (heavy_lock's docstring): every deployed gate
        takes the gate lock and then the heavy lock."""
        taken = []

        @contextlib.contextmanager
        def recorder(name):
            taken.append(name)
            yield mock.Mock(handles=())

        with mock.patch("tools.gate.gate_lock", lambda *a, **k: recorder("gate")), \
                mock.patch("tools.gate.hold_heavy_lock", lambda *a, **k: recorder("heavy")):
            self.probe("ordered.txt")
        self.assertEqual(taken, ["gate", "heavy"])

    def test_an_old_protocol_gate_and_a_new_gate_do_not_deadlock(self):
        """An old gate holds the gate lock while the heavy lock is busy; a new
        `--wait` gate arrives; the heavy holder leaves; only then does the old
        gate ask for the heavy lock. Both must finish. A gate that took the
        heavy lock first would hold it here while waiting for the gate lock,
        and the old gate would wait on it forever."""
        heavy = heavy_lock_path(self.root)
        heavy.parent.mkdir(parents=True, exist_ok=True)
        lock_file = gate_lock_path(self.root)
        lock_file.parent.mkdir(parents=True, exist_ok=True)
        holder = subprocess.Popen([sys.executable, "-c", HEAVY_HOLDER, str(heavy)],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.addCleanup(self.stop, holder)
        self.assertEqual(holder.stdout.readline().strip(), "held")
        old = subprocess.Popen([sys.executable, "-c", OLD_GATE, str(lock_file), str(heavy)],
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.addCleanup(self.stop, old)
        self.assertEqual(old.stdout.readline().strip(), "gate")
        output, outcome = io.StringIO(), {}

        def gate():
            outcome["code"] = self.probe("new.txt", wait=True)

        with contextlib.redirect_stdout(output):
            thread = threading.Thread(target=gate, daemon=True)
            thread.start()
            for _ in range(300):  # bounded: 30 s for the new gate to start waiting
                if "waiting for" in output.getvalue():
                    break
                time.sleep(0.1)
            self.assertIn("waiting for", output.getvalue())
            holder.stdin.close()
            holder.wait(timeout=30)
            # Probe independently. A gate waiting on the old outer
            # lock must leave the inner one entirely free.
            with heavy.open("a") as probe:
                for _ in range(20):
                    fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    fcntl.flock(probe, fcntl.LOCK_UN)
                    time.sleep(0.1)
            try:
                ran, _ = old.communicate("go\n", timeout=30)
            except subprocess.TimeoutExpired:
                self.fail("deadlock: the old gate never got the heavy lock")
            thread.join(timeout=30)
        self.assertEqual(ran.strip(), "ran")
        self.assertFalse(thread.is_alive())
        self.assertEqual(outcome["code"], 0)

    def test_a_loaded_extension_does_not_refuse_the_gate(self):
        """Run roots made the old refusal protect nothing (tools/godot.py):
        a process mapping the checkout's library, the editor's case, leaves the
        gate free to run and rebuild it."""
        extension = self.root / "rust" / "target" / "debug" / "libpsiv_godot.so"
        extension.parent.mkdir(parents=True)
        extension.write_bytes(b"\x7fELF gate fixture\n")
        child = subprocess.Popen([sys.executable, "-c", MMAP_CHILD, str(extension)],
                                 stdout=subprocess.PIPE, text=True)
        self.addCleanup(self.stop, child)
        self.assertEqual(child.stdout.readline().strip(), "mapped")
        code = self.probe()
        self.assertEqual(code, 0)
        self.assertTrue((self.root / "ran.txt").exists())

    @staticmethod
    def stop(child):
        """Stop `child` by its own handle, waiting for the mapping to disappear."""
        if child.poll() is None:
            child.terminate()
        try:
            child.wait(timeout=15)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(timeout=15)
        if child.stdin:
            child.stdin.close()
        if child.stdout:
            child.stdout.close()


class ParallelismCase(unittest.TestCase):
    """Cargo gets cargo's defaults only up to the measured 8 jobs and threads (#157)."""

    def test_more_cores_than_measured_are_capped(self):
        self.assertEqual(cargo_parallelism(16), 8)

    def test_fewer_cores_than_measured_use_them_all(self):
        self.assertEqual(cargo_parallelism(4), 4)

    def test_the_cap_is_the_measured_eight(self):
        # 8: the jobs of the cold build measured at 4,979 MB (docs/DEVELOPMENT.md table).
        self.assertEqual(GATE_MEASURED_PARALLELISM, 8)
        self.assertEqual(cargo_parallelism(8), 8)
        self.assertEqual(cargo_parallelism(1), 1)

    def test_the_environment_overrides_a_callers_setting(self):
        env = gate_environment({"CARGO_BUILD_JOBS": "1", "HOME": "/h"}, 16)
        self.assertEqual((env["CARGO_BUILD_JOBS"], env["RUST_TEST_THREADS"]), ("8", "8"))
        self.assertEqual(env["HOME"], "/h")

    def test_the_commands_never_see_the_receipt_a_caller_asked_for(self):
        env = gate_environment({RECEIPT_ENV: "/elsewhere", "HOME": "/h"}, 16)
        self.assertNotIn(RECEIPT_ENV, env)
        self.assertEqual(env["HOME"], "/h")


class ReceiptDirCase(unittest.TestCase):
    """Where `main` writes the receipt: the caller's directory, else one named for the run."""

    def test_the_directory_a_caller_names(self):
        root = Path("/repo")
        self.assertEqual(receipt_dir_for(root, False, {RECEIPT_ENV: "/abs/run"}), Path("/abs/run"))
        self.assertEqual(receipt_dir_for(root, True, {RECEIPT_ENV: "build/gate/mine"}),
                         root / "build" / "gate" / "mine")

    def test_unasked_it_is_named_for_the_stamp_the_candidate_and_the_tier(self):
        with tempfile.TemporaryDirectory() as tmp:
            for fast, suffix in ((False, ""), (True, "-fast")):
                name = receipt_dir_for(Path(tmp), fast, {RECEIPT_ENV: ""}).relative_to(tmp)
                self.assertRegex(str(name), rf"^build/gate/\d{{8}}T\d{{6}}Z-nogit{suffix}$")


class NotARepositoryCase(unittest.TestCase):
    """A root git cannot describe still gets a receipt, saying why it could not."""

    def test_receipt_records_that_git_could_not_describe_the_tree(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            info = git_info(root)
            self.assertIsNone(info["candidate_sha"])
            self.assertIsNone(info["dirty"])
            self.assertEqual(info["dirty_paths"], [])
            self.assertIn("git_error", info)


if __name__ == "__main__":
    unittest.main()
