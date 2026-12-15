"""Run roots: cross-boundary `tools/godot.py` -> `psiv-native-verify` contract,
CLI lifecycle, launcher census, and real-Godot library mapping.

    PYTHONPATH=. python3 -m unittest tests.test_run_root -v

Run-root layout, snapshot isolation, pack pinning, hardlink fallback, `prepare`,
refusals, rollback, and symlink-safe cleanup are owned and unit-tested in Rust
(`rust/psiv-native-verify/tests/run_root.rs`, `run_root_safety.rs`, and
`run_root_bridge.rs`). This module holds the Python-to-Rust boundary contract,
the `tools/godot.py` CLI and retirement checks, the whole-repo launcher census
(every Godot command line comes from `godot_command` in `tools/godot.py`), and
the real-Godot `/proc/<pid>/maps` verification.
"""
import ast
import contextlib
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from pathlib import Path
from unittest import mock

from tools import godot, native_verifier
from tools.repo_files import repo_files

ROOT = Path(__file__).resolve().parents[1]


def write_fake_verifier(directory: Path, log: Path, responses: dict | None = None,
                        *, exit_code: int = 0, raw_stdout: str | None = None) -> Path:
    """An executable fake `psiv-native-verify` that logs each JSON request and
    returns deterministic JSON answers (no Cargo, no host build)."""
    script = directory / "fake-psiv-native-verify"
    body = textwrap.dedent(f"""\
        #!{sys.executable}
        import json, sys
        from pathlib import Path

        request = json.load(sys.stdin)
        log = Path({str(log)!r})
        with log.open("a", encoding="utf-8") as handle:
            handle.write(json.dumps(request, sort_keys=True) + "\\n")
        raw = {raw_stdout!r}
        if raw is not None:
            sys.stdout.write(raw)
            sys.exit({exit_code})
        responses = {responses!r}
        op = request.get("operation")
        if responses is not None and op in responses:
            code, payload = responses[op]
            print(json.dumps(payload))
            sys.exit(code)
        if op == "run-root-create":
            root = Path(request["root"])
            projects = [str(root / ("godot" if i == 0 else f"godot-{{i}}"))
                        for i in range(request.get("projects", 1))]
            profile = request.get("profile", "debug")
            library = str(root / "rust" / "target" / profile / "libpsiv_godot.so")
            pack = str(root / "runtime-pack") if request.get("pack") else None
            print(json.dumps({{
                "created_s": 0.01,
                "library": library,
                "library_copy": "copy",
                "library_sha256": "a" * 64,
                "library_source": request.get("library") or library,
                "pack": pack,
                "pack_copy": "link" if pack else None,
                "pack_sha256": "b" * 64 if pack else None,
                "pack_target": request.get("pack"),
                "profile": profile,
                "projects": projects,
                "root": str(root),
            }}))
            sys.exit(0)
        if op == "run-root-remove":
            print(json.dumps({{"removed": True}}))
            sys.exit(0)
        if op == "run-root-prepare":
            print(json.dumps({{"wrote": True}}))
            sys.exit(0)
        if op == "run-root-prepared":
            print(json.dumps({{"prepared": True}}))
            sys.exit(0)
        if op == "run-root-snapshot-file":
            print(json.dumps({{"method": "copy"}}))
            sys.exit(0)
        if op == "run-root-snapshot-tree":
            print(json.dumps({{"method": "hardlink"}}))
            sys.exit(0)
        print(json.dumps({{"error": f"unexpected operation {{op!r}}"}}))
        sys.exit(1)
    """)
    script.write_text(body, encoding="utf-8")
    script.chmod(0o755)
    return script


class BridgeBoundary(unittest.TestCase):
    """Black-box contract across the `tools/godot.py` -> `psiv-native-verify` boundary."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="run-root-bridge-")
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.log = self.dir / "requests.jsonl"

    def logged_requests(self) -> list[dict]:
        if not self.log.is_file():
            return []
        return [json.loads(line) for line in self.log.read_text(encoding="utf-8").splitlines()]

    def test_python_api_delegates_prepare_snapshot_create_release_and_remove_to_rust(self):
        fake = write_fake_verifier(self.dir, self.log)
        run_dir = self.dir / "run"
        source = self.dir / "checkout"
        lib = self.dir / "named.so"
        pack = self.dir / "pack"
        with mock.patch.dict(os.environ, {"PSIV_NATIVE_VERIFY_BINARY": str(fake)}), \
                mock.patch("tools.rust_helper._cargo_build",
                           side_effect=AssertionError("unreserved cargo")):
            self.assertTrue(godot.prepared(source / "godot"))
            self.assertTrue(godot.prepare(source / "godot"))
            self.assertEqual(godot.snapshot_file(lib, self.dir / "copy.so"), "copy")
            self.assertEqual(godot.snapshot_tree(pack, self.dir / "pack-copy"), "hardlink")
            made = godot.create_run_root(
                run_dir, profile="release", projects=2, library=lib, pack=pack, source=source)
            self.assertEqual(made.root, run_dir)
            self.assertEqual(made.project, run_dir / "godot")
            self.assertEqual(made.projects, (run_dir / "godot", run_dir / "godot-1"))
            self.assertEqual(made.library, run_dir / "rust/target/release/libpsiv_godot.so")
            self.assertEqual(made.library_sha256, "a" * 64)
            self.assertEqual(made.pack, run_dir / "runtime-pack")
            made.release()
            godot.remove_run_root(run_dir)
        self.assertEqual(self.logged_requests(), [
            {"operation": "run-root-prepared", "project": str(source / "godot")},
            {"operation": "run-root-prepare", "project": str(source / "godot")},
            {"operation": "run-root-snapshot-file", "source": str(lib),
             "target": str(self.dir / "copy.so")},
            {"operation": "run-root-snapshot-tree", "source": str(pack),
             "target": str(self.dir / "pack-copy")},
            {"library": str(lib), "operation": "run-root-create", "pack": str(pack),
             "profile": "release", "projects": 2, "root": str(run_dir), "source": str(source)},
            {"keep_record": True, "operation": "run-root-remove", "root": str(run_dir)},
            {"keep_record": False, "operation": "run-root-remove", "root": str(run_dir)},
        ])

    def test_library_calls_fail_closed_when_helper_missing_or_stale_without_cargo(self):
        with mock.patch.object(native_verifier.rust_helper, "resolve", return_value=None), \
                mock.patch("tools.rust_helper._cargo_build",
                           side_effect=AssertionError("library call must never build")), \
                mock.patch("tools.heavy_lock.hold_heavy_lock",
                           side_effect=AssertionError("library call must never lock")):
            for call in (
                lambda: godot.prepared(self.dir / "godot"),
                lambda: godot.prepare(self.dir / "godot"),
                lambda: godot.snapshot_file(self.dir / "a", self.dir / "b"),
                lambda: godot.snapshot_tree(self.dir / "a", self.dir / "b"),
                lambda: godot.create_run_root(self.dir / "run", source=self.dir),
                lambda: godot.remove_run_root(self.dir / "run"),
            ):
                with self.assertRaisesRegex(godot.GodotError, "missing or stale"):
                    call()

    def test_error_and_malformed_helper_responses_raise_godot_error(self):
        err_fake = write_fake_verifier(
            self.dir, self.log,
            responses={"run-root-remove": (1, {"error": "not a run root"})})
        with mock.patch.dict(os.environ, {"PSIV_NATIVE_VERIFY_BINARY": str(err_fake)}):
            with self.assertRaisesRegex(godot.GodotError, "not a run root"):
                godot.remove_run_root(self.dir / "foreign")
            with self.assertRaises(godot.GodotError):
                godot.create_run_root(self.dir / "run", projects=True)
            with self.assertRaises(godot.GodotError):
                godot.remove_run_root(self.dir / "run", keep_record="yes")

        bad_fake = write_fake_verifier(
            self.dir, self.log,
            responses={
                "run-root-prepared": (0, {"prepared": "yes"}),
                "run-root-prepare": (0, {"wrote": 1}),
                "run-root-snapshot-file": (0, {"method": "hardlink"}),
                "run-root-snapshot-tree": (0, {"method": "reflink"}),
                "run-root-create": (0, {"root": str(self.dir), "projects": []}),
                "run-root-remove": (0, {"removed": False}),
            })
        with mock.patch.dict(os.environ, {"PSIV_NATIVE_VERIFY_BINARY": str(bad_fake)}):
            for call in (
                lambda: godot.prepared(self.dir / "godot"),
                lambda: godot.prepare(self.dir / "godot"),
                lambda: godot.snapshot_file(self.dir / "a", self.dir / "b"),
                lambda: godot.snapshot_tree(self.dir / "a", self.dir / "b"),
                lambda: godot.create_run_root(self.dir / "run", source=self.dir),
                lambda: godot.remove_run_root(self.dir / "run"),
            ):
                with self.assertRaises(godot.GodotError):
                    call()

        non_json = write_fake_verifier(self.dir, self.log, raw_stdout="not json\n")
        with mock.patch.dict(os.environ, {"PSIV_NATIVE_VERIFY_BINARY": str(non_json)}):
            with self.assertRaises(godot.GodotError):
                godot.prepare(self.dir / "godot")

    def test_cli_prepare_and_run_provision_without_unreserved_cargo_in_narrow_lock(self):
        stub = self.dir / "godot-stub"
        stub.write_text(
            f'#!/bin/sh\n[ "$1" = "--version" ] && echo "{godot.required_version()}.stable.official.test"\nexit 0\n',
            encoding="utf-8")
        stub.chmod(0o755)
        fake = write_fake_verifier(self.dir, self.log)
        existing = self.dir / "existing-run"
        existing.mkdir()

        # With packaged override: CLI prepare and run (--replace + one-shot removal)
        # cross the verifier boundary with zero Cargo or lock calls.
        with mock.patch.dict(os.environ, {"PSIV_GODOT": str(stub),
                                          "PSIV_NATIVE_VERIFY_BINARY": str(fake)}), \
                mock.patch("tools.rust_helper._cargo_build",
                           side_effect=AssertionError("unexpected cargo")), \
                mock.patch("tools.heavy_lock.hold_heavy_lock",
                           side_effect=AssertionError("unexpected lock")), \
                contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(godot.main(["prepare"]), 0)
            self.assertEqual(
                godot.main(["run", "--dir", str(existing), "--replace", "--", "--headless"]), 0)
        self.assertEqual([item["operation"] for item in self.logged_requests()], [
            "run-root-prepare",
            "run-root-remove",
            "run-root-create",
            "run-root-remove",
        ])

        # Under a narrow holder that refuses a build reservation: CLI refuses cleanly
        # with exit 1 and runs no Cargo.
        env_without_override = {k: v for k, v in os.environ.items()
                                if k != "PSIV_NATIVE_VERIFY_BINARY"}
        env_without_override["PSIV_GODOT"] = str(stub)
        with mock.patch.dict(os.environ, env_without_override, clear=True), \
                mock.patch.object(native_verifier.rust_helper, "resolve", return_value=None), \
                mock.patch("tools.heavy_lock.heavy_lock_path", return_value=self.dir / "lock"), \
                mock.patch("tools.heavy_lock.hold_heavy_lock", side_effect=SystemExit(2)) as hold, \
                mock.patch("tools.rust_helper._cargo_build",
                           side_effect=AssertionError("unreserved cargo")), \
                contextlib.redirect_stderr(io.StringIO()) as err:
            self.assertEqual(godot.main(["run", "--dir", str(self.dir / "blocked")]), 1)
        self.assertIn("missing or stale", err.getvalue())
        self.assertEqual(hold.call_args.kwargs["lock_class"], "build")

    def test_godot_module_retires_python_snapshot_and_untrusted_deletion_paths(self):
        """Durable retirement check: `tools/godot.py` no longer carries Python
        FICLONE, copytree/rmtree, recursive chmod, or direct repo_files walks."""
        tree = ast.parse((ROOT / "tools/godot.py").read_text(encoding="utf-8"))
        imported = set()
        attrs = set()
        names = set()
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                imported.update(alias.name for alias in node.names)
            elif isinstance(node, ast.ImportFrom) and node.module:
                imported.add(node.module)
                imported.update(alias.name for alias in node.names)
            elif isinstance(node, ast.Attribute):
                attrs.add(node.attr)
            elif isinstance(node, ast.Name):
                names.add(node.id)
        for retired_import in ("fcntl", "hashlib", "stat", "repo_files", "tools.repo_files"):
            self.assertNotIn(retired_import, imported)
        for retired_call in ("rmtree", "copytree", "copyfileobj", "walk", "chmod", "unlink",
                             "symlink_to", "ioctl"):
            self.assertNotIn(retired_call, attrs)
        self.assertNotIn("FICLONE", names)


class CLI(unittest.TestCase):
    """Black-box subprocess CLI tests for `python3 tools/godot.py run`."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="run-root-cli-")
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)

    def test_a_missing_godot_leaves_no_run_root(self):
        env = {**os.environ, "PYTHONPATH": str(ROOT), "PSIV_GODOT": str(self.dir / "no-godot")}
        root = self.dir / "cli"
        result = subprocess.run(["python3", str(ROOT / "tools/godot.py"), "run",
                                 "--dir", str(root)], capture_output=True, text=True,
                                env=env, cwd=ROOT)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no-godot", result.stderr)
        self.assertFalse(root.exists())

    def test_the_command_line_runs_from_and_replaces_its_own_run_root(self):
        """`run` makes a run root, keeps it only with `--keep`, takes over the
        one it made with `--replace`, and removes a one-shot root when the
        game exits. A stub stands in for Godot: the run root is the subject
        here, and the real engine is the next case's subject."""
        if not godot.library_path().is_file():
            self.skipTest("no built extension to snapshot")
        stub = self.dir / "godot-stub"
        stub.write_text(f'#!/bin/sh\necho "{godot.required_version()}.stable.official.test"\n')
        stub.chmod(0o755)
        env = {**os.environ, "PYTHONPATH": str(ROOT), "PSIV_GODOT": str(stub)}
        root = self.dir / "cli"
        keep = ["python3", str(ROOT / "tools/godot.py"), "run", "--dir", str(root), "--keep"]
        first = subprocess.run([*keep, "--", "--version"], capture_output=True, text=True,
                               env=env, cwd=ROOT)
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertIn(f"run root {root}", first.stderr)
        self.assertTrue((root / "godot/project.godot").is_file())
        self.addCleanup(godot.remove_run_root, root)
        replaced = subprocess.run([*keep, "--replace", "--", "--version"], capture_output=True,
                                  text=True, env=env, cwd=ROOT)
        self.assertEqual(replaced.returncode, 0, replaced.stderr)
        gone = self.dir / "gone"
        one_shot = ["python3", str(ROOT / "tools/godot.py"), "run", "--dir", str(gone),
                    "--", "--version"]
        removed = subprocess.run(one_shot, capture_output=True, text=True, env=env, cwd=ROOT)
        self.assertEqual(removed.returncode, 0, removed.stderr)
        self.assertFalse(gone.exists())


#: The resolver's names that hand out the Godot executable. Only tools/godot.py
#: uses them: every other launcher calls `godot_command` (or `require`).
RESOLVER_NAMES = {"resolve", "find", "check", "ENV"}
#: The subprocess and os calls that start a program.
STARTERS = {"run", "Popen", "call", "check_call", "check_output", "execv", "execvp",
            "execve", "execl", "execlp", "spawnv", "spawnvp", "system", "popen"}
#: Godot's `--path` flag as a word, not `git rev-parse --path-format`.
PATH_FLAG_RE = re.compile(r"--path(?![-\w])")
#: The word `godot` as a command or path element, not `godot_argv` or `psiv_godot`.
GODOT_WORD_RE = re.compile(r"(?<![\w.$-])godot(?![\w.-])")


def python_problems(name, text):
    """What builds a Godot command line in the Python file `name` outside the
    one builder: the resolver's names, Godot's `--path`, the project file, the
    `PSIV_GODOT` variable, a program list beginning with a bare `godot`, a
    start call given a shell command that names `godot` or `--path`, a
    `which("godot")` lookup, or a start call whose `cwd` is a `godot` project."""
    problems = []
    tree = ast.parse(text)
    # A tool's own `--path` flag is not Godot's.
    own_flags = {id(arg) for node in ast.walk(tree) if isinstance(node, ast.Call)
                 and getattr(node.func, "attr", None) == "add_argument" for arg in node.args}
    # A docstring is prose, like a comment: a tool's own help says `--path`.
    docstrings = {id(block.value)
                  for node in ast.walk(tree)
                  if isinstance(node, (ast.Module, ast.ClassDef, ast.FunctionDef,
                                       ast.AsyncFunctionDef))
                  for block in node.body[:1]
                  if isinstance(block, ast.Expr) and isinstance(block.value, ast.Constant)
                  and isinstance(block.value.value, str)}
    for node in ast.walk(tree):
        line = f"{name}:{getattr(node, 'lineno', '?')}"
        if isinstance(node, ast.ImportFrom) and node.module in ("godot", "tools.godot"):
            for alias in node.names:
                if alias.name in RESOLVER_NAMES:
                    problems.append(f"{line}: imports the resolver's {alias.name}")
        elif isinstance(node, ast.Attribute) and node.attr in RESOLVER_NAMES \
                and isinstance(node.value, ast.Name) and node.value.id == "godot":
            problems.append(f"{line}: calls godot.{node.attr}")
        elif isinstance(node, ast.Constant) and isinstance(node.value, str):
            if PATH_FLAG_RE.search(node.value) and id(node) not in own_flags | docstrings:
                problems.append(f"{line}: names Godot's --path")
            elif "project.godot" in node.value:
                problems.append(f"{line}: names a project.godot")
            elif node.value == "PSIV_GODOT":
                problems.append(f"{line}: reads PSIV_GODOT")
        elif isinstance(node, (ast.List, ast.Tuple)) and node.elts \
                and isinstance(node.elts[0], ast.Constant) \
                and isinstance(node.elts[0].value, str) \
                and os.path.basename(node.elts[0].value) == "godot":
            problems.append(f"{line}: a command beginning with a bare godot")
        elif isinstance(node, ast.Call):
            func = node.func
            called = func.attr if isinstance(func, ast.Attribute) else getattr(func, "id", "")
            if called == "which" and node.args and isinstance(node.args[0], ast.Constant) \
                    and node.args[0].value == "godot":
                problems.append(f"{line}: looks up a bare godot")
                continue
            if called not in STARTERS:
                continue
            for argument in node.args:
                if isinstance(argument, ast.Constant) and isinstance(argument.value, str) \
                        and (GODOT_WORD_RE.search(argument.value)
                             or PATH_FLAG_RE.search(argument.value)):
                    problems.append(f"{line}: starts a command naming godot")
                    break
            for keyword in node.keywords:
                if keyword.arg == "cwd" and "godot" in ast.unparse(keyword.value).replace(
                        "godot_", "").replace("_godot", ""):
                    problems.append(f"{line}: starts a program in a godot project (cwd=)")
    return problems


#: Shell text that builds a Godot command: the bare resolver (`$(python3
#: tools/godot.py)` prints the executable), `PSIV_GODOT`, `--path`, a project
#: file, or the word `godot` itself (a command, `cd godot`, `.../godot`).
SHELL_RULES = (
    (re.compile(r"""tools/godot\.py["']?(?=\s*(?:\)|$|[;&|>]))""", re.M),
     "prints the Godot executable (bare tools/godot.py)"),
    (re.compile(r"PSIV_GODOT"), "reads PSIV_GODOT"),
    (re.compile(r"--path(?![-\w])(?!.*psiv-oracle)"), "names Godot's --path"),
    (re.compile(r"project\.godot"), "names a project.godot"),
    (re.compile(r"""(?<![\w.$-])godot(?![\w.-])(?!/)"""), "names a bare godot"),
)


def shell_code(text):
    """The shell text with comments dropped and continued lines joined."""
    lines = [re.sub(r"(?:^|\s)#.*$", "", line) for line in text.splitlines()]
    return re.sub(r"\\\n", " ", "\n".join(lines))


def shell_problems(name, text):
    code = shell_code(text)
    problems = []
    for number, line in enumerate(code.splitlines(), 1):
        for rule, what in SHELL_RULES:
            if rule.search(line) and not ("psiv-oracle" in line and "--path" in what):
                problems.append(f"{name}:{number}: {what}: {line.strip()}")
    return problems


def launcher_problems(name, text):
    """Whole-file census: Godot's command line is built only by tools/godot.py."""
    if name == "tools/godot.py":
        return []
    return python_problems(name, text) if name.endswith(".py") else shell_problems(name, text)


def launchers():
    """Every tool, launcher and oracle script: code that could start Godot."""
    return [name for name in repo_files(ROOT, ("*.py", "*.sh"))
            if name.startswith(("tools/", "godot/", "oracle/"))]


class Census(unittest.TestCase):

    def test_only_the_builder_makes_a_godot_command_line(self):
        problems = [problem for name in launchers()
                    for problem in launcher_problems(name, (ROOT / name).read_text())]
        self.assertEqual(problems, [])

    def test_the_launchers_use_the_builder(self):
        """Check the active command builders in each language."""
        for name, needle in (("rust/psiv-native-verify/src/certification/runner.rs", "godot_command_for("),
                             ("rust/psiv-native-verify/src/tape/env.rs", "godot_command_for("),
                             ("rust/psiv-native-verify/src/flash_attack/runner.rs", "godot_command_for("),
                             ("rust/psiv-native-verify/src/ending/runner.rs", "godot_command_for("),
                             ("godot/run.sh", "tools/godot.py run")):
            with self.subTest(name=name):
                self.assertIn(needle, (ROOT / name).read_text())

    #: The launch forms the review found the line census missed (2026-10-18),
    #: and the launchers as they were before run roots.
    ESCAPES = {
        "tools/multi_line.py": 'from godot import resolve\n'
                               'cmd = [str(resolve()),\n    "--path",\n    str(ROOT / "godot")]\n',
        "tools/project_dir.py": 'from tools.godot import find\nPROJECT_DIR = ROOT / "godot"\n'
                                'subprocess.run([find(), "--path", str(PROJECT_DIR)])\n',
        "tools/cwd.py": 'import godot\nsubprocess.run([str(godot.resolve())], cwd=ROOT / "godot")\n',
        "tools/cwd_bare.py": 'subprocess.Popen(["godot", "--headless"], cwd=ROOT / "godot")\n',
        "tools/positional.py": 'subprocess.run([GODOT, str(ROOT / "godot/project.godot")])\n',
        "tools/cd.sh": 'cd godot && godot --headless\n',
        "tools/rev_parse.sh": '"$(python3 tools/godot.py)" \\\n'
                              '  --path "$(git rev-parse --show-toplevel)/godot"\n',
        "tools/positional.sh": '"$PSIV_GODOT" --headless "$PWD/godot/project.godot"\n',
        "tools/certify_old.py": 'command = ["timeout", "9s", str(godot), "--path", "godot"]\n',
        "tools/tape_old.py": 'from godot import find as find_godot\nGODOT = find_godot()\n',
        "godot/run_old.sh": 'psiv_godot=$(python3 tools/godot.py) || exit 1\n'
                            'nohup "$psiv_godot" --path godot &\n',
        "tools/deploy_old.sh": 'GODOT="$(python3 "$HERE/tools/godot.py")"\n'
                               '"$GODOT" --headless --path "$HERE/godot"\n',
        # A command built as one shell string, through os.system or through a
        # `which` lookup, all missed by the per-line census.
        "tools/shell_string.py": 'subprocess.run("godot --headless --path godot", shell=True)\n',
        "tools/os_system.py": 'import os\nos.system("godot --headless --path godot")\n',
        "tools/which.py": 'import shutil, subprocess\n'
                          'subprocess.run([shutil.which("godot"), "--headless"])\n',
        "tools/absolute.py": 'subprocess.run(["/usr/bin/godot", "--headless"])\n',
    }

    def test_negative_control_every_escape_fails(self):
        for name, text in self.ESCAPES.items():
            with self.subTest(name=name):
                self.assertNotEqual(launcher_problems(name, text), [])

    def test_the_builder_its_callers_and_other_path_flags_pass(self):
        for name, text in (
                ("oracle/x.py", 'parser.add_argument("--path", action="store_true")\n'),
                ("oracle/x.sh", "BIN=$(psiv-oracle --path)\n"),
                ("tools/j.py", 'git("rev-parse", "--path-format=absolute", "--git-common-dir")\n'),
                ("tools/g.py", 'from godot import godot_command, require\n'
                               'command = godot_command(run_root, "--headless", prefix=("timeout", "9s"))\n'),
                ("tools/h.sh", 'python3 tools/godot.py check || exit 1\n'
                               'nohup python3 tools/godot.py run -- --headless &\n'),
                ("tools/k.py", 'GODOT = "godot"  # a lock class name\nLOCK_CLASSES = (GODOT,)\n'),
                ("tools/git.py", 'subprocess.run(["git", "rev-parse", "--path-format=absolute"])\n')):
            with self.subTest(name=name):
                self.assertEqual(launcher_problems(name, text), [])


def godot_slot(test):
    """Hold a godot-class slot of the heavy lock for a case that starts a real
    Godot (a context manager). Under the gate's exclusive hold, or a godot
    holder, it takes nothing new; under a holder of another class (the Python
    suite run as `heavy_lock.py run --class python`), which reserved no slot,
    the case is skipped rather than run unaccounted."""
    from tools.heavy_lock import EXCLUSIVE, GODOT, HELD_CLASS_ENV, HELD_ENV, hold_heavy_lock
    held = os.environ.get(HELD_CLASS_ENV) if os.environ.get(HELD_ENV) else None
    if held not in (None, EXCLUSIVE, GODOT):
        test.skipTest(f"a real Godot needs a godot slot, and this {held}-class hold has none; "
                      "the gate (exclusive) runs it")
    return hold_heavy_lock(lock_class=GODOT)


class RealGodot(unittest.TestCase):
    """The pinned Godot, run from a run root, maps the run root's library."""

    def test_godot_maps_the_snapshot_not_the_checkout_library(self):
        try:
            godot.require()
        except godot.GodotError as error:
            self.skipTest(f"no pinned Godot: {error}")
        if not godot.library_path().is_file():
            self.skipTest("no built extension")
        tmp = tempfile.TemporaryDirectory(prefix="run-root-real-")
        self.addCleanup(tmp.cleanup)
        made = godot.create_run_root(Path(tmp.name) / "run")
        saves = Path(tmp.name) / "saves"
        saves.mkdir()
        slot = godot_slot(self)
        slot.__enter__()
        self.addCleanup(slot.__exit__, None, None, None)
        process = subprocess.Popen(
            godot.godot_command(made, "--headless", "--audio-driver", "Dummy",
                                "--quit-after", "100000"),
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            env={**os.environ, "PSIV_SAVE_DIR": str(saves)})
        try:
            mapped = set()
            deadline = time.monotonic() + 60
            while process.poll() is None and time.monotonic() < deadline and not mapped:
                try:
                    maps = Path(f"/proc/{process.pid}/maps").read_text()
                except OSError:
                    break
                mapped = {line.split(None, 5)[5] for line in maps.splitlines()
                          if line.count(" ") >= 5 and godot.LIBRARY_NAME in line}
                time.sleep(0.05)
        finally:
            process.kill()
            process.wait()
        self.assertEqual(mapped, {str(made.library)})


if __name__ == "__main__":
    unittest.main()
