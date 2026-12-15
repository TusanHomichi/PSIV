"""Transport for the remaining Python callers of Rust helpers.

The gate owns identity, Cargo selection and build reservations. Packaged
tools can run without any source tree or compiler. Only a complete set of
explicit executables can skip the gate.
"""
from __future__ import annotations

from dataclasses import dataclass
from functools import lru_cache
import json
import os
from pathlib import Path
import subprocess


@dataclass(frozen=True)
class Helper:
    bin_name: str
    override: str
    what: str


SCENE_LOADS = Helper("psiv-scene-loads", "PSIV_SCENE_LOADS_BINARY", "scene registry reader")


def _executable(key: str, raw, *, packaged: bool) -> Path:
    if not isinstance(raw, str) or not raw.strip():
        raise ValueError(f"{key} must name an executable file")
    path = Path(raw).absolute() if packaged else Path(raw)
    if not path.is_absolute() or not path.is_file() or not os.access(path, os.X_OK):
        raise ValueError(f"{key} is not an absolute executable file: {path}")
    return path


def _unique_map(pairs):
    values = dict(pairs)
    if len(values) != len(pairs):
        raise ValueError("duplicate key in psiv-gate helpers answer")
    return values


def provision(root: Path, helpers, *, gate: Path | None = None,
              check: bool = False) -> dict[str, Path]:
    """Get one validated set of executables before launching any worker."""
    keys = [helper.override for helper in helpers]
    if all(key in os.environ for key in keys):
        return {key: _executable(key, os.environ[key], packaged=True) for key in keys}

    if __package__:
        from . import gate_binary
    else:
        import gate_binary
    if gate is None:
        gate = gate_binary.gate_binary(allow_build=not check)
    command = [os.fspath(gate), "helpers", "--root", os.fspath(root)]
    if check:
        command.append("--check")
    command.extend(helper.bin_name for helper in helpers)
    try:
        run = gate_binary.run_gate_command(command)
    except OSError as error:
        raise ValueError(f"cannot run psiv-gate helpers: {error}") from error
    if run.returncode:
        raise ValueError(f"psiv-gate helpers failed (exit {run.returncode}): "
                         + (run.stderr.strip() or run.stdout.strip()))
    try:
        answer = json.loads(run.stdout, object_pairs_hook=_unique_map)
    except json.JSONDecodeError as error:
        raise ValueError(f"psiv-gate helpers returned invalid JSON: {error}") from error
    if not isinstance(answer, dict) or set(answer) != set(keys):
        raise ValueError("psiv-gate helpers did not return exactly the requested binaries")
    return {key: _executable(key, answer[key], packaged=False) for key in keys}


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
