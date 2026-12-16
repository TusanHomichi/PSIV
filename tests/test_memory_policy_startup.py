"""Resolve a current native verifier before handing off to a narrower reservation."""
import hashlib
import json
import os
import signal
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from tests.native_launcher import verifier_inputs
from tools import native_verifier, verify_native_route, verify_native_tape
from tools.gate_binary import GATE_BINARY_ENV, gate_binary, run_gate_command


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
        for lock_class in ("godot", "python"):
            with self.subTest(stale=stale, lock_class=lock_class), \
                    tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                target = root / "target"
                binary = target / "debug/psiv-native-verify"
                binary.parent.mkdir(parents=True)
                expected = verifier_inputs()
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
                for key in ("PSIV_HEAVY_LOCK_HELD", "PSIV_HEAVY_LOCK_CLASS", "PSIV_HEAVY_LOCK_SLOTS"):
                    env.pop(key, None)
                script = (
                    "import fcntl, json, os, sys; from tools import native_verifier as verifier\n"
                    "if os.environ['PSIV_HEAVY_LOCK_CLASS'] != sys.argv[1]:\n"
                    "    raise AssertionError('wrong narrow reservation')\n"
                    "with open(os.environ['PSIV_HEAVY_LOCK_HELD'], 'r') as lock:\n"
                    "    fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)\n"
                    "    fcntl.flock(lock, fcntl.LOCK_UN)\n"
                    "    try: fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)\n"
                    "    except BlockingIOError: pass\n"
                    "    else: raise AssertionError('missing shared reservation')\n"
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
                result = run_gate_command(
                    [gate, "lock", "run", "--class", lock_class, "--",
                     sys.executable, "-c", script, lock_class],
                    env=env, timeout=30,
                )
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
                    mock.patch.object(native_verifier, "ROOT", root / "no sources"), \
                    mock.patch("tools.gate_binary.gate_binary", side_effect=AssertionError("gate bootstrap")):
                self.assertEqual(native_verifier.prepare(), binary)
                self.assertEqual(native_verifier.verify({"operation": "rss-config"})["default_object_bound"], 64)
                for cadence, expected in ((2500, None), (25000, "too coarse")):
                    request = {"operation": "rss-cadence", "cadence": cadence}
                    self.assertEqual(native_verifier.verify(request)["error"], expected)
                self.assertEqual(native_verifier.verify({"operation": "rss-verdict"}),
                                 {"pass": True, "object_bound": 64})


class StartupTests(unittest.TestCase):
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


_CANCEL_OUTER = r"""
import fcntl, json, os, subprocess, sys, time
from pathlib import Path
spec = json.loads(sys.argv[1])
sys.path.insert(0, spec["root"])
from tools.gate_binary import become_subreaper, stop_descendants

# A failure may orphan the gate or its detached compiler. Adopt them only
# in this process and clean up *after* verifying they exited on their own.
become_subreaper()
code = ("import sys\n" f"sys.path.insert(0, {spec['root']!r})\n"
        "from tools import native_verifier\n"
        "try: print(native_verifier.prepare())\n"
        "except KeyboardInterrupt: sys.exit(130)\n")
proc = subprocess.Popen([sys.executable, "-I", "-c", code], cwd=spec["root"],
                        env=dict(os.environ), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
try:
    pids_file, deadline = Path(spec["pids_file"]), time.monotonic() + 20
    while not pids_file.exists():
        assert proc.poll() is None, f"python exited before Cargo: {proc.communicate()}"
        assert time.monotonic() < deadline, "fake Cargo did not start"
        time.sleep(0.02)
    pids = json.loads(pids_file.read_text())
    with open(spec["lock"], "r+") as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            pass
        else:
            raise AssertionError("build started without a reservation")
    proc.send_signal(spec["signum"])
    out, err = proc.communicate(timeout=20)
    assert proc.returncode == spec["expected_rc"], (proc.returncode, err)
    assert not out.strip(), f"prepare published {out!r}"
    deadline = time.monotonic() + 2
    while any(Path(f"/proc/{pid}").exists() for pid in pids) and time.monotonic() < deadline:
        time.sleep(0.02)
    assert not any(Path(f"/proc/{pid}").exists() for pid in pids), pids
    with open(spec["lock"], "r+") as handle:
        fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
    assert not Path(spec["verifier"]).exists(), "verifier was published"
finally:
    if proc.poll() is None:
        proc.kill()
        proc.wait(timeout=5)
    stop_descendants()
"""



class PrepareCancellationTests(unittest.TestCase):
    def test_cancelled_prepare_reaps_gate_cargo_and_stubborn_child_cleanly(self):
        gate = os.fspath(gate_binary())
        for signum, expected_rc in ((signal.SIGTERM, -signal.SIGTERM), (signal.SIGINT, 130)):
            with self.subTest(signum=signum), tempfile.TemporaryDirectory() as temp:
                base = Path(temp).resolve()
                target, saves = base / "target", base / "saves"
                target.mkdir()
                saves.mkdir()
                pids, ready = base / "pids.json", base / "ready"
                stubborn = base / "stubborn-child"
                stubborn.write_text(
                    "import os, signal, time\nfrom pathlib import Path\nos.setsid()\n"
                    "signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
                    "signal.signal(signal.SIGINT, signal.SIG_IGN)\n"
                    f"Path({str(ready)!r}).write_text('ready')\n"
                    "time.sleep(60)\n", encoding="utf-8")
                bin_dir = base / "bin"
                bin_dir.mkdir()
                cargo = bin_dir / "cargo"
                cargo.write_text(
                    f"#!{sys.executable}\nimport json, os, subprocess, sys, time\n"
                    "from pathlib import Path\n"
                    f"pids, ready = Path({str(pids)!r}), Path({str(ready)!r})\n"
                    f"child = subprocess.Popen([sys.executable, '-I', {str(stubborn)!r}])\n"
                    "deadline = time.monotonic() + 10\n"
                    "while not ready.exists():\n"
                    "    assert time.monotonic() < deadline and child.poll() is None\n"
                    "    time.sleep(0.01)\n"
                    "tmp = pids.with_suffix('.tmp')\n"
                    "tmp.write_text(json.dumps([os.getppid(), os.getpid(), child.pid]))\n"
                    "tmp.replace(pids)\n"
                    "child.wait()\n", encoding="utf-8")
                cargo.chmod(0o755)
                env = {k: v for k, v in os.environ.items() if not k.startswith("PSIV_")}
                env.update(
                    PATH=os.fspath(bin_dir) + os.pathsep + os.environ.get("PATH", ""),
                    **{GATE_BINARY_ENV: gate, "PSIV_HEAVY_LOCK": str(base / "heavy.lock"),
                       "CARGO_TARGET_DIR": str(target), "PSIV_SAVE_DIR": str(saves),
                       "PSIV_SETTINGS": str(base / "settings.json")})
                spec = {
                    "signum": int(signum), "expected_rc": expected_rc, "pids_file": str(pids),
                    "lock": str(base / "heavy.lock"),
                    "verifier": str(target / "rust-helpers/debug/psiv-native-verify"),
                    "root": str(native_verifier.ROOT),
                }
                result = subprocess.run(
                    [sys.executable, "-I", "-c", _CANCEL_OUTER, json.dumps(spec)],
                    cwd=str(base), env=env, capture_output=True, text=True, check=False, timeout=40)
                self.assertEqual(result.returncode, 0, result.stderr or result.stdout)
