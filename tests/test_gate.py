"""Gate documentation agreement, compatibility launcher CLI, cold-bootstrap
missing-toolchain exit 126, and black-box end-to-end controls via `tools/gate.py`.

All command execution, preflight probes, lock admission, environment shaping,
signals, Git identity and receipt publication live in `psiv-gate` (`rust/psiv-gate/`).
Hosted Python checks need only Python, git and `PSIV_GATE_BINARY` (no Cargo).
"""
from __future__ import annotations

import fcntl
import json
import os
import select
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

from tests import scratch_git
from tools.gate import EXIT_UNEQUIPPED
from tools.gate_binary import GATE_BINARY_ENV, gate_binary
from tools.heavy_lock import (HEAVY_LOCK_ENV, HELD_CLASS_ENV, HELD_ENV, HELD_SLOTS_ENV,
                              PRIORITY_ENV, RUNNER_WAIT_ENV, gate_lock_path, heavy_lock_path,
                              hold_heavy_lock)

REPO_ROOT = Path(__file__).resolve().parents[1]
GATE_SCRIPT = REPO_ROOT / "tools" / "gate.py"
GATE_BINARY_MODULE = REPO_ROOT / "tools" / "gate_binary.py"
DEVELOPMENT = REPO_ROOT / "docs" / "DEVELOPMENT.md"

_INVENTORY = json.loads((REPO_ROOT / "rust" / "psiv-gate" / "commands.json").read_text())
GATE_COMMANDS = [_INVENTORY["commands"][key] for key in _INVENTORY["full"]]
FAST_COMMANDS = [_INVENTORY["commands"][key] for key in _INVENTORY["fast"]]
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

MMAP_CHILD = """
import mmap, sys, time
handle = open(sys.argv[1], "r+b")
mapping = mmap.mmap(handle.fileno(), 0)
print("mapped", flush=True)
time.sleep(60)
"""

STRIPPED_ENV_KEYS = (
    HEAVY_LOCK_ENV, HELD_ENV, HELD_CLASS_ENV, HELD_SLOTS_ENV, PRIORITY_ENV,
    RUNNER_WAIT_ENV, "PSIV_GATE_RECEIPT", "PSIV_GODOT_SLOTS", "PSIV_LOCK_UNITS",
    GATE_BINARY_ENV,
)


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


def clean_gate_env(**overrides):
    env = {k: v for k, v in os.environ.items() if k not in STRIPPED_ENV_KEYS}
    env[GATE_BINARY_ENV] = os.fspath(gate_binary())
    env.update(overrides)
    return env


def make_throwaway_launcher_tree(base: Path, *, with_manifest: bool = True) -> Path:
    root = base / "worktree"
    (root / "tools").mkdir(parents=True, exist_ok=True)
    shutil.copy2(GATE_SCRIPT, root / "tools" / "gate.py")
    shutil.copy2(GATE_BINARY_MODULE, root / "tools" / "gate_binary.py")
    if with_manifest:
        (root / "rust" / "psiv-gate" / "src").mkdir(parents=True, exist_ok=True)
        (root / "rust" / "Cargo.toml").write_text('[workspace]\nmembers = ["psiv-gate"]\n')
        (root / "rust" / "Cargo.lock").write_text("# fake lock\n")
        (root / "rust" / "psiv-gate" / "Cargo.toml").write_text(
            '[package]\nname = "psiv-gate"\nversion = "0.1.0"\n'
        )
        (root / "rust" / "psiv-gate" / "src" / "main.rs").write_text("fn main() {}\n")
    return root


class DocAgreementCase(unittest.TestCase):
    """`docs/DEVELOPMENT.md`, `commands.json`, and `tools/gate.py --list` agree."""

    def _gate_list(self, *args):
        completed = subprocess.run(
            [sys.executable, str(GATE_SCRIPT), *args],
            cwd=REPO_ROOT, env=clean_gate_env(PATH=""),
            capture_output=True, text=True, timeout=15,
        )
        self.assertEqual(completed.returncode, 0, completed.stderr)
        return completed.stdout.splitlines()

    def test_gate_commands_are_the_run_checks_block(self):
        block = run_checks_blocks(DEVELOPMENT.read_text())[0]
        for command in GATE_COMMANDS:
            self.assertIn(command, block)
        self.assertEqual(block, GATE_COMMANDS)
        self.assertEqual(self._gate_list("--list"), GATE_COMMANDS)

    def test_the_full_gate_certifies_and_the_fast_tier_does_not(self):
        # #269: a pair drifted for three days because no merge ran certify.
        self.assertEqual(CERTIFY_COMMAND,
                         "PSIV_GODOT_SLOTS=4 nix develop --command python3 tools/certify.py --jobs 4")
        self.assertNotIn(CERTIFY_COMMAND, FAST_COMMANDS)

    def test_fast_commands_are_the_second_run_checks_block(self):
        blocks = run_checks_blocks(DEVELOPMENT.read_text())
        self.assertGreaterEqual(len(blocks), 2, "no fast-tier block under `## Run checks`")
        self.assertEqual(blocks[1], FAST_COMMANDS)
        self.assertEqual(self._gate_list("--fast", "--list"), FAST_COMMANDS)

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


class LauncherCliCase(unittest.TestCase):
    """`--list`, `--help`, and unknown flags delegate cleanly without side effects."""

    def test_list_works_on_a_cold_checkout_without_a_runner_or_compiler(self):
        for args, expected in ((["--list"], GATE_COMMANDS),
                               (["--wait", "--list", "--fast"], FAST_COMMANDS)):
            with self.subTest(args=args), tempfile.TemporaryDirectory() as tmp:
                root = make_throwaway_launcher_tree(Path(tmp))
                inventory = Path("rust/psiv-gate/commands.json")
                shutil.copy2(REPO_ROOT / inventory, root / inventory)
                result = subprocess.run(
                    [sys.executable, str(root / "tools/gate.py"), *args],
                    cwd=tmp, env={"PATH": ""}, capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout.splitlines(), expected)
                self.assertFalse((root / "rust/target").exists())
                self.assertFalse((root / "build").exists())

    def test_cold_cli_matches_packaged_cli_without_invoking_cargo(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_throwaway_launcher_tree(Path(tmp))
            cargo = root / "cargo"
            cargo.write_text("#!/bin/sh\n>called\nexit 1\n")
            cargo.chmod(0o755)
            for args in (["--help"], ["--fast", "-h"], ["--bogus"],
                         ["--list", "--bogus"], ["--bogus", "-h"], ["-h", "--bogus"]):
                with self.subTest(args=args):
                    def run(env):
                        r = subprocess.run(
                            [sys.executable, str(root / "tools/gate.py"), *args], cwd=root,
                            env=env, capture_output=True, text=True, timeout=15,
                        )
                        return r.returncode, r.stdout, r.stderr

                    self.assertEqual(run({"PATH": str(root)}), run(clean_gate_env(PATH="")))
                    self.assertFalse((root / "called").exists())
                    self.assertFalse((root / "rust/target").exists())
                    self.assertFalse((root / "build").exists())

    def test_list_help_and_unknown_args_have_no_side_effects(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            env = clean_gate_env(PATH="")
            for args, expected in ((["--list"], GATE_COMMANDS), (["--fast", "--list"], FAST_COMMANDS)):
                with self.subTest(args=args):
                    res = subprocess.run([sys.executable, str(GATE_SCRIPT), *args],
                                         cwd=root, env=env, capture_output=True, text=True, timeout=15)
                    self.assertEqual(res.returncode, 0, res.stderr)
                    self.assertEqual(res.stdout.splitlines(), expected)
                    self.assertFalse((root / "build").exists())

            for flag in ("--help", "-h"):
                with self.subTest(flag=flag):
                    res = subprocess.run([sys.executable, str(GATE_SCRIPT), flag],
                                         cwd=root, env=env, capture_output=True, text=True, timeout=15)
                    self.assertEqual(res.returncode, 0, res.stderr)
                    self.assertIn("psiv-gate gate", res.stdout)
                    self.assertFalse((root / "build").exists())

            bad = subprocess.run([sys.executable, str(GATE_SCRIPT), "--bogus"],
                                 cwd=root, env=env, capture_output=True, text=True, timeout=15)
            self.assertEqual(bad.returncode, 2, bad.stdout + bad.stderr)
            self.assertIn("unknown argument --bogus", bad.stderr)
            self.assertFalse((root / "build").exists())


class LauncherToolchainCase(unittest.TestCase):
    """Missing toolchain exits 126 both via prebuilt binary and on cold bootstrap."""

    def test_broken_compiler_on_cold_checkout_exits_126(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = make_throwaway_launcher_tree(Path(tmp))
            for tool, body in (("cargo", '[ "$1" = "--version" ] || exit 101'), ("rustc", "exit 1")):
                path = root / tool
                path.write_text(f"#!/bin/sh\n{body}\n")
                path.chmod(0o755)
            result = subprocess.run(
                [sys.executable, str(root / "tools/gate.py"), "--fast"],
                cwd=root, env={"PATH": str(root)}, capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(result.returncode, 126, result.stderr)
            self.assertIn("nothing was run: no rustc", result.stderr)
            self.assertFalse((root / "build").exists())

    def test_prebuilt_binary_missing_toolchain_exits_126_without_side_effects(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            res = subprocess.run(
                [sys.executable, str(GATE_SCRIPT), "--wait"],
                cwd=root, env=clean_gate_env(PATH=""),
                capture_output=True, text=True, timeout=15,
            )
            self.assertEqual(res.returncode, EXIT_UNEQUIPPED, res.stderr)
            self.assertEqual(res.returncode, 126)
            for words in ("nothing was run", "python3", "cargo", "nix develop", "Current environment"):
                self.assertIn(words, res.stderr)
            self.assertFalse((root / "build").exists())

    def test_prebuilt_import_probe_distinguishes_broken_packages_and_submodules(self):
        # A missing Cargo stops even the healthy control before admission.
        for image, numpy, missing in (
            ("", "", ()),
            ("raise ImportError('no _imaging')", "", ("Pillow",)),
            ("", "raise RuntimeError('wrong abi')", ("NumPy",)),
            ("raise ImportError", "raise RuntimeError", ("Pillow", "NumPy")),
        ):
            with self.subTest(missing=missing), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp).resolve()
                for module, content in (("PIL.__init__", ""), ("PIL.Image", image), ("numpy", numpy)):
                    path = root.joinpath(*module.split(".")).with_suffix(".py")
                    path.parent.mkdir(exist_ok=True)
                    path.write_text(content)
                bin_dir = root / "bin"
                bin_dir.mkdir()
                (bin_dir / "python3").symlink_to(sys.executable)
                result = subprocess.run(
                    [sys.executable, str(GATE_SCRIPT), "--wait"],
                    cwd=root, env=clean_gate_env(PATH=str(bin_dir), PYTHONPATH=""),
                    capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(result.returncode, EXIT_UNEQUIPPED, result.stderr)
                expected = ", ".join((*missing, "cargo", "rustfmt", "clippy"))
                self.assertIn(f"nothing was run: no {expected} (", result.stderr)
                self.assertFalse((root / "build").exists())

    def test_cold_bootstrap_missing_or_broken_cargo_exits_126_without_side_effects(self):
        cases = [
            ("absent", None, None),
            ("rustup_shim_no_toolchain",
             b"#!/bin/sh\necho 'error: toolchain is not installed' >&2\nexit 1\n", 0o755),
            ("missing_interpreter", b"#!/no/such/interpreter\n", 0o755),
            ("bad_elf", b"\x7fELF\x02\x01\x01garbage", 0o755),
            ("non_executable", b"#!/bin/sh\nexit 0\n", 0o644),
        ]
        for label, cargo_bytes, mode in cases:
            with self.subTest(case=label), tempfile.TemporaryDirectory() as tmp:
                base = Path(tmp).resolve()
                root = make_throwaway_launcher_tree(base)
                bin_dir = base / "bin"
                bin_dir.mkdir()
                if cargo_bytes is not None:
                    cargo = bin_dir / "cargo"
                    cargo.write_bytes(cargo_bytes)
                    cargo.chmod(mode)
                env = {k: v for k, v in os.environ.items() if k not in STRIPPED_ENV_KEYS}
                env["PATH"] = str(bin_dir) if cargo_bytes is not None else ""
                res = subprocess.run(
                    [sys.executable, str(root / "tools" / "gate.py"), "--wait"],
                    cwd=root, env=env, capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(res.returncode, EXIT_UNEQUIPPED, f"{label}: {res.stderr}")
                for words in ("nothing was run", "no cargo", "nix develop", "Current environment"):
                    self.assertIn(words, res.stderr)
                self.assertFalse((root / "build").exists())
                self.assertFalse((root / "rust" / "target").exists())

    def test_invalid_override_exits_1_and_never_falls_back_to_cargo(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = make_throwaway_launcher_tree(base)
            bin_dir = base / "bin"
            bin_dir.mkdir()
            sentinel = base / "cargo-ran"
            cargo = bin_dir / "cargo"
            cargo.write_text(f"#!{sys.executable}\nfrom pathlib import Path\n"
                             f"Path({str(sentinel)!r}).touch()\n")
            cargo.chmod(0o755)
            non_exec = base / "not-exec"
            non_exec.write_text("hi\n")
            non_exec.chmod(0o644)
            for value in ("", str(base / "absent"), str(non_exec)):
                with self.subTest(value=value):
                    env = {k: v for k, v in os.environ.items() if k not in STRIPPED_ENV_KEYS}
                    env["PATH"] = str(bin_dir)
                    env[GATE_BINARY_ENV] = value
                    res = subprocess.run(
                        [sys.executable, str(root / "tools" / "gate.py"), "--fast"],
                        cwd=root, env=env, capture_output=True, text=True, timeout=15,
                    )
                    self.assertEqual(res.returncode, 1, res.stderr)
                    self.assertFalse(sentinel.exists())
                    self.assertFalse((root / "build").exists())


class GateEndToEndCase(unittest.TestCase):
    """Black-box controls through `python3 tools/gate.py` -> `psiv-gate gate`."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name).resolve()
        self.head_sha = self.init_repo()
        self.bin = self.root / "fake-bin"
        self.bin.mkdir()
        self._install_standins()

    def git(self, *args):
        completed = subprocess.run(["git", *args], cwd=self.root, check=True,
                                   stdout=subprocess.PIPE, text=True)
        return completed.stdout.strip()

    def init_repo(self):
        scratch_git.init(self.root)
        self.git("config", "user.email", "gate@example.invalid")
        self.git("config", "user.name", "gate test")
        self.git("config", "commit.gpgsign", "false")
        (self.root / ".gitignore").write_text("build/\nfake-bin/\n")
        (self.root / "README.md").write_text("# throwaway repo\n")
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "init")
        return self.git("rev-parse", "HEAD")

    def _write_bin(self, name, body):
        path = self.bin / name
        path.write_text(f"#!{sys.executable}\n" + body)
        path.chmod(0o755)
        return path

    def _install_standins(self):
        self._write_bin("python3", """
import sys
if len(sys.argv) > 1 and sys.argv[1] == "-c":
    raise SystemExit(0)
print("Ran 1 test in 0.000s", file=sys.stderr)
print("OK", file=sys.stderr)
""")
        self._write_bin("cargo", """
import fcntl, json, os, sys
from pathlib import Path
if "--version" in sys.argv:
    raise SystemExit(0)
assert "PROJ_WAIT_DIR" not in os.environ
assert "PSIV_GATE_RECEIPT" not in os.environ
for lock in ("build/gate/.lock", os.environ["PSIV_HEAVY_LOCK_HELD"]):
    with open(lock, "a") as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            continue
        raise AssertionError(f"lane ran without exclusive lock {lock}")
record = {
    "sub": sys.argv[1],
    "jobs": os.environ["CARGO_BUILD_JOBS"],
    "threads": os.environ["RUST_TEST_THREADS"],
    "held": os.environ["PSIV_HEAVY_LOCK_HELD"],
    "class": os.environ["PSIV_HEAVY_LOCK_CLASS"],
    "slots": os.environ["PSIV_HEAVY_LOCK_SLOTS"],
    "binary": os.environ["PSIV_GATE_BINARY"],
}
with open("build/lane-env.jsonl", "a") as out:
    out.write(json.dumps(record) + "\\n")
if sys.argv[1] == os.environ.get("FAIL_SUB"):
    raise SystemExit(4)
""")
        self._write_bin("nix", "raise SystemExit(0)\n")

    def gate_env(self, **overrides):
        env = clean_gate_env(
            PATH=f"{self.bin}:{os.environ.get('PATH', '')}",
            CARGO_BUILD_JOBS="1",
            PROJ_WAIT_DIR=str(self.root / "waits"),
            PSIV_GATE_RECEIPT="build/mine",
        )
        env.update(overrides)
        return env

    @staticmethod
    def stop(child):
        if child.poll() is None:
            child.terminate()
        try:
            child.wait(timeout=15)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(timeout=15)
        for stream in (child.stdin, child.stdout, child.stderr):
            if stream is not None:
                stream.close()

    def test_full_and_fast_runs_hold_both_locks_export_markers_and_write_receipts(self):
        expected_bin = str(gate_binary().resolve())
        expected_heavy = str(heavy_lock_path(self.root).resolve())
        for args, tier in (([], "full"), (["--fast"], "fast")):
            with self.subTest(tier=tier):
                receipt_rel = f"build/receipt-{tier}"
                env_log = self.root / "build" / "lane-env.jsonl"
                env_log.unlink(missing_ok=True)
                res = subprocess.run(
                    [sys.executable, str(GATE_SCRIPT), *args],
                    cwd=self.root, env=self.gate_env(PSIV_GATE_RECEIPT=receipt_rel),
                    capture_output=True, text=True, timeout=30,
                )
                self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
                receipt = json.loads((self.root / receipt_rel / "receipt.json").read_text())
                self.assertEqual(receipt["tier"], tier)
                self.assertEqual(receipt["exit_code"], 0)
                self.assertEqual(receipt["candidate_sha"], self.head_sha)
                self.assertFalse(receipt["dirty"])
                self.assertEqual(receipt["heavy_lock_class"], "exclusive")
                self.assertEqual(receipt["cargo_build_jobs"], min(receipt["cpu_count"], 8))
                records = [json.loads(line) for line in env_log.read_text().splitlines()]
                self.assertTrue(records)
                for rec in records:
                    self.assertEqual(rec["held"], expected_heavy)
                    self.assertEqual(rec["class"], "exclusive")
                    self.assertEqual(rec["binary"], expected_bin)
                    self.assertEqual(rec["jobs"], str(receipt["cargo_build_jobs"]))
                    self.assertEqual(rec["threads"], str(receipt["rust_test_threads"]))
                    self.assertGreaterEqual(int(rec["slots"]), 1)
                for path in (gate_lock_path(self.root), heavy_lock_path(self.root)):
                    with path.open("a") as lock:
                        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)

        failed = subprocess.run(
            [sys.executable, str(GATE_SCRIPT), "--fast"],
            cwd=self.root, env=self.gate_env(PSIV_GATE_RECEIPT="build/failed", FAIL_SUB="fmt"),
            capture_output=True, text=True, timeout=30,
        )
        self.assertEqual(failed.returncode, 1, failed.stdout + failed.stderr)
        self.assertEqual(json.loads((self.root / "build/failed/receipt.json").read_text())["exit_code"], 1)

    def test_busy_gate_lock_refuses_without_wait_and_proceeds_with_wait(self):
        lock_file = gate_lock_path(self.root)
        lock_file.parent.mkdir(parents=True, exist_ok=True)
        holder = subprocess.Popen([sys.executable, "-c", HEAVY_HOLDER, str(lock_file)],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.addCleanup(self.stop, holder)
        self.assertEqual(holder.stdout.readline().strip(), "held")

        refused = subprocess.run(
            [sys.executable, str(GATE_SCRIPT), "--fast"],
            cwd=self.root, env=self.gate_env(PSIV_GATE_RECEIPT="build/refused"),
            capture_output=True, text=True, timeout=15,
        )
        self.assertEqual(refused.returncode, 2, refused.stdout + refused.stderr)
        self.assertIn(f"pid {holder.pid}", refused.stderr)
        self.assertFalse((self.root / "build/refused").exists())

        waits = self.root / "waits"
        waits.mkdir()
        waiting = subprocess.Popen(
            [sys.executable, str(GATE_SCRIPT), "--fast", "--wait"],
            cwd=self.root, env=self.gate_env(PSIV_GATE_RECEIPT="build/waited",
                                             PROJ_WAIT_DIR=str(waits)),
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        self.addCleanup(self.stop, waiting)
        self.assertTrue(select.select([waiting.stdout], [], [], 15)[0], "no wait notice")
        line = waiting.stdout.readline()
        self.assertIn("gate: waiting for ", line)
        self.assertEqual(len(list(waits.iterdir())), 1)
        holder.stdin.close()
        out, err = waiting.communicate(timeout=30)
        self.assertEqual(waiting.returncode, 0, line + out + err)
        self.assertTrue((self.root / "build/waited/receipt.json").is_file())
        self.assertEqual(list(waits.iterdir()), [])

    def test_marker_controls_refuse_invalid_nesting_and_accept_exclusive_ancestor(self):
        heavy = heavy_lock_path(self.root)
        heavy.parent.mkdir(parents=True, exist_ok=True)
        canonical_heavy = str(heavy.parent.resolve() / heavy.name)

        # 1. Nested under build-class marker refuses (exit 2).
        build_nested = subprocess.run(
            [sys.executable, str(GATE_SCRIPT), "--fast"],
            cwd=self.root, env=self.gate_env(
                PSIV_GATE_RECEIPT="build/nested-build",
                **{HELD_ENV: canonical_heavy, HELD_CLASS_ENV: "build"},
            ),
            capture_output=True, text=True, timeout=15,
        )
        self.assertEqual(build_nested.returncode, 2, build_nested.stdout + build_nested.stderr)
        self.assertIn("an exclusive run was started under a build-class holder", build_nested.stderr)
        self.assertFalse((self.root / "build/nested-build").exists())

        # 2. Forged exclusive marker without an ancestor lock refuses (exit 2) and does not create heavy lock.
        forged = subprocess.run(
            [sys.executable, str(GATE_SCRIPT), "--fast"],
            cwd=self.root, env=self.gate_env(
                PSIV_GATE_RECEIPT="build/forged",
                **{HELD_ENV: canonical_heavy, HELD_CLASS_ENV: "exclusive"},
            ),
            capture_output=True, text=True, timeout=15,
        )
        self.assertEqual(forged.returncode, 2, forged.stdout + forged.stderr)
        self.assertIn("without an exclusive ancestor lock", forged.stderr)
        self.assertFalse(heavy.exists())
        self.assertFalse((self.root / "build/forged").exists())

        # 3. Raw unmarked parent holding heavy lock refuses (exit 2).
        with heavy.open("a") as held:
            fcntl.flock(held, fcntl.LOCK_EX)
            raw = subprocess.run(
                [sys.executable, str(GATE_SCRIPT), "--fast", "--wait"],
                cwd=self.root, env=self.gate_env(PSIV_GATE_RECEIPT="build/raw"),
                capture_output=True, text=True, timeout=15,
            )
        self.assertEqual(raw.returncode, 2, raw.stdout + raw.stderr)
        self.assertIn(str(os.getpid()), raw.stderr)
        self.assertFalse((self.root / "build/raw").exists())

        # 4. Real exclusive ancestor via hold_heavy_lock succeeds and keeps parent lock held.
        child_env = self.gate_env(PSIV_GATE_RECEIPT="build/nested-ok")
        with hold_heavy_lock(heavy, environ=child_env):
            ok = subprocess.run(
                [sys.executable, str(GATE_SCRIPT), "--fast", "--wait"],
                cwd=self.root, env=child_env,
                capture_output=True, text=True, timeout=30,
            )
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            self.assertTrue((self.root / "build/nested-ok/receipt.json").is_file())
            with heavy.open("a") as probe, self.assertRaises(BlockingIOError):
                fcntl.flock(probe, fcntl.LOCK_SH | fcntl.LOCK_NB)
            with gate_lock_path(self.root).open("a") as probe:
                fcntl.flock(probe, fcntl.LOCK_EX | fcntl.LOCK_NB)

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
        res = subprocess.run(
            [sys.executable, str(GATE_SCRIPT), "--fast"],
            cwd=self.root, env=self.gate_env(PSIV_GATE_RECEIPT="build/mmapped"),
            capture_output=True, text=True, timeout=30,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        self.assertTrue((self.root / "build/mmapped/receipt.json").is_file())


if __name__ == "__main__":
    unittest.main()
