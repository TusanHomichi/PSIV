"""The glue between Python tools and the small Rust helpers they run.

Python uses four executables. The native verifier, memory policy, and run-root
snapshot/preparation bridge share `psiv-native-verify` (`tools/native_verifier.py`,
`tools/memory_policy.py`, and `tools/godot.py`). `tools/godot.py` also calls the
exit-leak scanner (`psiv-exit-leaks`). The scene registry reader
(`SCENE_LOADS` here) calls `psiv-compare`'s `psiv-scene-loads` for the
`scene-scope` data that `oracle/sweep/route_abilities.py` reads.
`tools/oracle_host.py` calls `psiv-oracle` for headless oracle host builds
and freshness checks.

Each caller declares its `Helper`. This module reads a helper's source inputs for its
identity handshake, finds or builds its executable, and runs one JSON
request/answer exchange.

`provision` hands back each helper's executable. A `PSIV_*_BINARY` override
(a Nix or release build) is used as given. A helper with an identity handshake
reuses the first build that answers with its current inputs. Every other
helper goes to one Cargo run, which is the freshness check for a helper
without a handshake. That run builds into `rust-helpers/` under the Cargo
target directory (`HELPER_TARGET`). It never waits on Cargo's lock on the
workspace target, which the gate's Rust lane holds, and its stale-output
cleanup never deletes a workspace test executable. The Python suite provisions
all of them once before its workers start (tools/py_suite.py).

A failed Cargo build or a helper that exits non-zero is reported with its own
output, before anything is parsed as JSON, so a compile error or a crash is
never masked by the `JSONDecodeError` of reading its stdout as an answer.
Every failure is a `ValueError`.
"""
from __future__ import annotations

from contextlib import nullcontext
from dataclasses import dataclass
from functools import lru_cache
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

#: The helpers' own target, under the Cargo target directory.
HELPER_TARGET = "rust-helpers"


@dataclass(frozen=True)
class Helper:
    """A Rust helper: its Cargo package, whose binary has the same name; the
    variable that names a prebuilt one; what errors call it; and the source
    inputs it reports from its identity handshake. When `inputs` is empty,
    the helper has no handshake."""
    package: str
    override: str
    what: str
    inputs: tuple[str, ...] = ()
    binary: str | None = None

    @property
    def bin_name(self) -> str:
        return self.binary or self.package

    @property
    def executable(self) -> str:
        return self.bin_name + (".exe" if os.name == "nt" else "")


#: The compiled scene registry (`psiv-compare`, bin `psiv-scene-loads`,
#: `scene-scope`): every
#: registered scene's module, static, name, event and the maps and event
#: battles it loads and starts, read off the compiled ops with no ROM.
SCENE_LOADS = Helper("psiv-compare", "PSIV_SCENE_LOADS_BINARY", "scene registry reader",
                     binary="psiv-scene-loads")


@lru_cache(maxsize=None)
def _scene_loads(root: Path, mode: str) -> tuple[dict, ...]:
    """A `psiv-scene-loads` listing, read once per process (the tables are
    compiled in)."""
    binary = provision(root, [SCENE_LOADS])[SCENE_LOADS.override]
    run = subprocess.run([str(binary), mode], capture_output=True, text=True, check=False)
    if run.returncode:
        raise ValueError(f"{SCENE_LOADS.what} {mode} failed (exit {run.returncode}): "
                         + _output_text(run.stdout, run.stderr))
    return tuple(json.loads(run.stdout))


def scene_scope(root: Path) -> tuple[dict, ...]:
    """`psiv-scene-loads scene-scope`: every registered scene, in `SCENES`
    order, with what it loads and starts."""
    return _scene_loads(root, "scene-scope")


def source_inputs(root: Path, names) -> dict[str, str]:
    """SHA-256 of each input, including its original bytes and line endings."""
    return {name: hashlib.sha256((root / name).read_bytes()).hexdigest() for name in names}


def target_dir(root: Path) -> Path:
    """The workspace's Cargo target directory: `CARGO_TARGET_DIR`, else rust/target."""
    return Path(os.environ.get("CARGO_TARGET_DIR", root / "rust/target")).resolve()


def helper_target_dir(root: Path, workspace: Path | None = None) -> Path:
    """Where helpers build: `HELPER_TARGET` under `workspace` (default `target_dir`)."""
    return (target_dir(root) if workspace is None else workspace) / HELPER_TARGET


def candidates(helper: Helper, root: Path, workspace: Path | None = None) -> list[Path]:
    """Where a build of `helper` may be, in the order they are tried: the
    helper target, then the workspace target (a plain `cargo build -p`),
    debug before release."""
    workspace = target_dir(root) if workspace is None else workspace
    return [base / profile / helper.executable for base in (workspace / HELPER_TARGET, workspace)
            for profile in ("debug", "release")]


def _output_text(stdout: str, stderr: str) -> str:
    """What a failed run said: a helper's JSON `error` when it wrote one,
    otherwise its stderr, otherwise its stdout."""
    try:
        answer = json.loads(stdout)
    except ValueError:
        answer = None
    if isinstance(answer, dict) and isinstance(answer.get("error"), str):
        return answer["error"]
    return stderr.strip() or stdout.strip()


def exchange(binary: Path, request: dict, what: str, args: tuple[str, ...] = ()):
    """Send `request` to `binary` as JSON on stdin; returns its JSON answer."""
    run = subprocess.run([str(binary), *args], input=json.dumps(request),
                         capture_output=True, text=True, check=False)
    if run.returncode:
        raise ValueError(f"{what} failed (exit {run.returncode}): "
                         + _output_text(run.stdout, run.stderr))
    try:
        return json.loads(run.stdout)
    except ValueError as error:
        raise ValueError(f"{what} answered with no JSON ({error}): "
                         + (run.stdout.strip() or run.stderr.strip())[:500]) from error


def current(binary: Path, expected: dict, what: str) -> bool:
    """Whether `binary` is a build that reports the source inputs `expected`."""
    try:
        return binary.is_file() and exchange(binary, {"operation": "identity"}, what) == expected
    except (OSError, ValueError):
        return False


def resolve(helper: Helper, root: Path, workspace: Path | None = None) -> Path | None:
    """`helper`'s override, or its first current build; None when it must go
    to Cargo (always, for a helper without a handshake). Never builds."""
    override = os.environ.get(helper.override)
    if override:
        return Path(override)
    if not helper.inputs:
        return None
    expected = source_inputs(root, helper.inputs)
    return next((binary for binary in candidates(helper, root, workspace)
                 if current(binary, expected, helper.what)), None)


def _cargo_build(args, targets, what: str, build_dir: str | None) -> dict[str, Path]:
    """`cargo build <args> --message-format=json`; returns the last executable
    Cargo reports for each target named in `targets`."""
    env = dict(os.environ, CARGO_BUILD_BUILD_DIR=build_dir) if build_dir else None
    built = subprocess.run(["cargo", "build", *args, "--message-format=json"],
                           env=env, capture_output=True, text=True, check=False)
    if built.returncode:
        raise ValueError(f"cannot build {what} (cargo exit {built.returncode}): "
                         + built.stderr.strip())
    return built_executables(built.stdout, targets, what)


def built_executables(stdout: str, targets, what: str) -> dict[str, Path]:
    """The last executable Cargo reported for each requested target."""
    executables = {}
    for line in stdout.splitlines():
        try:
            message = json.loads(line)
        except ValueError as error:
            raise ValueError(f"cannot build {what}: cargo wrote a line that is not "
                             f"JSON ({error}): {line[:200]}") from error
        name = message.get("target", {}).get("name")
        if message.get("reason") == "compiler-artifact" and message.get("executable") \
                and name in targets:
            executables[name] = Path(message["executable"])
    missing = [target for target in targets if target not in executables]
    if missing:
        raise ValueError(f"cannot build {what}: cargo reported no {', '.join(missing)} executable")
    return executables


def _build_reservation(root: Path):
    """The build-class heavy-run reservation; a no-op under the gate's exclusive hold."""
    if __package__:
        from .heavy_lock import BUILD, heavy_lock_path, hold_heavy_lock
    else:
        from heavy_lock import BUILD, heavy_lock_path, hold_heavy_lock
    return hold_heavy_lock(heavy_lock_path(root), lock_class=BUILD)


def provision(root: Path, helpers, workspace: Path | None = None,
              lock: bool = True) -> dict[str, Path]:
    """Each of `helpers`' executables, by its override variable: the override
    or a current build, else what one Cargo run builds for all the rest into
    the helper target. With `lock`, that run holds the build-class
    reservation, and the helpers are looked for again once it is held. A
    refused reservation (a narrower holder is inherited) is a `ValueError`.
    Without `lock`, nothing is reserved: it is for a helper with no
    dependencies, built inside another holder. Before building a stale
    handshake helper, its output in the helper target is cleaned, since
    Cargo's timestamps can call a stale executable fresh once a kept target
    has moved between checkouts. Each handshake helper built must then report
    its current inputs."""
    helpers = tuple(helpers)
    found = {helper.override: resolve(helper, root, workspace) for helper in helpers}
    if all(found.values()):
        return found
    what = ", ".join(helper.what for helper in helpers if not found[helper.override])
    try:
        with _build_reservation(root) if lock else nullcontext():
            return _build(root, helpers, workspace, what)
    except SystemExit as error:
        raise ValueError(f"{what} missing or stale: build it under the build class before "
                         "entering a Godot or Python holder") from error


def _build(root: Path, helpers, workspace: Path | None, what: str) -> dict[str, Path]:
    """`provision`'s look and build, inside its reservation."""
    found = {helper.override: resolve(helper, root, workspace) for helper in helpers}
    missing = [helper for helper in helpers if not found[helper.override]]
    if not missing:
        return found
    manifest = str(root / "rust/Cargo.toml")
    target = str(helper_target_dir(root, workspace))
    stale = [helper for helper in missing if helper.inputs
             and any(path.is_file() for path in candidates(helper, root, workspace))]
    if stale:
        cleaned = subprocess.run(["cargo", "clean", "--manifest-path", manifest, "--target-dir",
                                  target, *_packages(stale)],
                                 capture_output=True, text=True, check=False)
        if cleaned.returncode:
            raise ValueError(f"cannot clean stale {what}: " + cleaned.stderr.strip())
    # A build script can hash new source while Cargo links a dependency
    # left by an earlier checkout with newer timestamps. Keep the published
    # binaries in the helper target, but start any identity-bearing build
    # with empty intermediates. This also covers a missing executable with
    # retained objects after a partial build.
    if any(helper.inputs for helper in missing):
        # Cargo must create the target itself to mark it as a managed cache.
        parent = Path(target).parent
        objects = tempfile.TemporaryDirectory(
            prefix="helper-objects-", dir=parent if parent.is_dir() else None)
    else:
        objects = nullcontext()
    with objects as build_dir:
        built = _cargo_build(["--quiet", "--locked", "--manifest-path", manifest, "--target-dir",
                              target, *_packages(missing)],
                             [helper.bin_name for helper in missing], what, build_dir)
    for helper in missing:
        binary = found[helper.override] = built[helper.bin_name]
        if helper.inputs and not current(binary, source_inputs(root, helper.inputs), helper.what):
            raise ValueError(f"built {helper.what} does not match its current source inputs")
    return found


def _packages(helpers) -> list[str]:
    return [argument for package in dict.fromkeys(helper.package for helper in helpers)
            for argument in ("-p", package)]
