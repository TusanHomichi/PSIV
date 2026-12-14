"""The Godot resolver: `tools/godot.py`, the one lookup every launcher uses.

    PYTHONPATH=. python3 -m unittest tests.test_godot -v

`PSIV_GODOT` wins, `godot` on PATH is the fallback, and either must report the
version `.godot-version` pins. Each case stands a small script in for Godot
that prints what a real `godot --version` prints. The negative controls are a
wrong version (a patch release, a two-digit patch that shares the pinned
prefix, an older minor), the pinned version as a release candidate, beta,
dev or unlabelled build, a `PSIV_GODOT` that names nothing (which must not
fall back to PATH), no Godot anywhere, a Godot whose `--version` fails, and a
malformed version file. `Prepare` gives a fresh project its extension index
once, keeps other extensions, and, with the real Godot, shows a clone's copy
failing to load the game's classes until it is prepared. The last cases pin
that the launchers ask the resolver and prepare the project instead of naming
a host path. `ExitLeaksBinary` holds the exit-leak scanner's glue to the Rust
helpers' own target and to its `PSIV_EXIT_LEAKS_BINARY` override.
"""
import ast
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from tests.markdown_text import COMMAND_FENCE_LANGS, fence_language, iter_fenced_lines
from tools import godot
from tools.repo_files import repo_files

ROOT = Path(__file__).resolve().parents[1]

FAKE = "#!/bin/sh\n[ \"$1\" = --version ] || exit 9\nprintf '%s\\n' '{output}'\nexit {code}\n"


class FakeGodot(unittest.TestCase):

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="godot-resolver-")
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.version_file = self.dir / ".godot-version"
        self.version_file.write_text("4.7.1\n")

    def fake(self, name, output="4.7.1.stable.official.a13da4feb", code=0):
        path = self.dir / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(FAKE.format(output=output, code=code))
        path.chmod(path.stat().st_mode | stat.S_IXUSR)
        return path

    def resolve(self, env):
        return godot.resolve(env=env, version_file=self.version_file)

    def assert_refused(self, env, message):
        with self.assertRaises(godot.GodotError) as caught:
            self.resolve(env)
        self.assertIn(message, str(caught.exception))


class Resolution(FakeGodot):

    def test_the_environment_variable_names_the_executable(self):
        named = self.fake("named/psiv-godot")
        self.fake("bin/godot", output="4.6.1.stable.official.x")
        env = {"PSIV_GODOT": str(named), "PATH": str(self.dir / "bin")}
        self.assertEqual(self.resolve(env), named)

    def test_godot_on_path_is_the_fallback(self):
        found = self.fake("bin/godot")
        self.assertEqual(self.resolve({"PATH": str(self.dir / "bin")}), found)

    def test_an_empty_variable_falls_back_to_path(self):
        found = self.fake("bin/godot")
        self.assertEqual(self.resolve({"PSIV_GODOT": "", "PATH": str(self.dir / "bin")}), found)

    def test_a_dot_zero_release_prints_without_its_patch(self):
        self.version_file.write_text("4.7.0\n")
        found = self.fake("bin/godot", output="4.7.stable.official.abc")
        self.assertEqual(self.resolve({"PATH": str(self.dir / "bin")}), found)


class NegativeControls(FakeGodot):

    def test_a_wrong_version_is_refused(self):
        for output in ("4.7.2.stable.official.x", "4.7.10.stable.official.x",
                       "4.6.1.stable.official.x", "4.7.stable.official.x"):
            with self.subTest(output=output):
                named = self.fake("named/godot", output=output)
                version = output.split(".stable")[0]
                self.assert_refused({"PSIV_GODOT": str(named)},
                                    f"is Godot {version}; PSIV needs 4.7.1")

    def test_a_build_that_is_not_stable_is_refused(self):
        for output, status in (("4.7.1.rc1.official.x", "rc1"),
                               ("4.7.1.beta2.custom_build.x", "beta2"),
                               ("4.7.1.dev.custom_build", "dev"),
                               ("4.7.1", "with no build status")):
            with self.subTest(output=output):
                named = self.fake("named/godot", output=output)
                self.assert_refused({"PSIV_GODOT": str(named)},
                                    f"is Godot 4.7.1 {status}; PSIV needs the stable 4.7.1 release")

    def test_a_variable_naming_nothing_does_not_fall_back(self):
        self.fake("bin/godot")
        self.assert_refused({"PSIV_GODOT": str(self.dir / "missing"),
                             "PATH": str(self.dir / "bin")},
                            "is not an executable file")

    def test_no_godot_anywhere(self):
        self.assert_refused({"PATH": str(self.dir / "empty")}, "no Godot: set PSIV_GODOT")

    def test_a_failing_version_query(self):
        named = self.fake("named/godot", code=1)
        self.assert_refused({"PSIV_GODOT": str(named)}, "reported no version (exit 1)")

    def test_output_that_is_not_a_version(self):
        named = self.fake("named/godot", output="Godot Engine")
        self.assert_refused({"PSIV_GODOT": str(named)}, "reported no version")

    def test_a_malformed_version_file(self):
        for text in ("", "4.7.x", "4.7.1\n4.7.2", "v4.7.1"):
            with self.subTest(text=text):
                self.version_file.write_text(text)
                self.assert_refused({"PATH": ""}, "must hold one version")


class CommandLine(FakeGodot):
    """`python3 tools/godot.py`, the form the shell launchers run."""

    def run_cli(self, env):
        return subprocess.run([sys.executable, str(ROOT / "tools/godot.py")],
                              capture_output=True, text=True, env=env)

    def test_prints_the_path_or_refuses(self):
        # The CLI reads the tracked version file, so the fake reports that version.
        pinned = godot.required_version()
        named = self.fake("named/godot", output=f"{pinned}.stable.official.x")
        ok = self.run_cli({"PSIV_GODOT": str(named), "PATH": os.environ["PATH"]})
        self.assertEqual((ok.returncode, ok.stdout.strip()), (0, str(named)), ok.stderr)
        wrong = self.fake("named/old", output="3.6.stable.official.x")
        refused = self.run_cli({"PSIV_GODOT": str(wrong), "PATH": os.environ["PATH"]})
        self.assertEqual(refused.returncode, 1)
        self.assertEqual(refused.stdout, "")
        self.assertIn(f"is Godot 3.6; PSIV needs {pinned}", refused.stderr)


class Prepare(unittest.TestCase):
    """`prepare`: a fresh clone's project gets its extension index, once."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="godot-prepare-")
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.project = self.dir / "godot"
        self.project.mkdir()
        (self.project / "project.godot").write_text("[application]\n")
        self.index = self.project / ".godot/extension_list.cfg"

    def test_a_fresh_project_gets_the_index_once(self):
        self.assertFalse(godot.prepared(self.project))  # a fresh clone's state
        self.assertTrue(godot.prepare(self.project))
        self.assertEqual(self.index.read_text(), "res://psiv.gdextension\n")
        self.assertTrue(godot.prepared(self.project))
        self.assertFalse(godot.prepare(self.project))  # idempotent
        self.assertEqual(self.index.read_text(), "res://psiv.gdextension\n")

    def test_other_listed_extensions_are_kept(self):
        self.index.parent.mkdir()
        self.index.write_text("res://addons/other/other.gdextension\n")
        self.assertTrue(godot.prepare(self.project))
        self.assertEqual(self.index.read_text(),
                         "res://addons/other/other.gdextension\nres://psiv.gdextension\n")

    def test_an_unwritable_project_is_refused(self):
        (self.project / ".godot").write_text("a file where the directory goes")
        with self.assertRaises(godot.GodotError) as caught:
            godot.prepare(self.project)
        self.assertIn("cannot write", str(caught.exception))

    def run_game(self, project, log):
        """The real game for 30 frames, headless; its log text."""
        proc = subprocess.run([str(self.real), "--headless", "--path", str(project),
                               "--quit-after", "30"], capture_output=True, text=True,
                              timeout=120, env={**os.environ, "PSIV_SAVE_DIR": str(self.dir / "saves")})
        log.write_text(proc.stdout + proc.stderr)
        return proc.stdout + proc.stderr

    def test_the_real_game_loads_its_classes_only_once_prepared(self):
        """A copy of the tracked `godot/` files (what a clone has) with the
        built extension: unprepared, Godot cannot find the game's classes;
        prepared, it can. Skipped without the pinned Godot or a built
        extension."""
        try:
            self.real = godot.resolve()
        except godot.GodotError as error:
            self.skipTest(f"no pinned Godot: {error}")
        library = ROOT / "rust/target/debug/libpsiv_godot.so"
        if not library.is_file():
            self.skipTest(f"no built extension: {library}")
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
        self.assertTrue(godot.prepare(clone / "godot"))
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


class ExitLeaksBinary(unittest.TestCase):
    """`psiv-exit-leaks` builds in the Rust helpers' own target, inside its caller's holder."""

    def setUp(self):
        cached = mock.patch.object(godot, "_exit_leaks_binary", None)
        cached.start()
        self.addCleanup(cached.stop)

    def test_a_local_build_goes_to_the_helpers_target_without_a_reservation(self):
        with tempfile.TemporaryDirectory() as tmp:
            workspace = Path(tmp).resolve() / "target"
            commands = []

            def cargo(command, **kwargs):
                commands.append(command)
                target = Path(command[command.index("--target-dir") + 1])
                return SimpleNamespace(returncode=0, stderr="", stdout=json.dumps({
                    "reason": "compiler-artifact", "target": {"name": "psiv-exit-leaks"},
                    "executable": str(target / "debug/psiv-exit-leaks")}))

            with mock.patch.dict(os.environ, {"CARGO_TARGET_DIR": str(workspace)}), \
                    mock.patch("subprocess.run", side_effect=cargo), \
                    mock.patch("tools.heavy_lock.hold_heavy_lock",
                               side_effect=AssertionError("a reservation inside a Godot holder")):
                os.environ.pop("PSIV_EXIT_LEAKS_BINARY", None)
                self.assertEqual(godot.exit_leaks_binary(), workspace / "rust-helpers/debug/psiv-exit-leaks")
                self.assertEqual(godot.exit_leaks_binary(), workspace / "rust-helpers/debug/psiv-exit-leaks")
        self.assertEqual(len(commands), 1, commands)  # once per process
        self.assertEqual(commands[0][:2], ["cargo", "build"])
        self.assertEqual(Path(commands[0][commands[0].index("--target-dir") + 1]), workspace / "rust-helpers")
        self.assertIn("psiv-exit-leaks", commands[0])

    def test_a_supplied_scanner_needs_no_cargo(self):
        with mock.patch.dict(os.environ, {"PSIV_EXIT_LEAKS_BINARY": "/supplied/psiv-exit-leaks"}), \
                mock.patch("subprocess.run", side_effect=AssertionError("cargo")):
            self.assertEqual(godot.exit_leaks_binary(), Path("/supplied/psiv-exit-leaks"))


class OnePlace(unittest.TestCase):
    """The version is written once, and the launchers ask the resolver."""

    def test_the_tracked_version_file_parses(self):
        self.assertRegex(godot.required_version(), r"\A\d+\.\d+(\.\d+)?\Z")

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
        for name in self.PYTHON_LAUNCHERS:
            with self.subTest(name=name):
                self.assertTrue(python_prepares((ROOT / name).read_text()), name)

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
        for name in self.PYTHON_LAUNCHERS:
            with self.subTest(name=name):
                tree = ast.parse((ROOT / name).read_text())
                # Keep the unrelated helpers and the real import. Replace
                # only the direct builder call in each launcher.
                calls = [node for node in ast.walk(tree) if isinstance(node, ast.Call)
                         and isinstance(node.func, ast.Name) and node.func.id == "create_run_root"]
                self.assertTrue(calls)
                for call in calls:
                    call.func.id = "unprepared_copy"
                changed = ast.unparse(tree)
                self.assertFalse(python_prepares(changed + "\n# create_run_root(receipt)\n"))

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
    PYTHON_LAUNCHERS = ("tools/certify.py", "tools/verify_native_tape.py",
                        "tools/verify_native_route.py", "tools/verify_native_flash_attack.py",
                        "tools/ending_verify.py")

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
                if name.startswith(("tools/", "godot/", "oracle/"))
                and name != "tools/godot.py"]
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
        pattern = self.host_godot_pattern(godot.required_version())
        code = [name for name in repo_files(ROOT)
                if name.endswith((".py", ".sh", ".gd", ".rs"))
                and name != "tests/test_godot.py"]
        hits = [f"{name}:{number}" for name in code
                for number, text in enumerate(
                    (ROOT / name).read_text(encoding="utf-8", errors="replace").splitlines(), 1)
                if pattern.search(text)]
        self.assertEqual(hits, [])


class PinFromTheReleaseSums(unittest.TestCase):
    """`pin` writes `tools/godot-downloads.json` from a release's published
    `SHA512-SUMS.txt`; psiv-check (`rust/psiv-check/src/godot_pins.rs`) holds
    the committed file to what it writes."""

    #: A release's names for what PSIV downloads, and its SHA512-SUMS.txt as
    #: Godot publishes it, in part: another download's line between them.
    EDITOR = godot.DOWNLOAD_FILES["editor"].format(version="9.9.9")
    TEMPLATES = godot.DOWNLOAD_FILES["templates"].format(version="9.9.9")
    SUMS = (f"{'a' * 128}  {EDITOR}\n"
            f"{'b' * 128}  {EDITOR.replace('linux.x86_64', 'mono_linux_x86_64')}\n"
            f"{'c' * 128}  {TEMPLATES}\n")

    def test_pin_writes_the_editor_and_templates_from_the_published_sums(self):
        with tempfile.TemporaryDirectory() as scratch:
            path = Path(scratch) / "pins.json"
            path.write_text(json.dumps({"1.0": {}}), encoding="utf-8")
            asked = []
            godot.pin("9.9.9", path, fetch=lambda url: asked.append(url) or self.SUMS)
            self.assertEqual(asked, ["https://github.com/godotengine/godot/releases/download/"
                                     "9.9.9-stable/SHA512-SUMS.txt"])
            self.assertEqual(json.loads(path.read_text(encoding="utf-8")), {"9.9.9": {
                "editor": {"file": self.EDITOR, "sha512": "a" * 128},
                "templates": {"file": self.TEMPLATES, "sha512": "c" * 128}}})

    def test_negative_control_sums_missing_a_file_or_with_a_bad_sum_pin_nothing(self):
        for sums in (self.SUMS.replace(self.TEMPLATES, self.TEMPLATES + ".old"),
                     self.SUMS.replace("a" * 128, "a" * 127),
                     ""):
            with self.subTest(sums=sums[:40]):
                with self.assertRaises(godot.GodotError):
                    godot.pins_from_sums("9.9.9", sums)


if __name__ == "__main__":
    unittest.main()
