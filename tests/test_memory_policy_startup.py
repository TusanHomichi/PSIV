"""Policy prerequisites are resolved before narrow heavy reservations."""
import contextlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from tools import memory_policy, verify_native_route, verify_native_tape
from tools.heavy_lock import GODOT, PYTHON, hold_heavy_lock


def write_inputs(root, text):
    """Each memory-policy build input under `root`, holding `text`: what a build there reports."""
    for name in memory_policy.BUILD_INPUTS:
        (root / name).parent.mkdir(parents=True, exist_ok=True)
        (root / name).write_text(text)
    return {name: text for name in memory_policy.BUILD_INPUTS}


def policy_cache():
    """The process's cached policy, emptied for the block and put back after it."""
    stack = contextlib.ExitStack()
    for name in ("_policy_binary", "_policy_inputs", "_policy_stat"):
        stack.enter_context(mock.patch.object(memory_policy, name, None))
    return stack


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

    def check_artifact(self, stale=None):
        for lock_class in (GODOT, PYTHON):
            with self.subTest(stale=stale, lock_class=lock_class), \
                    tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                target = root / "target"
                binary = target / "debug/psiv-native-verify"
                binary.parent.mkdir(parents=True)
                expected = memory_policy._inputs(memory_policy.ROOT)
                if stale:
                    expected[f"rust/psiv-native-verify/src/{stale}"] = "old source"
                binary.write_text(
                    f"#!{sys.executable}\nimport json, sys\n"
                    "assert sys.argv[1:] == [], sys.argv\n"
                    f"identity = {expected!r}\n"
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
                cargo.write_text(f"#!{sys.executable}\nimport json, sys\n"
                                 "assert sys.argv[1] == 'metadata', sys.argv\n"
                                 f"print(json.dumps({{'target_directory': {str(target)!r}}}))\n")
                cargo.chmod(0o755)
                env = dict(os.environ, PATH=str(root) + os.pathsep + os.environ["PATH"])
                env.pop("PSIV_NATIVE_VERIFY_BINARY", None)
                lock = root / "heavy.lock"
                env["PSIV_HEAVY_LOCK"] = str(lock)
                env.pop("PSIV_HEAVY_LOCK_HELD", None)
                script = (
                    "import json; from tools import memory_policy as mp\n"
                    "out = {}\n"
                    "try:\n"
                    "    out['config'] = mp.rss_config()\n"
                    "    out['cadence'] = mp.cadence_error(2500)\n"
                    "except ValueError as err:\n"
                    "    out['error'] = str(err)\n"
                    "out['verdict'] = mp.rss_verdict([], 5000, 16.0)\n"
                    "print(json.dumps(out))\n"
                )
                with hold_heavy_lock(lock, environ=env, lock_class=lock_class):
                    result = subprocess.run([sys.executable, "-c", script], env=env,
                                            capture_output=True, text=True, check=False)
                self.assertEqual(result.returncode, 0, result.stderr)
                response = json.loads(result.stdout)
                if stale:
                    self.assertIn("missing or stale", response["error"])
                    self.assertFalse(response["verdict"]["pass"])
                    self.assertIn("missing or stale", response["verdict"]["reason"])
                else:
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
                    policy_cache(), \
                    mock.patch.object(memory_policy, "_inputs",
                                      side_effect=AssertionError("source lookup")), \
                    mock.patch.object(memory_policy, "_workspace",
                                      side_effect=AssertionError("cargo metadata")):
                verify_native_tape.prepare_memory_policy()
                self.assertEqual(memory_policy.rss_config()["default_object_bound"], 64)
                self.assertIsNone(memory_policy.cadence_error(2500))
                self.assertEqual(memory_policy.cadence_error(25000), "too coarse")
                self.assertEqual(memory_policy.rss_verdict([], 5000, 16.0),
                                 {"pass": True, "object_bound": 64})

    def test_missing_cadence_result_is_not_a_valid_sampling_interval(self):
        for reply in ({}, {"error": 0}, [], False):
            with self.subTest(reply=reply), \
                    mock.patch.object(memory_policy, "_resolve", return_value=Path("unused")), \
                    mock.patch.object(memory_policy.rust_helper, "exchange", return_value=reply):
                with self.assertRaises(ValueError):
                    memory_policy.cadence_error(500)

    def test_wrong_protocol_never_approves_a_capture(self):
        for reply in ({"pass": 1}, {"pass": "true"}, {}, {"error": "unknown operation"}, []):
            with self.subTest(reply=reply), \
                    mock.patch.object(memory_policy, "_resolve", return_value=Path("unused")), \
                    mock.patch.object(memory_policy.rust_helper, "exchange", return_value=reply):
                verdict = memory_policy.rss_verdict([], 5000, 16.0)
                self.assertIs(verdict["pass"], False)
                self.assertTrue(verdict["reason"])


class StartupTests(unittest.TestCase):
    def test_identity_covers_every_policy_source_file(self):
        source = memory_policy.ROOT / "rust/psiv-native-verify/src"
        expected = {str(path.relative_to(memory_policy.ROOT))
                    for path in source.rglob("*.rs") if path.name != "tests.rs"}
        declared = {name for name in memory_policy.BUILD_INPUTS if name.endswith(".rs")}
        self.assertEqual(declared, expected)

    def test_stale_artifact_cannot_bypass_the_build_reservation(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            write_inputs(root, "new")
            binary = root / "debug/psiv-native-verify"
            binary.parent.mkdir()
            binary.touch()
            metadata = subprocess.CompletedProcess([], 0, json.dumps({"target_directory": temp}), "")
            with mock.patch.dict(os.environ, {}, clear=True), policy_cache(), \
                    mock.patch("subprocess.run", return_value=metadata), \
                    mock.patch("tools.heavy_lock.heavy_lock_path", return_value=root / "lock"), \
                    mock.patch("tools.heavy_lock.hold_heavy_lock", side_effect=SystemExit(2)) as hold:
                with self.assertRaisesRegex(ValueError, "missing or stale"):
                    memory_policy._resolve(root)
                self.assertEqual(hold.call_args.kwargs["lock_class"], "build")

    def test_a_local_build_goes_to_the_helpers_target_and_is_reused(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            expected = write_inputs(root, "current")
            workspace = root / "target"
            commands = []

            def cargo(command, **kwargs):
                commands.append(command)
                if command[0] != "cargo":  # the built policy's identity
                    return subprocess.CompletedProcess(command, 0, json.dumps(expected), "")
                if command[1] == "metadata":
                    return subprocess.CompletedProcess(command, 0, json.dumps(
                        {"target_directory": str(workspace)}), "")
                binary = Path(command[command.index("--target-dir") + 1]) / "debug/psiv-native-verify"
                binary.parent.mkdir(parents=True)
                binary.touch()
                return subprocess.CompletedProcess(command, 0, json.dumps({
                    "reason": "compiler-artifact", "target": {"name": "psiv-native-verify"},
                    "executable": str(binary)}), "")

            with mock.patch.dict(os.environ, {}, clear=True), policy_cache(), \
                    mock.patch("subprocess.run", side_effect=cargo), \
                    mock.patch("tools.heavy_lock.heavy_lock_path", return_value=root / "lock"), \
                    mock.patch("tools.heavy_lock.hold_heavy_lock", return_value=contextlib.nullcontext()):
                built = workspace / "rust-helpers/debug/psiv-native-verify"
                self.assertEqual(memory_policy._resolve(root), built)
                builds = [command for command in commands if command[:2] == ["cargo", "build"]]
                self.assertEqual(len(builds), 1, commands)
                self.assertEqual(Path(builds[0][builds[0].index("--target-dir") + 1]),
                                 workspace / "rust-helpers")
                with mock.patch.object(memory_policy, "_policy_binary", None):  # a fresh process
                    self.assertEqual(memory_policy._resolve(root), built)
                self.assertEqual(len([c for c in commands if c[:2] == ["cargo", "build"]]), 1)

    def test_tape_and_route_prepare_before_their_godot_hold(self):
        for module, operation, argv, hook in (
            (verify_native_tape, "replay", ["--tape", "unused", "--out", "unused", "--rss-bound-mb", "8"],
             "prepare_memory_policy"),
            (verify_native_tape, "replay", ["--tape", "unused", "--out", "unused", "--rss-probe-save", "unused"],
             "prepare_memory_policy"),
            (verify_native_route, "verify_route", ["--run-dir", "unused", "--out", "unused", "--rss-bound-mb", "8"],
             "prepare_memory_policy"),
            (verify_native_tape, "replay", ["--tape", "unused", "--out", "unused"],
             "prepare_native_verifier"),
            (verify_native_route, "verify_route", ["--run-dir", "unused", "--out", "unused"],
             "prepare_native_verifier"),
        ):
            events = []
            def prepare():
                events.append("prepare")
            def hold(*args, **kwargs):
                events.append("hold")
                return mock.MagicMock()
            with self.subTest(module=module.__name__, hook=hook), \
                    mock.patch.object(verify_native_tape, hook, side_effect=prepare), \
                    mock.patch.object(verify_native_tape, "hold_heavy_lock", side_effect=hold), \
                    mock.patch.object(module, operation, return_value=0):
                self.assertEqual(module.main(argv), 0)
            self.assertEqual(events, ["prepare", "hold"])
