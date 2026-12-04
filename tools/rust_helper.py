"""The glue between Python tools and the small Rust helpers they run.

Three tools build a Rust executable with Cargo and talk to it: the native
verifier (tools/native_verifier.py, JSON in and out), the memory policy
(tools/memory_policy.py, JSON in and out) and the exit-leak scanner
(tools/godot.py). This module owns the parts they share: reading a helper's
source inputs for its identity handshake, building it and picking its
executable out of Cargo's JSON messages, and one JSON request/answer exchange.

A failed Cargo build or a helper that exits non-zero is reported with its own
output, before anything is parsed as JSON, so a compile error or a crash is
never masked by the `JSONDecodeError` of reading its stdout as an answer.
Every failure is a `ValueError`.
"""
from __future__ import annotations

import json
from pathlib import Path
import subprocess


def source_inputs(root: Path, names) -> dict[str, str]:
    """The text of each input a helper declares itself current against."""
    return {name: (root / name).read_text(encoding="utf-8") for name in names}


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


def exchange(binary: Path, request: dict, what: str):
    """Send `request` to `binary` as JSON on stdin; returns its JSON answer."""
    run = subprocess.run([str(binary)], input=json.dumps(request),
                         capture_output=True, text=True, check=False)
    if run.returncode:
        raise ValueError(f"{what} failed (exit {run.returncode}): "
                         + _output_text(run.stdout, run.stderr))
    try:
        return json.loads(run.stdout)
    except ValueError as error:
        raise ValueError(f"{what} answered with no JSON ({error}): "
                         + (run.stdout.strip() or run.stderr.strip())[:500]) from error


def cargo_build(args, target: str, what: str) -> Path:
    """`cargo build <args> --message-format=json`; returns the last executable
    Cargo reports for the target named `target`."""
    built = subprocess.run(["cargo", "build", *args, "--message-format=json"],
                           capture_output=True, text=True, check=False)
    if built.returncode:
        raise ValueError(f"cannot build {what} (cargo exit {built.returncode}): "
                         + built.stderr.strip())
    executables = []
    for line in built.stdout.splitlines():
        try:
            message = json.loads(line)
        except ValueError as error:
            raise ValueError(f"cannot build {what}: cargo wrote a line that is not "
                             f"JSON ({error}): {line[:200]}") from error
        if (message.get("reason") == "compiler-artifact" and message.get("executable")
                and message.get("target", {}).get("name") == target):
            executables.append(message["executable"])
    if not executables:
        raise ValueError(f"cannot build {what}: cargo reported no {target} executable")
    return Path(executables[-1])
