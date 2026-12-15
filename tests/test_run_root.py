"""Contract tests for the development launcher and its isolated projects.

The native verifier owns preparation, project snapshots and cleanup. Exercise
the launcher boundary, check all call sites and inspect a live process here.
"""
import ast
import contextlib
import io
import os
import re
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

from tests.native_launcher import godot_slot, pinned_godot
from tools import godot, native_verifier
from tools.repo_files import repo_files

ROOT = Path(__file__).resolve().parents[1]


class LauncherBoundary(unittest.TestCase):
    def test_cli_prepare_and_run_provision_without_unreserved_cargo_in_narrow_lock(self):
        for args in (["prepare"], ["run", "--dir", "existing", "--replace", "--", "--headless"]):
            with self.subTest(args=args), mock.patch.dict(
                    os.environ, {"PSIV_NATIVE_VERIFY_BINARY": sys.executable}, clear=True), \
                    mock.patch("tools.gate_binary.run_gate_command", side_effect=AssertionError("unexpected provisioning")), \
                    mock.patch("tools.gate_binary.gate_binary", side_effect=AssertionError("unexpected bootstrap")), \
                    mock.patch("os.execv", side_effect=SystemExit(0)) as handoff:
                with self.assertRaises(SystemExit) as exit_code:
                    godot.main(args)
                self.assertEqual(exit_code.exception.code, 0)
                handoff.assert_called_once_with(
                    sys.executable, [sys.executable, "godot", "--root", str(ROOT), *args])

            failure = subprocess.CompletedProcess([], 2, "", "missing or stale: cannot reserve build")
            with self.subTest(blocked=args), mock.patch.dict(os.environ, {}, clear=True), \
                    mock.patch("tools.gate_binary.gate_binary", return_value=Path(sys.executable)), \
                    mock.patch("tools.gate_binary.run_gate_command", return_value=failure) as resolve, \
                    mock.patch("os.execv") as launch, contextlib.redirect_stderr(io.StringIO()) as err:
                self.assertEqual(godot.main(args), 2)
                self.assertIn("missing or stale", err.getvalue())
                self.assertEqual(resolve.call_count, 1)
                self.assertEqual(resolve.call_args.args[0],
                                 [sys.executable, "helpers", "--root", str(ROOT), "psiv-native-verify"])
                launch.assert_not_called()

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
        self.dir = Path(tmp.name).resolve()
        self.env = {**os.environ, "PYTHONPATH": str(ROOT),
                    "PSIV_SAVE_DIR": str(self.dir / "saves"), "PSIV_SETTINGS": str(self.dir / "settings.json")}

    def test_a_missing_godot_leaves_no_run_root(self):
        env = {**self.env, "PSIV_GODOT": str(self.dir / "no-godot")}
        root = self.dir / "cli"
        result = subprocess.run([sys.executable, str(ROOT / "tools/godot.py"), "run",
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
        library = self.dir / "libpsiv_godot.so"
        library.write_bytes(b"synthetic-extension")
        pinned = (ROOT / ".godot-version").read_text().strip()
        stub = self.dir / "godot-stub"
        stub.write_text(f'#!/bin/sh\necho "{pinned}.stable.official.test"\n')
        stub.chmod(0o755)
        env = {**self.env, "PSIV_GODOT": str(stub)}
        root = self.dir / "cli"
        keep = [sys.executable, str(ROOT / "tools/godot.py"), "run", "--dir", str(root), "--keep", "--library", str(library)]
        first = subprocess.run([*keep, "--", "--version"], capture_output=True, text=True,
                               env=env, cwd=ROOT)
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertIn(f"run root {root}", first.stderr)
        self.assertTrue((root / "godot/project.godot").is_file())
        self.assertTrue((root / "godot/.godot/extension_list.cfg").is_file())
        replaced = subprocess.run([*keep, "--replace", "--", "--version"], capture_output=True,
                                  text=True, env=env, cwd=ROOT)
        self.assertEqual(replaced.returncode, 0, replaced.stderr)
        self.assertTrue((root / "godot/project.godot").is_file())
        self.assertEqual((root / "rust/target/debug/libpsiv_godot.so").read_bytes(), library.read_bytes())
        gone = self.dir / "gone"
        one_shot = [sys.executable, str(ROOT / "tools/godot.py"), "run", "--dir", str(gone),
                    "--library", str(library), "--", "--version"]
        removed = subprocess.run(one_shot, capture_output=True, text=True, env=env, cwd=ROOT)
        self.assertEqual(removed.returncode, 0, removed.stderr)
        self.assertFalse(gone.exists())


# Legacy resolver names are still useful for finding command lines outside Rust.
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
    """Check every launcher, including the public Godot entry point."""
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
                             ("rust/psiv-native-verify/src/godot/launch.rs", "godot_command_for("),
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


def _process_tree_pids(root_pid: int) -> list[int]:
    """Return `root_pid` and its Linux descendant PIDs from `/proc`."""
    seen: set[int] = set()
    pending = [root_pid]
    order: list[int] = []
    while pending:
        pid = pending.pop()
        if pid in seen:
            continue
        seen.add(pid)
        order.append(pid)
        task_dir = Path(f"/proc/{pid}/task")
        try:
            tids = list(task_dir.iterdir())
        except OSError:
            continue
        for tid in tids:
            try:
                children = (tid / "children").read_text(encoding="utf-8").split()
            except OSError:
                continue
            for child in children:
                if child.isdigit():
                    pending.append(int(child))
    return order


class RealGodot(unittest.TestCase):
    """The pinned Godot, run from a run root, maps the run root's library."""

    def test_godot_maps_the_snapshot_not_the_checkout_library(self):
        library = ROOT / "rust/target/debug/libpsiv_godot.so"
        if not library.is_file():
            self.skipTest("no built extension")
        real = pinned_godot(self)
        tmp = tempfile.TemporaryDirectory(prefix="run-root-real-")
        self.addCleanup(tmp.cleanup)
        tmp_path = Path(tmp.name).resolve()
        run_dir = tmp_path / "run"
        expected_library = run_dir / "rust/target/debug/libpsiv_godot.so"
        saves = tmp_path / "saves"
        saves.mkdir()
        self.enterContext(godot_slot(self))
        process = subprocess.Popen(
            [
                sys.executable, str(ROOT / "tools/godot.py"), "run",
                "--dir", str(run_dir), "--",
                "--headless", "--audio-driver", "Dummy", "--quit-after", "100000",
            ],
            cwd=ROOT,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            env={**os.environ, "PSIV_SAVE_DIR": str(saves), "PSIV_GODOT": str(real),
                 "PSIV_SETTINGS": str(tmp_path / "settings.json")},
        )
        try:
            mapped = set()
            deadline = time.monotonic() + 60
            while process.poll() is None and time.monotonic() < deadline and not mapped:
                for pid in _process_tree_pids(process.pid):
                    try:
                        maps = Path(f"/proc/{pid}/maps").read_text(encoding="utf-8", errors="replace")
                    except OSError:
                        continue
                    mapped.update(
                        line.split(None, 5)[5] for line in maps.splitlines()
                        if line.count(" ") >= 5 and "libpsiv_godot.so" in line
                    )
                if not mapped:
                    time.sleep(0.05)
        finally:
            process.terminate()
            try:
                process.wait(timeout=15)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        self.assertEqual(mapped, {str(expected_library)})
        self.assertFalse(run_dir.exists())


if __name__ == "__main__":
    unittest.main()
