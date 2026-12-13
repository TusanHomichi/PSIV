"""Unit tests for the temporary `tools/gate_binary.py` bootstrap.

Uses only Python stdlib and disposable fake Cargo scripts inside throwaway
worktrees (no real Cargo builds, no network, no private inputs).
"""

from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest

REPO_ROOT = Path(__file__).resolve().parents[1]
SOURCE_MODULE = REPO_ROOT / "tools" / "gate_binary.py"


def _write_executable(path: Path, body: str) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(body, encoding="utf-8")
    path.chmod(0o755)
    return path


def _make_worktree(
    parent: Path,
    name: str = "worktree",
    *,
    with_manifest: bool = True,
    main_rs: str = 'fn main() { println!("v1"); }\n',
) -> Path:
    root = parent / name
    (root / "tools").mkdir(parents=True, exist_ok=True)
    shutil.copy2(SOURCE_MODULE, root / "tools" / "gate_binary.py")
    (root / "tools" / "heavy_lock.py").write_text(
        'raise AssertionError("gate_binary must never import heavy_lock")\n', encoding="utf-8",
    )
    if with_manifest:
        (root / "rust" / "psiv-gate" / "src").mkdir(parents=True, exist_ok=True)
        (root / "rust" / "Cargo.toml").write_text(
            '[workspace]\nmembers = ["psiv-gate"]\n', encoding="utf-8",
        )
        (root / "rust" / "Cargo.lock").write_text("# fake lock\n", encoding="utf-8")
        (root / "rust" / "psiv-gate" / "Cargo.toml").write_text(
            '[package]\nname = "psiv-gate"\nversion = "0.1.0"\n', encoding="utf-8",
        )
        (root / "rust" / "psiv-gate" / "src" / "main.rs").write_text(main_rs, encoding="utf-8")
    return root


def _make_fake_cargo(
    bin_dir: Path, log_path: Path, *, extra_body: str = "", filename: str = "cargo",
) -> Path:
    body = f"""#!{sys.executable}
import hashlib, json, os, sys
from pathlib import Path

log_path = Path({str(log_path)!r})
argv = list(sys.argv)
record = {{
    "argv": argv,
    "cwd": os.getcwd(),
    "pid": os.getpid(),
    "env_target_dir": os.environ.get("CARGO_TARGET_DIR"),
    "env_build_target_dir": os.environ.get("CARGO_BUILD_TARGET_DIR"),
    "env_build_jobs": os.environ.get("CARGO_BUILD_JOBS"),
}}
{extra_body}
with log_path.open("a", encoding="utf-8") as handle:
    handle.write(json.dumps(record) + "\\n")

target_dir = Path(argv[argv.index("--target-dir") + 1])
manifest = Path(argv[argv.index("--manifest-path") + 1])
main_rs = manifest.parent / "psiv-gate" / "src" / "main.rs"
stamp = hashlib.sha256(main_rs.read_bytes()).hexdigest()[:12] if main_rs.is_file() else "none"
binary = target_dir / "debug" / "psiv-gate"
binary.parent.mkdir(parents=True, exist_ok=True)
binary.write_text("#!{sys.executable}\\nprint(" + repr(stamp) + ")\\n", encoding="utf-8")
binary.chmod(0o755)
print(json.dumps({{"reason": "compiler-artifact", "target": {{"kind": ["lib"], "name": "psiv_gate"}}, "executable": None}}))
print(json.dumps({{"reason": "compiler-artifact", "target": {{"kind": ["bin"], "name": "psiv-gate"}}, "executable": str(binary)}}))
print(json.dumps({{"reason": "build-finished", "success": True}}))
"""
    return _write_executable(bin_dir / filename, body)


def _read_log(log_path: Path) -> list[dict]:
    if not log_path.exists():
        return []
    return [json.loads(line) for line in log_path.read_text(encoding="utf-8").splitlines() if line.strip()]


def _run_python(code: str, *, cwd: Path, env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-I", "-c", code],
        cwd=str(cwd), env=env, capture_output=True, text=True, check=False, timeout=15,
    )


class GateBinaryTest(unittest.TestCase):
    def _run_blocking_cancel(self, base: Path, root: Path, proc_code: str, signum: int, expected_rc: int):
        pids_file = base / "pids.json"
        blocking_bin = base / "blocking-bin"
        _write_executable(
            blocking_bin / "cargo",
            f"""#!{sys.executable}
import json, os, subprocess, sys
from pathlib import Path

child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
Path({str(pids_file)!r}).write_text(json.dumps([os.getpid(), child.pid]) + "\\n", encoding="utf-8")
child.wait()
""",
        )
        proc = subprocess.Popen(
            [sys.executable, "-I", "-c", proc_code.format(root=str(root), bin_dir=str(blocking_bin))],
            cwd=str(base), env={"PATH": str(blocking_bin)},
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        try:
            deadline = time.monotonic() + 10
            while not (pids_file.exists() and pids_file.read_text(encoding="utf-8").endswith("\n")):
                self.assertLess(time.monotonic(), deadline, "fake cargo did not start")
                self.assertIsNone(proc.poll())
                time.sleep(0.02)
            cargo_pid, child_pid = json.loads(pids_file.read_text(encoding="utf-8"))
            proc.send_signal(signum)
            _, err = proc.communicate(timeout=15)
            self.assertEqual(proc.returncode, expected_rc, err)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)
        for pid in (cargo_pid, child_pid):
            with self.assertRaises(ProcessLookupError):
                os.kill(pid, 0)

    def test_packaged_override_works_without_cargo_or_source_and_never_persists(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base, with_manifest=False)
            pkg_a = _write_executable(base / "nix store/bin/psiv-gate-a", f"#!{sys.executable}\nprint('a')\n")
            pkg_b = _write_executable(base / "nix store/bin/psiv-gate-b", f"#!{sys.executable}\nprint('b')\n")
            link_a = base / "nix store/bin/psiv-gate-link"
            link_a.symlink_to(pkg_a)

            script = f"""
import json, os, sys
from pathlib import Path
from types import MappingProxyType

sys.path.insert(0, {str(root)!r})
from tools.gate_binary import GATE_BINARY_ENV, gate_binary

before = dict(os.environ)
assert gate_binary(MappingProxyType({{"PSIV_GATE_BINARY": {str(pkg_a)!r}, "PATH": ""}})) == Path({str(pkg_a)!r})
assert dict(os.environ) == before and GATE_BINARY_ENV not in os.environ
assert gate_binary({{"PSIV_GATE_BINARY": {str(link_a)!r}, "PATH": ""}}) == Path({str(link_a)!r})
assert gate_binary({{"PSIV_GATE_BINARY": "nix store/bin/psiv-gate-a", "PATH": ""}}) == Path({str(pkg_a)!r})
assert gate_binary({{"PSIV_GATE_BINARY": {str(pkg_b)!r}, "PATH": ""}}) == Path({str(pkg_b)!r})

os.environ["PSIV_GATE_BINARY"] = {str(pkg_a)!r}
try:
    assert gate_binary() == Path({str(pkg_a)!r})
finally:
    os.environ.pop("PSIV_GATE_BINARY", None)

try:
    gate_binary({{"PATH": ""}})
except ValueError as exc:
    print(json.dumps({{"missing_err": str(exc)}}))
else:
    raise AssertionError("override leaked into call without PSIV_GATE_BINARY")
"""
            res = _run_python(script, cwd=base, env={"PATH": ""})
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertIn("missing manifest", json.loads(res.stdout)["missing_err"])
            self.assertFalse((root / "rust" / "target").exists())

    def test_explicit_override_refusal_never_falls_back_to_cargo(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base)
            log_path, bin_dir = base / "cargo.log", base / "fake-bin"
            _make_fake_cargo(bin_dir, log_path)

            non_exec = base / "not-executable"
            non_exec.write_text("hello\n", encoding="utf-8")
            non_exec.chmod(0o644)
            a_dir = base / "a-dir"
            a_dir.mkdir()
            broken_link = base / "broken-link"
            broken_link.symlink_to(base / "does-not-exist")
            fifo = base / "a-fifo"
            os.mkfifo(fifo, 0o755)

            bad_values = [
                ("empty", ""), ("whitespace", "   \t\n"), ("missing", str(base / "missing")),
                ("directory", str(a_dir)), ("non_executable", str(non_exec)),
                ("broken_symlink", str(broken_link)), ("fifo", str(fifo)),
                ("bare_command_on_path", "cargo"),
            ]
            script = f"""
import json, sys
sys.path.insert(0, {str(root)!r})
from tools.gate_binary import gate_binary

errors = {{}}
for name, value in {bad_values!r}:
    try:
        gate_binary({{"PSIV_GATE_BINARY": value, "PATH": {str(bin_dir)!r}}})
    except ValueError as exc:
        errors[name] = str(exc)
    else:
        raise AssertionError(f"override case {{name}} was not refused")
print(json.dumps(errors))
"""
            res = _run_python(script, cwd=base, env={"PATH": str(bin_dir)})
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertEqual(set(json.loads(res.stdout)), {name for name, _ in bad_values})
            self.assertEqual(_read_log(log_path), [])

    def test_builds_only_psiv_gate_at_j1_in_worktree_target_ignoring_outer_target_dir(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base)
            other_cwd = base / "elsewhere"
            other_cwd.mkdir()
            outer_target, log_path, bin_dir = base / "outer-target", base / "cargo.log", base / "fake-bin"
            _make_fake_cargo(bin_dir, log_path)

            script = f"""
import sys
sys.path.insert(0, {str(root)!r})
from tools.gate_binary import gate_binary
print(gate_binary({{
    "PATH": {str(bin_dir)!r},
    "CARGO_TARGET_DIR": {str(outer_target)!r},
    "CARGO_BUILD_TARGET_DIR": {str(outer_target)!r},
    "CARGO_BUILD_JOBS": "8",
}}))
"""
            res = _run_python(script, cwd=other_cwd, env={"PATH": str(bin_dir)})
            self.assertEqual(res.returncode, 0, res.stderr)
            expected_target = root / "rust" / "target" / "psiv-gate"
            built = Path(res.stdout.strip())
            self.assertEqual(built, expected_target / "debug" / "psiv-gate")
            self.assertTrue(os.access(built, os.X_OK))
            self.assertFalse(outer_target.exists())

            calls = _read_log(log_path)
            self.assertEqual(len(calls), 1)
            call = calls[0]
            argv = call["argv"]
            self.assertEqual(argv[:2], [str(bin_dir / "cargo"), "build"])
            self.assertEqual(argv[argv.index("--manifest-path") + 1], str(root / "rust" / "Cargo.toml"))
            self.assertEqual(argv[argv.index("--target-dir") + 1], str(expected_target))
            self.assertIn("--locked", argv)
            self.assertIn("-j1", argv)
            self.assertEqual(argv[argv.index("-p") + 1], "psiv-gate")
            self.assertEqual(argv[argv.index("--bin") + 1], "psiv-gate")
            self.assertIn("--message-format=json-render-diagnostics", argv)
            self.assertEqual(call["cwd"], str(root))
            self.assertIsNone(call["env_target_dir"])
            self.assertIsNone(call["env_build_target_dir"])
            self.assertIsNone(call["env_build_jobs"])

    def test_spaces_and_shell_metacharacters_preserve_argument_boundaries(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base, name="wt with spaces & $HOME 'quote' ; echo nope")
            bin_dir = base / "bin with spaces & $USER"
            log_path = base / "cargo.log"
            _make_fake_cargo(bin_dir, log_path)
            packaged = _write_executable(
                base / "pkg dir $HOME 'q'" / "psiv gate bin", f"#!{sys.executable}\nprint('ok')\n",
            )

            script = f"""
import json, sys
sys.path.insert(0, {str(root)!r})
from tools.gate_binary import gate_binary
print(json.dumps({{
    "override": str(gate_binary({{"PSIV_GATE_BINARY": {str(packaged)!r}}})),
    "built": str(gate_binary({{"PATH": {str(bin_dir)!r}}})),
}}))
"""
            res = _run_python(script, cwd=base, env={"PATH": str(bin_dir)})
            self.assertEqual(res.returncode, 0, res.stderr)
            payload = json.loads(res.stdout)
            self.assertEqual(payload["override"], str(packaged))
            self.assertEqual(payload["built"], str(root / "rust/target/psiv-gate/debug/psiv-gate"))
            argv = _read_log(log_path)[0]["argv"]
            self.assertEqual(argv[0], str(bin_dir / "cargo"))
            self.assertEqual(argv[argv.index("--manifest-path") + 1], str(root / "rust/Cargo.toml"))
            self.assertEqual(argv[argv.index("--target-dir") + 1], str(root / "rust/target/psiv-gate"))

    def test_rustup_style_cargo_symlink_preserves_argv0_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base)
            log_path, bin_dir = base / "cargo.log", base / "fake-bin"
            dispatcher = _make_fake_cargo(
                bin_dir, log_path, filename="rustup-dispatcher",
                extra_body=(
                    'if Path(sys.argv[0]).name != "cargo":\n'
                    '    sys.stderr.write(f"wrong argv0: {sys.argv[0]}\\n")\n'
                    '    raise SystemExit(2)\n'
                ),
            )
            (bin_dir / "cargo").symlink_to(dispatcher)

            script = f"import sys; sys.path.insert(0, {str(root)!r}); from tools.gate_binary import gate_binary; print(gate_binary({{'PATH': {str(bin_dir)!r}}}))"
            res = _run_python(script, cwd=base, env={"PATH": str(bin_dir)})
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertEqual(Path(_read_log(log_path)[0]["argv"][0]).name, "cargo")

    def test_caches_within_process_and_rechecks_on_fresh_invocation(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base)
            log_path, bin_dir = base / "cargo.log", base / "fake-bin"
            _make_fake_cargo(bin_dir, log_path)

            script = f"""
import sys
sys.path.insert(0, {str(root)!r})
from tools.gate_binary import gate_binary

first = gate_binary({{"PATH": {str(bin_dir)!r}, "CARGO_TARGET_DIR": "/ignored/one"}})
second = gate_binary({{"PATH": {str(bin_dir)!r}, "CARGO_TARGET_DIR": "/ignored/two"}})
assert first == second
third = gate_binary({{"PATH": {str(bin_dir)!r}, "RUSTFLAGS": "-C debuginfo=0"}})
assert third == first
"""
            self.assertEqual(_run_python(script, cwd=base, env={"PATH": str(bin_dir)}).returncode, 0)
            self.assertEqual(len(_read_log(log_path)), 2)

            fresh = f"import sys; sys.path.insert(0, {str(root)!r}); from tools.gate_binary import gate_binary; print(gate_binary())"
            res = _run_python(fresh, cwd=base, env={"PATH": str(bin_dir)})
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertEqual(len(_read_log(log_path)), 3)

    def test_source_changes_and_deleted_binary_invalidate_in_process_cache(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base, main_rs='fn main() { println!("v1"); }\n')
            log_path, bin_dir = base / "cargo.log", base / "fake-bin"
            _make_fake_cargo(bin_dir, log_path)

            script = f"""
import os, subprocess, sys
from pathlib import Path

sys.path.insert(0, {str(root)!r})
from tools.gate_binary import gate_binary

env = {{"PATH": {str(bin_dir)!r}}}
main_rs = Path({str(root / "rust/psiv-gate/src/main.rs")!r})
extra_rs = main_rs.with_name("procfs.rs")
manifest = Path({str(root / "rust/Cargo.toml")!r})

b1 = gate_binary(env)
out1 = subprocess.check_output([str(b1)], text=True).strip()

# Edit with identical length and preserved mtime to prove content-based invalidation.
old = main_rs.stat()
main_rs.write_text('fn main() {{ println!("v2"); }}\\n', encoding="utf-8")
os.utime(main_rs, ns=(old.st_atime_ns, old.st_mtime_ns))
b2 = gate_binary(env)
assert subprocess.check_output([str(b2)], text=True).strip() != out1

extra_rs.write_text("pub fn helper() {{}}\\n", encoding="utf-8")
gate_binary(env)

manifest.write_text(manifest.read_text(encoding="utf-8") + "# touched\\n", encoding="utf-8")
gate_binary(env)

b2.unlink()
b5 = gate_binary(env)
assert b5.is_file() and os.access(b5, os.X_OK)
"""
            res = _run_python(script, cwd=base, env={"PATH": str(bin_dir)})
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertEqual(len(_read_log(log_path)), 5)

    def test_worktree_path_changes_use_separate_targets_and_manifests(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            wt_a, wt_b = _make_worktree(base, name="wt-a"), _make_worktree(base, name="wt-b")
            shared_outer, log_path, bin_dir = base / "shared-outer", base / "cargo.log", base / "fake-bin"
            _make_fake_cargo(bin_dir, log_path)

            def run_in(wt: Path) -> Path:
                code = (
                    f"import sys; sys.path.insert(0, {str(wt)!r}); "
                    f"from tools.gate_binary import gate_binary; "
                    f"print(gate_binary({{'PATH': {str(bin_dir)!r}, 'CARGO_TARGET_DIR': {str(shared_outer)!r}}}))"
                )
                proc = _run_python(code, cwd=base, env={"PATH": str(bin_dir)})
                self.assertEqual(proc.returncode, 0, proc.stderr)
                return Path(proc.stdout.strip())

            bin_a, bin_b = run_in(wt_a), run_in(wt_b)
            self.assertEqual(bin_a, wt_a / "rust/target/psiv-gate/debug/psiv-gate")
            self.assertEqual(bin_b, wt_b / "rust/target/psiv-gate/debug/psiv-gate")
            self.assertFalse(shared_outer.exists())

            wt_moved = base / "wt-moved"
            wt_a.rename(wt_moved)
            self.assertEqual(run_in(wt_moved), wt_moved / "rust/target/psiv-gate/debug/psiv-gate")
            calls = _read_log(log_path)
            self.assertEqual(len(calls), 3)
            self.assertEqual(
                calls[2]["argv"][calls[2]["argv"].index("--manifest-path") + 1],
                str(wt_moved / "rust/Cargo.toml"),
            )

    def test_supports_both_script_dir_and_package_imports_without_heavy_lock(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base)
            log_path, bin_dir = base / "cargo.log", base / "fake-bin"
            _make_fake_cargo(bin_dir, log_path)
            expected = root / "rust/target/psiv-gate/debug/psiv-gate"
            modes = {
                "script_dir": (
                    f"import sys; sys.path.insert(0, {str(root / 'tools')!r}); "
                    f"import gate_binary; b = gate_binary.gate_binary({{'PATH': {str(bin_dir)!r}}}); "
                    "assert 'heavy_lock' not in sys.modules and 'tools.heavy_lock' not in sys.modules; print(b)"
                ),
                "package": (
                    f"import sys; sys.path.insert(0, {str(root)!r}); "
                    f"from tools.gate_binary import gate_binary; b = gate_binary({{'PATH': {str(bin_dir)!r}}}); "
                    "assert 'heavy_lock' not in sys.modules and 'tools.heavy_lock' not in sys.modules; print(b)"
                ),
            }
            for label, code in modes.items():
                with self.subTest(mode=label):
                    res = _run_python(code, cwd=base, env={"PATH": str(bin_dir)})
                    self.assertEqual(res.returncode, 0, res.stderr)
                    self.assertEqual(Path(res.stdout.strip()), expected)

    def test_inaccessible_compiler_and_bad_cargo_outputs_fail_cleanly(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base)

            def expect_error(env: dict[str, str], snippet: str) -> None:
                code = (
                    f"import sys; sys.path.insert(0, {str(root)!r}); "
                    "from tools.gate_binary import gate_binary\n"
                    f"try:\n    gate_binary({env!r})\nexcept ValueError as exc:\n    print(exc)\n"
                    "else:\n    raise AssertionError('expected ValueError')\n"
                )
                res = _run_python(code, cwd=base, env=env)
                self.assertEqual(res.returncode, 0, res.stderr)
                self.assertIn(snippet, res.stdout)

            expect_error({"PATH": ""}, "cargo not found")
            self.assertFalse((root / "rust/target").exists())

            no_exec_bin = base / "no-exec-bin"
            no_exec_bin.mkdir()
            (no_exec_bin / "cargo").write_text("#!/bin/sh\n", encoding="utf-8")
            (no_exec_bin / "cargo").chmod(0o644)
            expect_error({"PATH": str(no_exec_bin)}, "cargo not found")
            self.assertFalse((root / "rust/target").exists())

            _write_executable(base / "bad-interp/cargo", "#!/nonexistent/psiv-missing-interpreter\n")
            expect_error({"PATH": str(base / "bad-interp")}, "failed to run cargo")

            _write_executable(
                base / "fail-bin/cargo",
                f"#!{sys.executable}\nimport sys\nsys.stderr.write('rustc broken\\n')\nraise SystemExit(101)\n",
            )
            expect_error({"PATH": str(base / "fail-bin")}, "(cargo exit 101): rustc broken")

            _write_executable(base / "non-json/cargo", f"#!{sys.executable}\nprint('not json')\n")
            expect_error({"PATH": str(base / "non-json")}, "non-JSON output")

            _write_executable(
                base / "no-art/cargo",
                f"#!{sys.executable}\nimport json\nprint(json.dumps({{'reason': 'build-finished', 'success': True}}))\n",
            )
            expect_error({"PATH": str(base / "no-art")}, "reported no psiv-gate executable")

            outside = _write_executable(base / "escaped-psiv-gate", f"#!{sys.executable}\nprint('escaped')\n")
            _write_executable(
                base / "outside-bin/cargo",
                f"#!{sys.executable}\nimport json\n"
                f"print(json.dumps({{'reason': 'compiler-artifact', 'target': {{'name': 'psiv-gate'}}, 'executable': {str(outside)!r}}}))\n",
            )
            expect_error({"PATH": str(base / "outside-bin")}, "outside")

            non_exec_art = root / "rust/target/psiv-gate/debug/psiv-gate"
            non_exec_art.parent.mkdir(parents=True, exist_ok=True)
            non_exec_art.write_text("not executable\n", encoding="utf-8")
            non_exec_art.chmod(0o644)
            _write_executable(
                base / "non-exec-art/cargo",
                f"#!{sys.executable}\nimport json\n"
                f"print(json.dumps({{'reason': 'compiler-artifact', 'target': {{'name': 'psiv-gate'}}, 'executable': {str(non_exec_art)!r}}}))\n",
            )
            expect_error({"PATH": str(base / "non-exec-art")}, "is not executable")

    def test_concurrent_starts_serialize_processes_and_deduplicate_threads(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base)
            log_path, events_path, active = base / "cargo.log", base / "events.log", base / "active.lock"
            bin_dir = base / "fake-bin"
            _make_fake_cargo(
                bin_dir, log_path,
                extra_body=f"""
import time
active, events = Path({str(active)!r}), Path({str(events_path)!r})
try:
    fd = os.open(active, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o644)
except FileExistsError:
    sys.stderr.write("overlapping cargo build detected\\n")
    raise SystemExit(99)
try:
    os.close(fd)
    with events.open("a", encoding="utf-8") as ef:
        ef.write(json.dumps(["start", os.getpid()]) + "\\n")
    time.sleep(0.15)
    with events.open("a", encoding="utf-8") as ef:
        ef.write(json.dumps(["end", os.getpid()]) + "\\n")
finally:
    active.unlink(missing_ok=True)
""",
            )

            proc_code = f"import sys; sys.path.insert(0, {str(root)!r}); from tools.gate_binary import gate_binary; print(gate_binary({{'PATH': {str(bin_dir)!r}}}))"
            procs = [
                subprocess.Popen(
                    [sys.executable, "-I", "-c", proc_code], cwd=str(base),
                    env={"PATH": str(bin_dir)}, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                )
                for _ in range(3)
            ]
            expected = root / "rust/target/psiv-gate/debug/psiv-gate"
            for proc in procs:
                out, err = proc.communicate(timeout=15)
                self.assertEqual(proc.returncode, 0, err)
                self.assertEqual(Path(out.strip()), expected)

            events = [json.loads(line) for line in events_path.read_text(encoding="utf-8").splitlines()]
            self.assertEqual(len(events), 6)
            for idx in range(0, 6, 2):
                self.assertEqual((events[idx][0], events[idx + 1][0]), ("start", "end"))
                self.assertEqual(events[idx][1], events[idx + 1][1])

            log_path.unlink()
            thread_code = f"""
import json, sys, threading
sys.path.insert(0, {str(root)!r})
from tools.gate_binary import gate_binary

results, errors, barrier = [], [], threading.Barrier(3)
def worker():
    try:
        barrier.wait(timeout=5)
        results.append(str(gate_binary({{"PATH": {str(bin_dir)!r}}})))
    except BaseException as exc:
        errors.append(repr(exc))

threads = [threading.Thread(target=worker) for _ in range(3)]
for t in threads: t.start()
for t in threads: t.join(timeout=15)
assert not errors, errors
print(json.dumps(results))
"""
            res = _run_python(thread_code, cwd=base, env={"PATH": str(bin_dir)})
            self.assertEqual(res.returncode, 0, res.stderr)
            self.assertEqual(json.loads(res.stdout), [str(expected)] * 3)
            self.assertEqual(len(_read_log(log_path)), 1)

    def test_sigterm_during_build_kills_cargo_process_group_and_releases_lock(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base)
            self._run_blocking_cancel(
                base, root,
                "import sys; sys.path.insert(0, {root!r}); from tools.gate_binary import gate_binary; "
                "gate_binary({{'PATH': {bin_dir!r}}})",
                signal.SIGTERM, -signal.SIGTERM,
            )
            good_bin, log_path = base / "good-bin", base / "cargo.log"
            _make_fake_cargo(good_bin, log_path)
            after = _run_python(
                f"import sys; sys.path.insert(0, {str(root)!r}); from tools.gate_binary import gate_binary; print(gate_binary({{'PATH': {str(good_bin)!r}}}))",
                cwd=base, env={"PATH": str(good_bin)},
            )
            self.assertEqual(after.returncode, 0, after.stderr)
            self.assertEqual(Path(after.stdout.strip()), root / "rust/target/psiv-gate/debug/psiv-gate")

    def test_custom_signal_handler_is_preserved_and_still_reaps_cargo(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base)
            self._run_blocking_cancel(
                base, root,
                "import signal, sys; sys.path.insert(0, {root!r}); from tools.gate_binary import gate_binary\n"
                "class CustomStop(BaseException): pass\n"
                "signal.signal(signal.SIGTERM, lambda *_: (_ for _ in ()).throw(CustomStop()))\n"
                "try:\n    gate_binary({{'PATH': {bin_dir!r}}})\nexcept CustomStop:\n    raise SystemExit(42)\n",
                signal.SIGTERM, 42,
            )

    def test_sigint_during_build_reaps_cargo_and_raises_keyboard_interrupt(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base)
            self._run_blocking_cancel(
                base, root,
                "import sys; sys.path.insert(0, {root!r}); from tools.gate_binary import gate_binary\n"
                "try:\n    gate_binary({{'PATH': {bin_dir!r}}})\nexcept KeyboardInterrupt:\n    raise SystemExit(130)\n",
                signal.SIGINT, 130,
            )

    @unittest.skipUnless(sys.platform == "linux", "Linux subreaper regression test")
    def test_cancellation_under_non_reaping_linux_subreaper_reaps_all_descendants(self):
        cases = [
            (
                "sigterm_default",
                "import sys; sys.path.insert(0, {root!r}); from tools.gate_binary import gate_binary; "
                "gate_binary({{'PATH': {bin_dir!r}}})",
                int(signal.SIGTERM),
                -int(signal.SIGTERM),
                False,
            ),
            (
                "sigint_keyboard_interrupt",
                "import sys; sys.path.insert(0, {root!r}); from tools.gate_binary import gate_binary\n"
                "try:\n    gate_binary({{'PATH': {bin_dir!r}}})\nexcept KeyboardInterrupt:\n    raise SystemExit(130)\n",
                int(signal.SIGINT),
                130,
                False,
            ),
            (
                "sigterm_custom_handler",
                "import signal, sys; sys.path.insert(0, {root!r}); from tools.gate_binary import gate_binary\n"
                "class CustomStop(BaseException): pass\n"
                "signal.signal(signal.SIGTERM, lambda *_: (_ for _ in ()).throw(CustomStop()))\n"
                "try:\n    gate_binary({{'PATH': {bin_dir!r}}})\nexcept CustomStop:\n    raise SystemExit(42)\n",
                int(signal.SIGTERM),
                42,
                False,
            ),
            (
                "sigterm_escaped_setsid_sigterm_ignoring_child",
                "import sys; sys.path.insert(0, {root!r}); from tools.gate_binary import gate_binary; "
                "gate_binary({{'PATH': {bin_dir!r}}})",
                int(signal.SIGTERM),
                -int(signal.SIGTERM),
                True,
            ),
        ]
        parent_script = """
import ctypes, json, os, subprocess, sys, time
from pathlib import Path

libc = ctypes.CDLL(None, use_errno=True)
libc.prctl.argtypes = [ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong]
libc.prctl.restype = ctypes.c_int
assert libc.prctl(36, 1, 0, 0, 0) == 0, f"prctl failed: {ctypes.get_errno()}"

spec = json.loads(sys.argv[1])
pids_file = Path(spec["pids_file"])
proc = subprocess.Popen(
    [sys.executable, "-I", "-c", spec["proc_code"]],
    cwd=spec["cwd"], env={"PATH": spec["bin_dir"]},
    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
)
try:
    deadline = time.monotonic() + 10
    while not (pids_file.exists() and pids_file.read_text(encoding="utf-8").endswith("\\n")):
        assert time.monotonic() < deadline, "fake cargo did not start"
        assert proc.poll() is None, f"proc exited early: {proc.returncode}"
        time.sleep(0.02)
    cargo_pid, child_pid = json.loads(pids_file.read_text(encoding="utf-8"))
    proc.send_signal(spec["signum"])
    _, err = proc.communicate(timeout=15)
    assert proc.returncode == spec["expected_rc"], f"rc={proc.returncode} expected={spec['expected_rc']} err={err}"
finally:
    if proc.poll() is None:
        proc.kill()
        proc.wait(timeout=5)

for pid in (cargo_pid, child_pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        pass
    else:
        raise AssertionError(f"descendant pid {pid} still exists under non-reaping subreaper")

try:
    adopted_pid, _ = os.waitpid(-1, os.WNOHANG)
except ChildProcessError:
    pass
else:
    raise AssertionError(f"outer non-reaping subreaper adopted orphan pid {adopted_pid}")
"""
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base)
            for label, proc_code, signum, expected_rc, escape_child in cases:
                with self.subTest(case=label):
                    case_dir = base / label
                    pids_file = case_dir / "pids.json"
                    bin_dir = case_dir / "bin"
                    if escape_child:
                        child_code = (
                            "import json, os, signal, time\n"
                            "from pathlib import Path\n"
                            "os.setsid()\n"
                            "signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
                            f"Path({str(pids_file)!r}).write_text(json.dumps([os.getppid(), os.getpid()]) + '\\n', encoding='utf-8')\n"
                            "time.sleep(60)\n"
                        )
                        cargo_body = (
                            f"#!{sys.executable}\n"
                            "import subprocess, sys\n"
                            f"child = subprocess.Popen([sys.executable, '-I', '-c', {child_code!r}])\n"
                            "child.wait()\n"
                        )
                    else:
                        cargo_body = (
                            f"#!{sys.executable}\n"
                            "import json, os, subprocess, sys\n"
                            "from pathlib import Path\n"
                            "child = subprocess.Popen([sys.executable, '-I', '-c', 'import time; time.sleep(60)'])\n"
                            f"Path({str(pids_file)!r}).write_text(json.dumps([os.getpid(), child.pid]) + '\\n', encoding='utf-8')\n"
                            "child.wait()\n"
                        )
                    _write_executable(bin_dir / "cargo", cargo_body)
                    spec = {
                        "pids_file": str(pids_file),
                        "proc_code": proc_code.format(root=str(root), bin_dir=str(bin_dir)),
                        "cwd": str(case_dir),
                        "bin_dir": str(bin_dir),
                        "signum": signum,
                        "expected_rc": expected_rc,
                    }
                    res = subprocess.run(
                        [sys.executable, "-I", "-c", parent_script, json.dumps(spec)],
                        cwd=str(base), capture_output=True, text=True, check=False, timeout=20,
                    )
                    self.assertEqual(res.returncode, 0, res.stderr or res.stdout)

    @unittest.skipUnless(sys.platform == "linux", "Linux subreaper policy check")
    def test_cancellation_preserves_caller_subreaper_signal_policy_and_unrelated_children(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            root = _make_worktree(base)
            pids_file = base / "pids.json"
            bin_dir = base / "blocking-bin"
            _write_executable(
                bin_dir / "cargo",
                f"""#!{sys.executable}
import json, os, subprocess, sys
from pathlib import Path

child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
Path({str(pids_file)!r}).write_text(json.dumps([os.getpid(), child.pid]) + "\\n", encoding="utf-8")
child.wait()
""",
            )
            script = f"""
import ctypes, json, os, signal, subprocess, sys, time
from pathlib import Path

sys.path.insert(0, {str(root)!r})
from tools.gate_binary import gate_binary

libc = ctypes.CDLL(None, use_errno=True)
def get_subreaper() -> int:
    val = ctypes.c_int(-1)
    assert libc.prctl(37, ctypes.byref(val), 0, 0, 0) == 0
    return val.value

assert get_subreaper() == 0
custom_hup = lambda *_: None
signal.signal(signal.SIGHUP, custom_hup)
assert signal.getsignal(signal.SIGTERM) is signal.SIG_DFL

done_child = subprocess.Popen([sys.executable, "-I", "-c", "raise SystemExit(7)"])
live_child = subprocess.Popen([sys.executable, "-I", "-c", "import time; time.sleep(60)"])
try:
    deadline = time.monotonic() + 5
    while True:
        stat_text = Path(f"/proc/{{done_child.pid}}/stat").read_text(encoding="utf-8")
        if stat_text[stat_text.rfind(")") + 2:].split()[0] == "Z":
            break
        assert time.monotonic() < deadline, "done_child did not reach zombie state"
        time.sleep(0.01)

    try:
        gate_binary({{"PATH": {str(bin_dir)!r}}})
    except KeyboardInterrupt:
        pass
    else:
        raise AssertionError("expected KeyboardInterrupt")

    assert get_subreaper() == 0, "caller subreaper flag changed"
    assert signal.getsignal(signal.SIGTERM) is signal.SIG_DFL, "SIGTERM handler changed"
    assert signal.getsignal(signal.SIGHUP) is custom_hup, "SIGHUP handler changed"
    assert done_child.wait(timeout=5) == 7, "unrelated exited child was consumed or corrupted"
    assert live_child.poll() is None, "unrelated live child was terminated"
finally:
    if live_child.poll() is None:
        live_child.terminate()
        live_child.wait(timeout=5)
    if done_child.poll() is None:
        done_child.wait(timeout=5)
"""
            proc = subprocess.Popen(
                [sys.executable, "-I", "-c", script],
                cwd=str(base), env={"PATH": str(bin_dir)},
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            )
            try:
                deadline = time.monotonic() + 10
                while not (pids_file.exists() and pids_file.read_text(encoding="utf-8").endswith("\n")):
                    self.assertLess(time.monotonic(), deadline, "fake cargo did not start")
                    self.assertIsNone(proc.poll())
                    time.sleep(0.02)
                cargo_pid, child_pid = json.loads(pids_file.read_text(encoding="utf-8"))
                proc.send_signal(signal.SIGINT)
                out, err = proc.communicate(timeout=15)
                self.assertEqual(proc.returncode, 0, err or out)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait(timeout=5)
            for pid in (cargo_pid, child_pid):
                with self.assertRaises(ProcessLookupError):
                    os.kill(pid, 0)


if __name__ == "__main__":
    unittest.main()
