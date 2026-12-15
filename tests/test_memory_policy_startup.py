"""Resolve a current native verifier before handing off to a narrower reservation."""
import contextlib
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from tools import native_verifier, rust_helper, verify_native_route, verify_native_tape
from tools.gate_binary import GATE_BINARY_ENV, gate_binary
from tools.heavy_lock import GODOT, PYTHON, hold_heavy_lock


def write_inputs(root, text):
    """Each verifier build input under `root`, holding `text`: what a build there reports."""
    for name in native_verifier.INPUTS:
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        (root / name).write_text(text)
    return {name: hashlib.sha256(text.encode()).hexdigest() for name in native_verifier.INPUTS}


@unittest.skipIf(os.name == "nt", "fixture executables use POSIX shebangs")
class ExistingArtifactTests(unittest.TestCase):
    def test_fresh_process_reuses_current_binary_under_each_narrow_holder(self):
        self.check_artifact()

    def test_fresh_process_refuses_stale_binary_under_each_narrow_holder(self):
        self.check_artifact("memory_verdict.rs")

    def test_fresh_process_rss_protocol_respects_freshness_under_narrow_holders(self):
        for changed in ("native_rss.rs", "native_rss/bracket.rs"):
            with self.subTest(changed=changed):
                self.check_artifact(changed)

    def test_fresh_process_refuses_stale_binary_when_linked_dependency_changes(self):
        for changed in ("rust/psiv-gate/src/supervise.rs", "rust/psiv-compare/Cargo.toml"):
            with self.subTest(changed=changed):
                self.check_artifact(changed)

    def check_artifact(self, stale=None):
        # Resolve the lock client before making any Cargo invocation an error.
        # The child must still discover the verifier inside the reservation.
        gate = os.fspath(gate_binary())
        for lock_class in (GODOT, PYTHON):
            with self.subTest(stale=stale, lock_class=lock_class), \
                    tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                target = root / "target"
                binary = target / "debug/psiv-native-verify"
                binary.parent.mkdir(parents=True)
                expected = rust_helper.source_inputs(native_verifier.ROOT, native_verifier.INPUTS)
                if stale:
                    key = stale if stale in expected else f"rust/psiv-native-verify/src/{stale}"
                    self.assertIn(key, expected)
                    expected[key] = hashlib.sha256(b"old source").hexdigest()
                identity_file = root / "identity.json"
                identity_file.write_text(json.dumps(expected), encoding="utf-8")
                binary.write_text(
                    f"#!{sys.executable}\nimport json, sys\nfrom pathlib import Path\n"
                    "assert sys.argv[1:] == [], sys.argv\n"
                    f"identity = json.loads(Path({str(identity_file)!r}).read_text(encoding='utf-8'))\n"
                    "request = json.load(sys.stdin)\n"
                    "op = request.get('operation')\n"
                    "if op == 'identity':\n"
                    "    print(json.dumps(identity))\n"
                    "elif op == 'rss-config':\n"
                    "    print(json.dumps({'probe_slot': 0, 'default_object_bound': 64}))\n"
                    "elif op == 'rss-cadence':\n"
                    "    print(json.dumps({'error': None}))\n"
                    "elif op == 'rss-verdict':\n"
                    "    print(json.dumps({'pass': True, 'object_bound': 64}))\n"
                    "else:\n"
                    "    raise AssertionError(op)\n")
                binary.chmod(0o755)
                cargo = root / "cargo"
                cargo.write_text(f"#!{sys.executable}\nfrom pathlib import Path\n"
                                 "Path(__file__).with_suffix('.called').touch()\nraise SystemExit(1)\n")
                cargo.chmod(0o755)
                env = dict(os.environ, PATH=str(root) + os.pathsep + os.environ["PATH"],
                           CARGO_TARGET_DIR=os.fspath(target))
                env[GATE_BINARY_ENV] = gate
                env.pop("PSIV_NATIVE_VERIFY_BINARY", None)
                lock = root / "heavy.lock"
                env["PSIV_HEAVY_LOCK"] = str(lock)
                env.pop("PSIV_HEAVY_LOCK_HELD", None)
                script = (
                    "import json; from tools import native_verifier as verifier\n"
                    "out = {}\n"
                    "try:\n"
                    "    verifier.prepare()\n"
                    "    out['config'] = verifier.verify({'operation': 'rss-config'})\n"
                    "    out['cadence'] = verifier.verify({'operation': 'rss-cadence', 'cadence': 2500})['error']\n"
                    "except ValueError as err:\n"
                    "    out['error'] = str(err)\n"
                    "try:\n"
                    "    out['verdict'] = verifier.verify({'operation': 'rss-verdict'})\n"
                    "except ValueError as err:\n"
                    "    out['verdict_error'] = str(err)\n"
                    "print(json.dumps(out))\n"
                )
                with hold_heavy_lock(lock, environ=env, lock_class=lock_class):
                    result = subprocess.run([sys.executable, "-c", script], env=env,
                                            capture_output=True, text=True, check=False)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertFalse(cargo.with_suffix(".called").exists(), result.stderr)
                response = json.loads(result.stdout)
                if stale:
                    self.assertIn("missing or stale", response["error"])
                    self.assertNotIn("verdict", response)
                    self.assertIn("missing or stale", response["verdict_error"])
                else:
                    self.assertNotIn("error", response)
                    self.assertEqual(response["config"], {"probe_slot": 0, "default_object_bound": 64})
                    self.assertIsNone(response["cadence"])
                    self.assertEqual(response["verdict"], {"pass": True, "object_bound": 64})

    def test_packaged_override_runs_rss_protocol_without_cargo_or_sources(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            binary = root / "packaged-native-verify"
            binary.write_text(
                f"#!{sys.executable}\nimport json, sys\n"
                "assert sys.argv[1:] == [], sys.argv\n"
                "request = json.load(sys.stdin)\n"
                "op = request.get('operation')\n"
                "if op == 'rss-config':\n"
                "    print(json.dumps({'probe_slot': 0, 'default_object_bound': 64}))\n"
                "elif op == 'rss-cadence':\n"
                "    print(json.dumps({'error': 'too coarse' if request['cadence'] > 5000 else None}))\n"
                "elif op == 'rss-verdict':\n"
                "    print(json.dumps({'pass': True, 'object_bound': request.get('object_bound', 64)}))\n"
                "else:\n"
                "    raise AssertionError(op)\n")
            binary.chmod(0o755)
            with mock.patch.dict(os.environ, {"PSIV_NATIVE_VERIFY_BINARY": str(binary)}, clear=True), \
                    mock.patch.object(rust_helper, "source_inputs",
                                      side_effect=AssertionError("source lookup")), \
                    mock.patch.object(rust_helper, "target_dir",
                                      side_effect=AssertionError("cargo metadata")):
                self.assertEqual(native_verifier.prepare(), binary)
                self.assertEqual(native_verifier.verify({"operation": "rss-config"})["default_object_bound"], 64)
                for cadence, expected in ((2500, None), (25000, "too coarse")):
                    request = {"operation": "rss-cadence", "cadence": cadence}
                    self.assertEqual(native_verifier.verify(request)["error"], expected)
                self.assertEqual(native_verifier.verify({"operation": "rss-verdict"}),
                                 {"pass": True, "object_bound": 64})


class StartupTests(unittest.TestCase):
    def test_launcher_uses_the_verified_build_manifest(self):
        # psiv-gate's production_embeds suite follows the actual Rust module
        # graph, including cfg(test), include! and #[path] overrides.
        self.assertEqual(native_verifier.INPUTS,
                         native_verifier.load_inputs(native_verifier.ROOT))
        self.assertEqual(native_verifier.INPUTS, native_verifier.HELPER.inputs)

    def test_linked_dependency_changes_invalidate_cached_helper_and_irrelevant_files_do_not(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            expected = write_inputs(root, "v1")
            binary = root / "rust/target/rust-helpers/debug/psiv-native-verify"
            binary.parent.mkdir(parents=True)
            binary.touch()

            with mock.patch.dict(os.environ, {}, clear=True), \
                    mock.patch.object(rust_helper, "exchange", return_value=expected):
                self.assertEqual(rust_helper.resolve(native_verifier.HELPER, root), binary)

                # Every linked workspace crate's source, manifest, and production embed invalidates.
                for mutated in (
                    "rust/psiv-gate/src/supervise.rs",
                    "rust/psiv-gate/Cargo.toml",
                    "rust/psiv-compare/src/lib.rs",
                    "rust/psiv-compare/Cargo.toml",
                    "rust/psiv-exit-leaks/src/lib.rs",
                    "rust/psiv-exit-leaks/Cargo.toml",
                    "rust/psiv-oracle/src/host_binary/launch.rs",
                    "rust/psiv-oracle/Cargo.toml",
                    "rust/psiv-pack/src/png.rs",
                    "rust/psiv-pack/Cargo.toml",
                    "rust/psiv-core/src/replay/mod.rs",
                    "rust/psiv-core/Cargo.toml",
                    "rust/psiv-data/src/lib.rs",
                    "rust/psiv-data/Cargo.toml",
                    "rust/psiv-runtime/src/lib.rs",
                    "rust/psiv-runtime/Cargo.toml",
                    "tools/certify_flags.json",
                    "oracle/fixtures/battle_animation_remainder.json",
                ):
                    with self.subTest(mutated=mutated):
                        target = root / mutated
                        target.write_text("v2", encoding="utf-8")
                        self.assertIsNone(rust_helper.resolve(native_verifier.HELPER, root))
                        target.write_text("v1", encoding="utf-8")
                        self.assertEqual(rust_helper.resolve(native_verifier.HELPER, root), binary)

                # Irrelevant sources and private/cartridge data (including non-UTF-8 bytes) do not invalidate.
                for ignored, payload in (
                    ("rust/psiv-gate/src/main.rs", b"changed bin"),
                    ("rust/psiv-gate/src/gate.rs", b"changed gate"),
                    ("rust/psiv-gate/src/lock_cli/mod.rs", b"changed lock cli"),
                    ("rust/psiv-gate/commands.json", b"{}"),
                    ("rust/psiv-compare/src/main.rs", b"changed bin"),
                    ("rust/psiv-compare/src/bin/psiv-scene-loads.rs", b"changed bin"),
                    ("rust/psiv-compare/src/tests.rs", b"changed test"),
                    ("rust/psiv-exit-leaks/src/main.rs", b"changed bin"),
                    ("rust/psiv-oracle/src/main.rs", b"changed bin"),
                    ("rust/psiv-pack/src/main.rs", b"changed bin"),
                    ("rust/psiv-native-verify/src/tests.rs", b"changed test"),
                    ("rust/psiv-testkit/src/lib.rs", b"changed dev dep"),
                    ("rust/psiv-godot/src/lib.rs", b"changed unlinked crate"),
                    ("Phantasy Star IV (USA).md", b"\x80\xffprivate rom bytes"),
                    ("runtime-pack/manifest.json", b"\x80\xffprivate pack"),
                    ("reference/ps4disasm/ps4.asm", b"private disasm"),
                    ("saves/slot_1.sram", b"\x80\xffprivate save"),
                    ("oracle/frames/frame_1.png", b"\x89PNG\x00\xff"),
                    ("oracle/fixtures/battle_animation_art/enemy.png", b"\x89PNG\x00\xff"),
                ):
                    path = root / ignored
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(payload)
                self.assertEqual(rust_helper.resolve(native_verifier.HELPER, root), binary)

    def test_load_inputs_handles_packaged_tree_and_fails_closed_on_malformed_identity(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            self.assertEqual(native_verifier.load_inputs(root), ())
            identity = root / native_verifier.IDENTITY_SOURCE
            identity.parent.mkdir(parents=True)
            own = native_verifier.IDENTITY_SOURCE.as_posix()
            for entry in ("", "..", "/absolute", "a//b", "a/../b", "a/./b", "a\\b", "a:b",
                          "leading space", own):
                with self.subTest(entry=entry):
                    identity.write_text("".join(n + "\n" for n in sorted([own, entry])))
                    with self.assertRaises(ValueError):
                        native_verifier.load_inputs(root)
            for names in ([], ["incomplete"], [own, "a"]):
                identity.write_text("".join(n + "\n" for n in names))
                with self.assertRaises(ValueError):
                    native_verifier.load_inputs(root)
            identity.unlink()
            identity.with_name("Cargo.toml").touch()
            with self.assertRaises(FileNotFoundError):
                native_verifier.load_inputs(root)

    def test_sibling_import_guard_prefers_local_rust_helper_over_foreign_tools_package(self):
        with tempfile.TemporaryDirectory() as temp:
            foreign = Path(temp)
            foreign_tools = foreign / "tools"
            foreign_tools.mkdir()
            (foreign_tools / "__init__.py").write_text("", encoding="utf-8")
            (foreign_tools / "rust_helper.py").write_text(
                'raise AssertionError("foreign tools.rust_helper imported")\n',
                encoding="utf-8",
            )
            env = dict(os.environ, PYTHONPATH=str(foreign))
            script = (
                f"import sys; sys.path.insert(0, {str(native_verifier.ROOT / 'tools')!r})\n"
                "import native_verifier\n"
                "print(native_verifier.rust_helper.__file__)\n"
            )
            result = subprocess.run([sys.executable, "-c", script], env=env,
                                    capture_output=True, text=True, check=False)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(
                Path(result.stdout.strip()).resolve(),
                (native_verifier.ROOT / "tools/rust_helper.py").resolve(),
            )

    def test_absolute_launchers_do_not_load_another_checkouts_tools(self):
        with tempfile.TemporaryDirectory() as temp:
            foreign = Path(temp)
            foreign_tools = foreign / "tools"
            foreign_tools.mkdir()
            (foreign_tools / "__init__.py").write_text(
                'raise AssertionError("imported tools from the caller checkout")\n')
            for name in ("godot", "verify_native_tape", "verify_native_route",
                         "verify_native_flash_attack"):
                with self.subTest(name=name):
                    launcher = native_verifier.ROOT / f"tools/{name}.py"
                    args = ["run", "--help"] if name == "godot" else ["--help"]
                    result = subprocess.run(
                        [sys.executable, str(launcher), *args],
                        cwd=foreign, env=dict(os.environ, PYTHONPATH=temp),
                        capture_output=True, text=True, check=False,
                    )
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn("usage:", result.stdout)

    def test_stale_artifact_cannot_bypass_the_build_reservation(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            write_inputs(root, "new")
            binary = root / "rust/target/debug/psiv-native-verify"
            binary.parent.mkdir(parents=True)
            binary.touch()
            with mock.patch.dict(os.environ, {}, clear=True), mock.patch.object(native_verifier, "ROOT", root), \
                    mock.patch.object(rust_helper, "exchange", return_value={}) as identity, \
                    mock.patch("tools.heavy_lock.heavy_lock_path", return_value=root / "lock"), \
                    mock.patch("tools.heavy_lock.hold_heavy_lock", side_effect=SystemExit(2)) as hold:
                with self.assertRaisesRegex(ValueError, "missing or stale"):
                    native_verifier.prepare()
                self.assertIn(binary, identity.call_args.args)
                self.assertEqual(hold.call_args.kwargs["lock_class"], "build")

    def test_a_local_build_goes_to_the_helpers_target_and_is_reused(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            expected = write_inputs(root, "current")
            workspace = root / "rust/target"
            commands = []

            def cargo(command, **kwargs):
                commands.append(command)
                if command[0] != "cargo":  # the built verifier's identity
                    return subprocess.CompletedProcess(command, 0, json.dumps(expected), "")
                self.assertEqual(command[1], "build")
                binary = Path(command[command.index("--target-dir") + 1]) / "debug/psiv-native-verify"
                binary.parent.mkdir(parents=True)
                binary.touch()
                return subprocess.CompletedProcess(command, 0, json.dumps({
                    "reason": "compiler-artifact", "target": {"name": "psiv-native-verify"},
                    "executable": str(binary)}), "")

            with mock.patch.dict(os.environ, {}, clear=True), mock.patch.object(native_verifier, "ROOT", root), \
                    mock.patch("subprocess.run", side_effect=cargo), \
                    mock.patch("tools.heavy_lock.heavy_lock_path", return_value=root / "lock"), \
                    mock.patch("tools.heavy_lock.hold_heavy_lock", return_value=contextlib.nullcontext()):
                built = workspace / "rust-helpers/debug/psiv-native-verify"
                self.assertEqual(native_verifier.prepare(), built)
                builds = [command for command in commands if command[:2] == ["cargo", "build"]]
                self.assertEqual(len(builds), 1, commands)
                self.assertEqual(Path(builds[0][builds[0].index("--target-dir") + 1]),
                                 workspace / "rust-helpers")
                self.assertEqual(native_verifier.prepare(), built)
                self.assertEqual(len([c for c in commands if c[:2] == ["cargo", "build"]]), 1)

    def test_launchers_provision_the_verifier_before_handing_off_admission(self):
        for command, module, required, options in (
            ("route", verify_native_route, "--run-dir", []),
            ("route", verify_native_route, "--run-dir", ["--rss-bound-mb", "8"]),
            ("tape", verify_native_tape, "--tape", []),
            ("tape", verify_native_tape, "--tape", ["--rss-bound-mb", "8"]),
            ("tape", verify_native_tape, "--tape", ["--rss-probe-save", "unused"]),
        ):
            events = []

            def prepare():
                events.append("prepare")
                return Path(sys.executable)

            def handoff(binary, args):
                events.append("exec")
                self.assertEqual(args[1:4], [command, "--root", str(native_verifier.ROOT)])
                self.assertEqual(args[4:], arguments)
                raise SystemExit(0)

            arguments = [required, "unused", "--out", "unused", *options]
            with self.subTest(command=command, options=options), \
                    mock.patch.object(native_verifier, "prepare", side_effect=prepare), \
                    mock.patch("os.execv", side_effect=handoff), self.assertRaises(SystemExit):
                module.main(arguments)
            self.assertEqual(events, ["prepare", "exec"])
