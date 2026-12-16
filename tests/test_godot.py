"""The public Godot launcher, preparation of a fresh project and the launcher census.

The Rust resolver, preparation, pin and exit-leak suites exercise each command.
Use the real engine here to check that preparation makes the game classes load.
"""
import ast
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from tests.markdown_text import COMMAND_FENCE_LANGS, fence_language, iter_fenced_lines
from tests.native_launcher import godot_slot, pinned_godot
from tools.repo_files import repo_files

ROOT = Path(__file__).resolve().parents[1]

class Prepare(unittest.TestCase):
    """Check that the public command enables discovery on a clean clone."""

    def run_game(self, project, log):
        """The real game for 30 frames, headless; its log text."""
        proc = subprocess.run([str(self.real), "--headless", "--path", str(project),
                               "--quit-after", "30"], capture_output=True, text=True,
                              timeout=120, env={**os.environ, "PSIV_SAVE_DIR": str(self.dir / "saves"),
                                                "PSIV_SETTINGS": str(self.dir / "settings.json")})
        log.write_text(proc.stdout + proc.stderr)
        return proc.stdout + proc.stderr

    def test_the_real_game_loads_its_classes_only_once_prepared(self):
        """A copy of the tracked `godot/` files (what a clone has) with the
        built extension: unprepared, Godot cannot find the game's classes;
        prepared, it can. Skipped without the pinned Godot or a built
        extension."""
        library = ROOT / "rust/target/debug/libpsiv_godot.so"
        if not library.is_file():
            self.skipTest(f"no built extension: {library}")
        self.real = pinned_godot(self)
        self.enterContext(godot_slot(self))
        self.dir = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="godot-prepare-")))
        clone = self.dir / "clone"
        for name in repo_files(ROOT, ("godot/*",)):
            target = clone / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes((ROOT / name).read_bytes())
        (clone / "rust/target/debug").mkdir(parents=True)
        (clone / "rust/target/debug/libpsiv_godot.so").symlink_to(library)
        (self.dir / "saves").mkdir()
        missing = "Cannot get class 'Field'"
        self.assertIn(missing, self.run_game(clone / "godot", self.dir / "unprepared.log"))
        shutil.copyfile(ROOT / ".godot-version", clone / ".godot-version")
        result = subprocess.run(
            [sys.executable, str(ROOT / "tools/godot.py"), "prepare", "--root", str(clone)],
            env={**os.environ, "PSIV_GODOT": str(self.real)}, capture_output=True, text=True,
            timeout=60)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((clone / "godot/.godot/extension_list.cfg").read_text(),
                         "res://psiv.gdextension\n")
        self.assertNotIn(missing, self.run_game(clone / "godot", self.dir / "prepared.log"))


#: An executed shell line that prepares a project, itself or by creating a run
#: root (which prepares its copies): at the start of a command or of a command
#: substitution assigned to a variable, so not behind `#` or inside an
#: `echo "..."`.
SHELL_PREPARE_RE = re.compile(r'(?m)^[ \t]*(?:nohup[ \t]+)?(?:\w+="?\$\()?python3 '
                              r'"?((?:\$HERE/)?tools/godot\.py)"? '
                              r'(?:prepare|run-root|run)(?=[ \t]|$)')
HEREDOC_RE = re.compile(r"<<-?[ \t]*(['\"]?)(\w+)\1[^\n]*\n.*?^[ \t]*\2[ \t]*$", re.S | re.M)


def shell_prepares(text):
    """True when a shell script runs `tools/godot.py prepare` or `run` as a command.

    `run` makes a run root, which prepares each project it copies, so it is the
    launcher's prepare step. Here-document bodies are data, so they are dropped
    first; a comment or a quoted string never starts its line with the command."""
    return bool(SHELL_PREPARE_RE.search(HEREDOC_RE.sub("", text)))


def markdown_prepares(text):
    """True when a quick start's shell block runs `python3 tools/godot.py prepare`."""
    return any(info is not None and fence_language(info) in COMMAND_FENCE_LANGS
               and not delimiter and line.strip() == "python3 tools/godot.py prepare"
               for _, line, info, delimiter in iter_fenced_lines(text.splitlines()))


def python_prepares(text):
    """Only calls imported from the project builder prepare Godot.

    Other helpers also have a prepare() function, including the oracle host.
    """
    tree = ast.parse(text)
    direct = set()
    modules = set()
    builders = {"godot", "tools.godot"}
    functions = {"prepare", "create_run_root"}
    for node in ast.walk(tree):
        if isinstance(node, ast.ImportFrom) and node.module in builders:
            direct.update(item.asname or item.name for item in node.names if item.name in functions)
        elif isinstance(node, ast.ImportFrom) and node.module == "tools":
            modules.update((item.asname or item.name,) for item in node.names if item.name == "godot")
        elif isinstance(node, ast.Import):
            modules.update(tuple((item.asname or item.name).split(".")) for item in node.names
                           if item.name in builders)
    for node in ast.walk(tree):
        if isinstance(node, ast.Call):
            func = node.func
            if isinstance(func, ast.Name) and func.id in direct:
                return True
            if isinstance(func, ast.Attribute) and func.attr in functions:
                owner = func.value
                if isinstance(owner, ast.Name) and (owner.id,) in modules:
                    return True
                if (isinstance(owner, ast.Attribute) and isinstance(owner.value, ast.Name)
                        and (owner.value.id, owner.attr) in modules):
                    return True
    return False


class OnePlace(unittest.TestCase):
    """The version is written once, and the launchers ask the resolver."""

    def test_the_tracked_version_file_parses(self):
        self.assertRegex((ROOT / ".godot-version").read_text().strip(), r"\A\d+\.\d+(\.\d+)?\Z")

    def test_launchers_call_the_resolver(self):
        for launcher in self.SHELL_LAUNCHERS:
            with self.subTest(launcher=launcher):
                self.assertIn("tools/godot.py", (ROOT / launcher).read_text())

    def test_every_way_to_start_the_game_prepares_the_project(self):
        for name in self.SHELL_LAUNCHERS:
            with self.subTest(name=name):
                self.assertTrue(shell_prepares((ROOT / name).read_text()), name)
        for name in self.QUICK_STARTS:
            with self.subTest(name=name):
                self.assertTrue(markdown_prepares((ROOT / name).read_text()), name)
        for name in self.VERIFIER_LAUNCHERS:
            with self.subTest(name=name):
                # Project creation belongs to the Rust commands. A return
                # to building a separate Python run root is a regression.
                self.assertFalse(python_prepares((ROOT / name).read_text()), name)

        builders = {
            "rust/psiv-native-verify/src/certification/orchestrate.rs": "create_run_root(",
            "rust/psiv-native-verify/src/tape/runner.rs": "create_run_root(",
            "rust/psiv-native-verify/src/route/runner.rs": "create_run_root(",
            "rust/psiv-native-verify/src/flash_attack/runner.rs": "create_run_root(",
            "rust/psiv-native-verify/src/ending/runner.rs": "create_run_root(",
            "rust/psiv-native-verify/src/godot/launch.rs": "create_for_launch(",
        }
        for module, call in builders.items():
            with self.subTest(module=module):
                self.assertIn(call, (ROOT / module).read_text())

    def test_negative_control_a_prepare_that_never_runs(self):
        """A commented-out, quoted or here-document prepare is text, not a
        command; so is one in a quick start's prose or a Python comment."""
        for name in self.SHELL_LAUNCHERS:
            text = (ROOT / name).read_text()
            for dead in ("# python3 \\1 prepare", 'echo "python3 \\1 prepare"',
                         "cat <<'EOF'\npython3 \\1 prepare\nEOF"):
                with self.subTest(name=name, dead=dead):
                    changed = re.sub(SHELL_PREPARE_RE.pattern + ".*$", dead, text, flags=re.M)
                    self.assertNotEqual(changed, text)
                    self.assertFalse(shell_prepares(changed))
        for name in self.QUICK_STARTS:
            with self.subTest(name=name):
                text = re.sub(r"(?m)^python3 tools/godot\.py prepare\n", "", (ROOT / name).read_text())
                self.assertFalse(markdown_prepares(text + "\nRun `python3 tools/godot.py prepare` first.\n"))
        # This is the original Python call site. A name in a comment or
        # a call to another helper must not count as project preparation.
        source = "from tools.godot import create_run_root\ncreate_run_root(receipt)\n"
        self.assertTrue(python_prepares(source))
        changed = source.replace("create_run_root(receipt)", "unprepared_copy(receipt)")
        self.assertFalse(python_prepares(changed + "# create_run_root(receipt)\n"))

    def test_only_the_project_builder_prepares_godot(self):
        for source in ("from tools.godot import prepare as prepare_godot\nprepare_godot(root)",
                       "from godot import create_run_root as snapshot\nsnapshot(root)",
                       "from tools import godot as client\nclient.prepare(root)",
                       "import tools.godot\ntools.godot.create_run_root(root)"):
            with self.subTest(source=source):
                self.assertTrue(python_prepares(source))
        self.assertFalse(python_prepares(
            'from tools import godot, oracle_host, native_verifier\n'
            'from tools.godot import create_run_root\n'
            'oracle_host.prepare()\nnative_verifier.prepare()\n'
            '# godot.prepare(root)\n"create_run_root(root)"\n'
        ))

    SHELL_LAUNCHERS = ("godot/run.sh",)
    QUICK_STARTS = ("README.md", "docs/DEVELOPMENT.md", "docs/MODDING.md")
    VERIFIER_LAUNCHERS = (
        "tools/certify.py", "tools/verify_native_tape.py", "tools/verify_native_route.py",
        "tools/verify_native_flash_attack.py", "tools/verify_ending_staff.py",
        "tools/verify_ending_credits.py", "tools/godot.py",
    )

    def test_the_shell_launchers_pass_shellcheck(self):
        if shutil.which("shellcheck") is None:
            self.skipTest("shellcheck is not installed")
        for launcher in self.SHELL_LAUNCHERS:
            with self.subTest(launcher=launcher):
                proc = subprocess.run(["shellcheck", str(ROOT / launcher)],
                                      capture_output=True, text=True)
                self.assertEqual(proc.returncode, 0, proc.stdout)

    def test_only_the_resolver_knows_the_extension_index(self):
        code = [name for name in repo_files(ROOT, ("*.py", "*.sh", "*.gd"))
                if name.startswith(("tools/", "godot/", "oracle/"))]
        hits = [name for name in code
                if "extension_list" in (ROOT / name).read_text(encoding="utf-8", errors="replace")]
        self.assertEqual(hits, [])

    #: A host's own Godot: anything under `~/.local/bin` named for Godot, an
    #: official download's file name, or a path carrying the pinned version.
    @staticmethod
    def host_godot_pattern(version):
        return re.compile(rf"\.local/bin/[\w.-]*godot|Godot_v[\w.]*-stable|godot-{re.escape(version)}",
                          re.IGNORECASE)

    def test_the_pattern_catches_host_godot_paths(self):
        pattern = self.host_godot_pattern("4.7.1")
        for line in (
            # tools/certify.py:64 before the resolver (commit 20a76de).
            'GODOT = os.environ.get("PSIV_GODOT", str(Path.home() / '
            '".local/bin/psiv-godot-4.7.1"))',
            'GODOT="$HOME/.local/bin/godot"',
            "/opt/Godot_v4.7.1-stable_linux.x86_64",
            "Godot_v4.7.1-stable_mono_linux_x86_64",
            "/srv/engines/godot-4.7.1/bin",
        ):
            with self.subTest(line=line):
                self.assertRegex(line, pattern)
        for line in ('PATH="$HOME/.local/bin:$PATH" cargo zigbuild',
                     "res://psiv.gdextension", "python3 tools/godot.py"):
            with self.subTest(line=line):
                self.assertNotRegex(line, pattern)

    def test_no_code_names_a_host_godot_or_its_version(self):
        pattern = self.host_godot_pattern((ROOT / ".godot-version").read_text().strip())
        code = [name for name in repo_files(ROOT)
                if name.endswith((".py", ".sh", ".gd", ".rs"))
                and name != "tests/test_godot.py"]
        hits = [f"{name}:{number}" for name in code
                for number, text in enumerate(
                    (ROOT / name).read_text(encoding="utf-8", errors="replace").splitlines(), 1)
                if pattern.search(text)]
        self.assertEqual(hits, [])


if __name__ == "__main__":
    unittest.main()
