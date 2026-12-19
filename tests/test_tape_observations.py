"""Thin-client tests for provisioning and invoking the Rust native verifier.

In a checkout the client resolves `psiv-native-verify` through
`psiv-gate helpers`; a packaged override bypasses that resolution. The
fixtures use executable stubs in temporary directories, with
absolute interpreter shebangs so an empty PATH still works.
"""
from __future__ import annotations

import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

from tests.test_gate_binary import _make_fake_cargo, _make_worktree, _read_log
from tools import gate_binary, native_verifier

OVERRIDE = "PSIV_NATIVE_VERIFY_BINARY"
GATE_ENV = "PSIV_GATE_BINARY"
PYTHON = os.path.abspath(sys.executable)


def _write_script(path: Path, lines: list[str]) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f"#!{PYTHON}\n" + "\n".join(lines) + "\n", encoding="utf-8")
    path.chmod(0o755)
    return path


def _make_process(base: Path, kind: str, *, stdout: str = "", stderr: str = "",
                  returncode: int = 0) -> tuple[Path, Path]:
    directory = base / f"fake {kind} tools"
    spec = base / f"{kind}-spec.json"
    log = base / f"{kind}-calls.jsonl"
    spec.write_text(
        json.dumps({"stdout": stdout, "stderr": stderr, "returncode": returncode}),
        encoding="utf-8",
    )
    record = ("record = {'argv': sys.argv}" if kind == "gate"
              else "record = {'argv': sys.argv, 'stdin': sys.stdin.read()}")
    executable = _write_script(directory / ("psiv-gate" if kind == "gate" else "psiv-native-verify"), [
        "import json, sys",
        "from pathlib import Path",
        f"spec = json.loads(Path({str(spec)!r}).read_text(encoding='utf-8'))",
        f"log = Path({str(log)!r})",
        record,
        "with log.open('a', encoding='utf-8') as handle:",
        "    handle.write(json.dumps(record) + '\\n')",
        "sys.stdout.write(spec['stdout'])",
        "sys.stderr.write(spec['stderr'])",
        "raise SystemExit(spec['returncode'])",
    ])
    return executable, log


def _make_gate(base: Path, **kwargs) -> tuple[Path, Path]:
    return _make_process(base, "gate", **kwargs)


def _make_verifier(base: Path, **kwargs) -> tuple[Path, Path]:
    kwargs.setdefault("stdout", "{}\n")
    return _make_process(base, "verifier", **kwargs)


def _gate_mapping(verifier: Path) -> str:
    return json.dumps({OVERRIDE: os.fspath(verifier)}) + "\n"


def _reads(path: Path) -> list[dict]:
    if not path.exists():
        return []
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()
            if line.strip()]


def _prepare_command(gate: Path) -> list[str]:
    return [os.fspath(gate), "helpers", "--root", os.fspath(native_verifier.ROOT),
            "psiv-native-verify"]


def _check_command(gate: Path) -> list[str]:
    return [os.fspath(gate), "helpers", "--root", os.fspath(native_verifier.ROOT),
            "--check", "psiv-native-verify"]


class NativeVerifierClient(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()

    def test_read_only_request_never_builds_its_gate(self):
        root = _make_worktree(self.base)
        log, tools = self.base / "cargo.log", self.base / "bin"
        _make_fake_cargo(tools, log)
        with mock.patch.object(gate_binary, "ROOT", root), \
                mock.patch.dict(os.environ, {"PATH": str(tools)}, clear=True):
            with self.assertRaises(ValueError):
                native_verifier.verify({"operation": "identity"})
            self.assertEqual(_read_log(log), [])
            prepared = gate_binary.gate_binary()
            self.assertEqual(gate_binary.gate_binary(allow_build=False), prepared)
            (root / "rust/psiv-gate/src/main.rs").write_text("new input", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "PSIV_GATE_BINARY"):
                native_verifier.verify({"operation": "identity"})
            self.assertEqual(len(_read_log(log)), 1)

    def test_prepare_resolves_verifier_through_gate_helpers_once(self):
        verifier, verifier_log = _make_verifier(self.base)
        gate, gate_log = _make_gate(self.base, stdout=_gate_mapping(verifier))
        with mock.patch.dict(
                os.environ, {"PATH": "", GATE_ENV: os.fspath(gate)}, clear=True):
            self.assertEqual(native_verifier.prepare(), verifier)
        calls = _reads(gate_log)
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0]["argv"], _prepare_command(gate))
        self.assertFalse(verifier_log.exists())

    def test_verify_checks_gate_then_sends_json_exchange(self):
        response = {"accepted": True, "items": [1, 2]}
        verifier, verifier_log = _make_verifier(
            self.base, stdout=json.dumps(response) + "\n")
        gate, gate_log = _make_gate(self.base, stdout=_gate_mapping(verifier))
        request = {"operation": "requests", "list": ["a", 2]}
        with mock.patch.dict(
                os.environ, {"PATH": "", GATE_ENV: os.fspath(gate)}, clear=True):
            self.assertEqual(native_verifier.verify(request), response)
        calls = _reads(gate_log)
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0]["argv"], _check_command(gate))
        exchanges = _reads(verifier_log)
        self.assertEqual(len(exchanges), 1)
        self.assertEqual(exchanges[0]["argv"][1:], [])
        self.assertEqual(json.loads(exchanges[0]["stdin"]), request)

    def test_verify_refuses_missing_or_stale_before_any_exchange(self):
        stderr = "psiv-gate helpers: missing or stale: psiv-native-verify\n"
        gate, gate_log = _make_gate(self.base, stderr=stderr, returncode=2)
        with mock.patch.dict(
                os.environ, {"PATH": "", GATE_ENV: os.fspath(gate)}, clear=True):
            with self.assertRaises(ValueError) as caught:
                native_verifier.verify({"operation": "requests"})
        message = str(caught.exception)
        self.assertIn("missing or stale", message)
        self.assertIn(stderr.strip(), message)
        calls = _reads(gate_log)
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0]["argv"], _check_command(gate))

    def test_stale_cleanup_failure_propagates_stderr_without_retry(self):
        stderr = ("psiv-gate helpers: cannot clean stale verifier: "
                  "cargo clean exit status: 7 (clean exploded)\n")
        gate, gate_log = _make_gate(self.base, stderr=stderr, returncode=2)
        with mock.patch.dict(
                os.environ, {"PATH": "", GATE_ENV: os.fspath(gate)}, clear=True):
            with self.assertRaises(ValueError) as caught:
                native_verifier.prepare()
        message = str(caught.exception)
        self.assertIn("cannot clean stale verifier", message)
        self.assertIn("clean exploded", message)
        calls = _reads(gate_log)
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0]["argv"], _prepare_command(gate))

    def test_invalid_json_handshake_error_before_validation_is_not_retried(self):
        stderr = ("psiv-gate helpers: built verifier answered with no JSON: {\n")
        gate, gate_log = _make_gate(self.base, stderr=stderr, returncode=2)
        with mock.patch.dict(
                os.environ, {"PATH": "", GATE_ENV: os.fspath(gate)}, clear=True):
            with self.assertRaises(ValueError) as caught:
                native_verifier.verify({"operation": "requests"})
        self.assertIn("answered with no JSON", str(caught.exception))
        calls = _reads(gate_log)
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0]["argv"], _check_command(gate))

    def test_invalid_gate_json_reply_refuses_before_exchange(self):
        gate, gate_log = _make_gate(self.base, stdout="{not json\n")
        with mock.patch.dict(
                os.environ, {"PATH": "", GATE_ENV: os.fspath(gate)}, clear=True):
            with self.assertRaises(ValueError):
                native_verifier.prepare()
            with self.assertRaises(ValueError):
                native_verifier.verify({"operation": "requests"})
        calls = _reads(gate_log)
        self.assertEqual(len(calls), 2)
        self.assertEqual(calls[0]["argv"], _prepare_command(gate))
        self.assertEqual(calls[1]["argv"], _check_command(gate))

    def test_verify_reports_verifier_exchange_errors(self):
        cases = (
            ("invalid JSON", {"stdout": "not json\n"}, None),
            ("non-zero exit", {"stdout": "", "stderr": "verifier exploded\n",
                               "returncode": 3}, "verifier exploded"),
        )
        for label, verifier_options, needle in cases:
            with self.subTest(label=label):
                base = self.base / label.replace(" ", "-")
                base.mkdir()
                verifier, verifier_log = _make_verifier(base, **verifier_options)
                gate, gate_log = _make_gate(base, stdout=_gate_mapping(verifier))
                with mock.patch.dict(
                        os.environ, {"PATH": "", GATE_ENV: os.fspath(gate)},
                        clear=True):
                    with self.assertRaises(ValueError) as caught:
                        native_verifier.verify({"operation": "requests"})
                if needle is not None:
                    self.assertIn(needle, str(caught.exception))
                self.assertEqual(len(_reads(gate_log)), 1)
                self.assertEqual(len(_reads(verifier_log)), 1)

    def test_packaged_override_bypasses_gate_without_sources_or_path(self):
        root = self.base / "empty checkout"
        root.mkdir()
        response = {"operation": "requests", "ok": True}
        verifier, verifier_log = _make_verifier(
            self.base, stdout=json.dumps(response) + "\n")
        request = {"operation": "requests"}
        env = {
            "PATH": "",
            GATE_ENV: os.fspath(self.base / "missing gate"),
            OVERRIDE: os.fspath(verifier),
        }
        with mock.patch.object(native_verifier, "ROOT", root), \
                mock.patch.dict(os.environ, env, clear=True):
            self.assertEqual(native_verifier.prepare(), verifier)
            self.assertFalse(verifier_log.exists())
            self.assertEqual(native_verifier.verify(request), response)
        exchanges = _reads(verifier_log)
        self.assertEqual(len(exchanges), 1)
        self.assertEqual(exchanges[0]["argv"][1:], [])
        self.assertEqual(json.loads(exchanges[0]["stdin"]), request)

    def test_packaged_override_rejects_non_executable_values(self):
        root = self.base / "empty checkout"
        root.mkdir()
        verifier, verifier_log = _make_verifier(self.base)
        gate, gate_log = _make_gate(self.base, stdout=_gate_mapping(verifier))
        non_executable = self.base / "not executable"
        non_executable.write_text("not executable\n", encoding="utf-8")
        non_executable.chmod(0o644)
        directory = self.base / "a directory"
        directory.mkdir()
        broken_link = self.base / "broken link"
        broken_link.symlink_to(self.base / "absent target")
        bad_values = {
            "empty": "",
            "whitespace": " \t\n",
            "missing": os.fspath(self.base / "missing verifier"),
            "directory": os.fspath(directory),
            "non-executable": os.fspath(non_executable),
            "broken-symlink": os.fspath(broken_link),
        }
        for label, value in bad_values.items():
            with self.subTest(label=label), \
                    mock.patch.object(native_verifier, "ROOT", root), \
                    mock.patch.dict(os.environ, {
                        "PATH": "",
                        GATE_ENV: os.fspath(gate),
                        OVERRIDE: value,
                    }, clear=True):
                with self.assertRaises(ValueError):
                    native_verifier.prepare()
                with self.assertRaises(ValueError):
                    native_verifier.verify({"operation": "requests"})
        self.assertEqual(_reads(gate_log), [])
        self.assertFalse(verifier_log.exists())


class CertificationRecipesTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # The suite prepares once for its workers. Standalone runs also
        # provision before issuing any check-only protocol requests.
        native_verifier.prepare()

    def test_oracle_tools_use_the_same_ship_and_scene_recipes_as_certification(self):
        names = ["ship-menu", "ending-elsydeon", "rykros-palette-cycle", "eclipse-torch-white"]
        plan = native_verifier.verify({"operation": "certification-plan"})
        rom, recipes = native_verifier.certification_recipes(*names)
        self.assertEqual(rom, plan["rom"])
        self.assertEqual(recipes, {pair["name"]: pair["recipe"] for pair in plan["pairs"]
                                   if pair["name"] in names})
        self.assertEqual(set(recipes), set(names))
        with self.assertRaises(ValueError):
            native_verifier.certification_recipes("title")
