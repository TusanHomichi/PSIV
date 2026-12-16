"""Behavior and AST wiring verdict tests for `tools/oracle_host.py`.

    PYTHONPATH=. python3 -m unittest tests.test_oracle_host_transport -v

Hermetic and zero-ROM: verifies provisioned `PSIV_ORACLE_BINARY` handling,
no-cargo Nix `PATH` discovery, fail-closed rejections, typed JSON RPC framing,
AST-verified Python launcher wiring, and real `psiv-oracle` manager verdicts
when a manager executable is available.
"""
from __future__ import annotations

import ast
import json
import os
from pathlib import Path
import shutil
import stat
import sys
import tempfile
import unittest
from unittest.mock import patch

from tools import oracle_host, rust_helper
from tools.repo_files import repo_files

ROOT = Path(__file__).resolve().parents[1]

PYTHON_LAUNCHERS = (
    "oracle/force/runs.py",
    "oracle/force/script_capture.py",
    "oracle/priority_openings.py",
    "oracle/reload_frames.py",
    "oracle/scene_loads.py",
    "oracle/ship_flight.py",
    "oracle/scripts/anim_sweep.py",
    "oracle/scripts/damage_census.py",
    "oracle/scripts/find_battle.py",
    "oracle/scripts/navigate.py",
    "oracle/scripts/sweep_encounter.py",
)

EXPECTED_HOST_CALLS = frozenset({"ensure", "ensure_once", "build"})
RETIRED_MODULES = frozenset({"oracle.host_binary", "oracle.build_host"})
RETIRED_NAMES = frozenset({"host_binary", "build_host"})


def _write_executable(path: Path, body: str) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(body, encoding="utf-8")
    path.chmod(0o755)
    return path


def _ast_legacy_imports(source: str) -> list[tuple[int, str]]:
    """Return `(lineno, description)` for any Python AST import of retired host modules."""
    tree = ast.parse(source)
    hits: list[tuple[int, str]] = []
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                if alias.name in RETIRED_MODULES:
                    hits.append((node.lineno, f"import {alias.name}"))
        elif isinstance(node, ast.ImportFrom):
            mod = node.module or ""
            if mod in RETIRED_MODULES:
                hits.append((node.lineno, f"from {mod} import ..."))
            elif mod == "oracle":
                for alias in node.names:
                    if alias.name in RETIRED_NAMES:
                        hits.append((node.lineno, f"from oracle import {alias.name}"))
    return hits


def _ast_launcher_uses_oracle_host(source: str) -> tuple[bool, set[str]]:
    """Verify via AST that `source` imports `oracle_host` and calls its entry points."""
    tree = ast.parse(source)
    aliases: set[str] = set()
    imported_funcs: set[str] = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                if alias.name in ("tools.oracle_host", "oracle_host"):
                    aliases.add(alias.asname or alias.name)
        elif isinstance(node, ast.ImportFrom):
            if node.module == "tools":
                for alias in node.names:
                    if alias.name == "oracle_host":
                        aliases.add(alias.asname or alias.name)
            elif node.module in ("tools.oracle_host", "oracle_host"):
                for alias in node.names:
                    if alias.name in EXPECTED_HOST_CALLS:
                        imported_funcs.add(alias.asname or alias.name)

    calls: set[str] = set()
    for node in ast.walk(tree):
        if not isinstance(node, ast.Call):
            continue
        func = node.func
        if isinstance(func, ast.Attribute) and isinstance(func.value, ast.Name):
            if func.value.id in aliases and func.attr in EXPECTED_HOST_CALLS:
                calls.add(func.attr)
        elif isinstance(func, ast.Name) and func.id in imported_funcs:
            calls.add(func.id)
    return bool(aliases or imported_funcs), calls


class ManagerResolutionCase(unittest.TestCase):
    """Override precedence, no-cargo Nix PATH discovery, and fail-closed checks."""

    def setUp(self):
        oracle_host._MANAGERS.clear()
        oracle_host._ENSURED.clear()

    def test_provisioned_override_is_honored_without_cargo_or_path(self):
        with tempfile.TemporaryDirectory() as tmp:
            exe = _write_executable(Path(tmp) / "psiv-oracle", "#!/bin/sh\nexit 0\n")
            env = {oracle_host.HELPER.override: str(exe), "PATH": ""}
            with patch.object(rust_helper, "provision", side_effect=AssertionError("cargo")):
                resolved = oracle_host.resolve_manager(ROOT, environ=env)
            self.assertEqual(resolved, exe)

    def test_invalid_override_fails_closed_without_falling_back_to_path_or_cargo(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bin_dir = root / "bin"
            _write_executable(bin_dir / "psiv-oracle", "#!/bin/sh\nexit 0\n")
            _write_executable(bin_dir / "cargo", "#!/bin/sh\nexit 0\n")
            non_exec = root / "not-executable"
            non_exec.write_text("#!/bin/sh\n", encoding="utf-8")
            non_exec.chmod(stat.S_IRUSR | stat.S_IWUSR)
            directory = root / "a-dir"
            directory.mkdir()

            bad_values = ("", "   ", str(root / "missing"), str(non_exec), str(directory))
            for raw in bad_values:
                with self.subTest(override=raw):
                    env = {oracle_host.HELPER.override: raw, "PATH": str(bin_dir)}
                    with patch.object(rust_helper, "provision", side_effect=AssertionError("cargo")):
                        with self.assertRaises(oracle_host.OracleHostError):
                            oracle_host.resolve_manager(ROOT, environ=env)

    def test_no_cargo_nix_path_discovery_finds_manager_on_path(self):
        with tempfile.TemporaryDirectory() as tmp:
            bin_dir = Path(tmp) / "nix-bin"
            exe = _write_executable(bin_dir / "psiv-oracle", "#!/bin/sh\nexit 0\n")
            env = {"PATH": str(bin_dir)}
            with patch.object(rust_helper, "provision", side_effect=AssertionError("cargo")):
                resolved = oracle_host.resolve_manager(ROOT, environ=env)
            self.assertEqual(resolved, exe)

    def test_no_cargo_and_no_manager_fails_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            empty_bin = Path(tmp) / "empty"
            empty_bin.mkdir()
            env = {"PATH": str(empty_bin)}
            with patch.object(rust_helper, "provision", side_effect=AssertionError("cargo")):
                with self.assertRaisesRegex(oracle_host.OracleHostError, "PSIV_ORACLE_BINARY"):
                    oracle_host.resolve_manager(ROOT, environ=env)

    def test_cargo_present_delegates_to_rust_helper_provision(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bin_dir = root / "bin"
            _write_executable(bin_dir / "cargo", "#!/bin/sh\nexit 0\n")
            built = _write_executable(root / "built" / "psiv-oracle", "#!/bin/sh\nexit 0\n")
            env = {"PATH": str(bin_dir)}
            with patch.object(
                rust_helper,
                "provision",
                return_value={oracle_host.HELPER.override: built},
            ) as provision:
                resolved = oracle_host.resolve_manager(root, environ=env)
            self.assertEqual(resolved, built)
            provision.assert_called_once_with(root.resolve(), [oracle_host.HELPER])


class TypedRpcTransportCase(unittest.TestCase):
    """Typed JSON RPC requests, responses, caching, and fail-closed parsing."""

    def setUp(self):
        oracle_host._MANAGERS.clear()
        oracle_host._ENSURED.clear()

    def test_ensure_build_fingerprint_and_ensure_once_over_fake_manager(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            log_file = root / "requests.jsonl"
            fake_manager = _write_executable(
                root / "fake-psiv-oracle",
                f"""#!{sys.executable}
import json, sys
assert sys.argv[1:] == ["rpc"], sys.argv
req = json.loads(sys.stdin.read())
with open({str(log_file)!r}, "a", encoding="utf-8") as handle:
    handle.write(json.dumps(req, sort_keys=True) + "\\n")
op = req["operation"]
if op == "ensure":
    print(json.dumps({{"path": "/tmp/ensured-host", "build_id": "a" * 64}}))
elif op == "build":
    print(json.dumps({{
        "binary": "/tmp/built-host",
        "fingerprint": "b" * 64,
        "source_count": 10,
        "summary": "host built: /tmp/built-host build-id " + "b" * 64 + " (10 sources)",
    }}))
elif op == "fingerprint":
    print(json.dumps({{"fingerprint": "c" * 64}}))
else:
    print(json.dumps({{"error": "bad op"}}))
    sys.exit(2)
""",
            )
            with patch.dict(os.environ, {oracle_host.HELPER.override: str(fake_manager)}):
                host = oracle_host.ensure(
                    binary=root / "b",
                    host_dir=root / "h",
                    no_rebuild=True,
                    root=root,
                )
                self.assertEqual(host, oracle_host.ResolvedHost(Path("/tmp/ensured-host"), "a" * 64))

                built = oracle_host.build(binary=root / "b", host_dir=root / "h", root=root)
                self.assertEqual(built.binary, Path("/tmp/built-host"))
                self.assertEqual(built.fingerprint, "b" * 64)
                self.assertEqual(built.source_count, 10)
                self.assertIn("build-id", built.summary)

                fp = oracle_host.fingerprint(host_dir=root / "h", root=root)
                self.assertEqual(fp, "c" * 64)

                # ensure_once caches per process until override changes
                self.assertEqual(oracle_host.ensure_once(root=root), Path("/tmp/ensured-host"))
                self.assertEqual(oracle_host.ensure_once(root=root), Path("/tmp/ensured-host"))

            recorded = [json.loads(line) for line in log_file.read_text(encoding="utf-8").splitlines()]
            self.assertEqual([r["operation"] for r in recorded], ["ensure", "build", "fingerprint", "ensure"])
            self.assertTrue(recorded[0]["no_rebuild"])
            self.assertEqual(recorded[0]["repo_root"], str(root.resolve()))

    def test_malformed_or_failed_rpc_answers_fail_closed(self):
        cases = (
            ("non_zero_json_error", 'print(\'{"error": "stale host"}\'); sys.exit(1)'),
            ("non_json_stdout", 'print("plain text")'),
            ("wrong_json_root", 'print("[]")'),
            ("missing_build_id", 'print(\'{"path": "/tmp/x"}\')'),
            ("wrong_field_type", 'print(\'{"path": 123, "build_id": "abc"}\')'),
            ("bool_source_count", 'print(\'{"binary":"/x","fingerprint":"a","source_count":true,"summary":"s"}\')'),
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, body in cases:
                with self.subTest(case=name):
                    mgr = _write_executable(
                        root / f"mgr-{name}",
                        f"#!{sys.executable}\nimport sys\n{body}\n",
                    )
                    with patch.dict(os.environ, {oracle_host.HELPER.override: str(mgr)}):
                        with self.assertRaises(oracle_host.OracleHostError):
                            if name == "bool_source_count":
                                oracle_host.build(root=root)
                            else:
                                oracle_host.ensure(root=root)


class LauncherAstWiringCase(unittest.TestCase):
    """AST checks: every Python launcher uses `oracle_host`, none import retired modules."""

    def test_every_python_launcher_imports_and_calls_oracle_host(self):
        for relative in PYTHON_LAUNCHERS:
            with self.subTest(launcher=relative):
                imported, calls = _ast_launcher_uses_oracle_host(
                    (ROOT / relative).read_text(encoding="utf-8")
                )
                self.assertTrue(imported, f"{relative} does not import tools.oracle_host")
                self.assertTrue(
                    calls & EXPECTED_HOST_CALLS,
                    f"{relative} does not call oracle_host.ensure/ensure_once/build",
                )

    def test_no_tracked_python_file_imports_retired_host_modules(self):
        offenders: list[str] = []
        for relative in repo_files(ROOT, ("*.py",)):
            source = (ROOT / relative).read_text(encoding="utf-8", errors="replace")
            for lineno, desc in _ast_legacy_imports(source):
                offenders.append(f"{relative}:{lineno}: {desc}")
        self.assertEqual(offenders, [])

    def test_negative_control_ast_catches_retired_imports_and_unwired_launchers(self):
        self.assertEqual(
            _ast_legacy_imports("from oracle import host_binary\nimport oracle.build_host\n"),
            [(1, "from oracle import host_binary"), (2, "import oracle.build_host")],
        )
        imported, calls = _ast_launcher_uses_oracle_host("import subprocess\nsubprocess.run(['x'])\n")
        self.assertFalse(imported)
        self.assertEqual(calls, set())

    def test_transport_module_duplicates_no_hashing_or_locking_policy(self):
        tree = ast.parse((ROOT / "tools/oracle_host.py").read_text(encoding="utf-8"))
        imported_modules = set()
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                imported_modules.update(alias.name for alias in node.names)
            elif isinstance(node, ast.ImportFrom) and node.module:
                imported_modules.add(node.module)
        self.assertTrue(imported_modules.isdisjoint({"hashlib", "fcntl"}))


def _find_prebuilt_manager() -> Path | None:
    env_bin = os.environ.get(oracle_host.HELPER.override)
    if env_bin and Path(env_bin).is_file():
        return Path(env_bin)
    on_path = shutil.which(oracle_host.HELPER.bin_name)
    if on_path:
        return Path(on_path)
    # Direct, standalone test runs may have only a plain workspace build.
    workspace = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "rust/target")).resolve()
    for base in (workspace / "rust-helpers", workspace):
        for profile in ("debug", "release"):
            candidate = base / profile / oracle_host.HELPER.bin_name
            if candidate.is_file() and os.access(candidate, os.X_OK):
                return candidate
    return None


class RealManagerVerdictCase(unittest.TestCase):
    """End-to-end Python -> `psiv-oracle rpc` verdict against synthetic sources."""

    def test_real_manager_builds_ensures_and_refuses_stale_via_rpc(self):
        manager = _find_prebuilt_manager()
        if manager is None:
            self.skipTest("no prebuilt psiv-oracle available (provision via PSIV_ORACLE_BINARY)")
        oracle_host._MANAGERS.clear()
        oracle_host._ENSURED.clear()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            host_dir = root / "oracle/host"
            host_dir.mkdir(parents=True)
            for name in (
                "psiv_oracle.c", "core_options.c", "frame_dump.c", "ram_patch.c",
                "ram_dump.c", "core_vdp.c", "rng_trace.c", "pc_trace.c",
                "state_dump.c", "tape.c",
            ):
                (host_dir / name).write_text(f"/* {name} */\n", encoding="utf-8")
            fake_cc = _write_executable(
                root / "fake_cc.sh",
                """#!/bin/sh
set -eu
build_id="unknown"
out=""
while [ $# -gt 0 ]; do
    case "$1" in
        -DPSIV_ORACLE_BUILD_ID=*)
            build_id=${1#-DPSIV_ORACLE_BUILD_ID=}
            build_id=${build_id#\\"}
            build_id=${build_id%\\"}
            ;;
        -o)
            shift
            out=$1
            ;;
    esac
    shift
done
printf '#!/bin/sh\\nif [ "${1:-}" = "--build-id" ]; then printf "%%s\\\\n" "%s"; fi\\n' "$build_id" >"$out"
chmod +x "$out"
""",
            )
            binary = root / "oracle/bin/synthetic-host"
            env = {oracle_host.HELPER.override: str(manager)}
            with patch.dict(os.environ, env):
                os.environ.pop("PSIV_ORACLE_NO_REBUILD", None)
                fp = oracle_host.fingerprint(host_dir=host_dir, root=root)
                self.assertEqual(len(fp), 64)

                # Refuses missing binary when no_rebuild=True
                with self.assertRaisesRegex(oracle_host.OracleHostError, fp):
                    oracle_host.ensure(
                        binary=binary, host_dir=host_dir, cc=fake_cc, no_rebuild=True, root=root
                    )
                self.assertFalse(binary.exists())

                # Builds and verifies through real `psiv-oracle rpc`
                built = oracle_host.build(binary=binary, host_dir=host_dir, cc=fake_cc, root=root)
                self.assertEqual((built.binary, built.fingerprint, built.source_count), (binary, fp, 10))

                # Ensures fresh binary cleanly
                ensured = oracle_host.ensure(
                    binary=binary, host_dir=host_dir, cc=fake_cc, no_rebuild=True, root=root
                )
                self.assertEqual(ensured, oracle_host.ResolvedHost(binary, fp))

                # Mutating a source makes the binary stale: refused when no_rebuild=True, rebuilt otherwise
                (host_dir / "tape.c").write_text("/* tape.c modified */\n", encoding="utf-8")
                fp2 = oracle_host.fingerprint(host_dir=host_dir, root=root)
                self.assertNotEqual(fp2, fp)
                with self.assertRaises(oracle_host.OracleHostError) as stale:
                    oracle_host.ensure(
                        binary=binary, host_dir=host_dir, cc=fake_cc, no_rebuild=True, root=root
                    )
                self.assertIn(fp, str(stale.exception))
                self.assertIn(fp2, str(stale.exception))

                rebuilt = oracle_host.ensure(
                    binary=binary, host_dir=host_dir, cc=fake_cc, root=root
                )
                self.assertEqual(rebuilt, oracle_host.ResolvedHost(binary, fp2))


if __name__ == "__main__":
    unittest.main()
