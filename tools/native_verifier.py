"""JSON requests for the Rust native verifier.

Local executables are explicit build prerequisites, like the campaign runner;
prepare() provisions one, and the Python suite provisions it with the other
Rust helpers before its workers start (psiv-gate helpers).
The build-digest handshake rejects stale local builds; packaged overrides are
explicit dependencies and need neither Cargo nor a build inside a capture lock.
"""
from __future__ import annotations

from pathlib import Path

if __package__:
    from . import rust_helper
else:
    # Executing through an absolute path can put another checkout's "tools"
    # package on PYTHONPATH. Use our own siblings.
    import rust_helper

ROOT = Path(__file__).resolve().parents[1]
HELPER = rust_helper.Helper("psiv-native-verify", "PSIV_NATIVE_VERIFY_BINARY",
                            "Rust native verifier")


def prepare():
    """Provision once before suite workers; verification itself never compiles."""
    return rust_helper.provision(ROOT, [HELPER])[HELPER.override]


def verify(request: dict):
    binary = rust_helper.provision(ROOT, [HELPER], check=True)[HELPER.override]
    return rust_helper.exchange(binary, request, HELPER.what)


def certification_recipes(*names: str) -> tuple[str, dict]:
    """Read the selected oracle inputs from the verifier that runs certification."""
    request = {"operation": "certification-plan", "only": list(names)}
    plan = rust_helper.exchange(prepare(), request, HELPER.what)
    recipes = {pair["name"]: pair["recipe"] for pair in plan["pairs"]}
    if recipes.keys() != set(names) or not all(recipes.values()):
        raise ValueError(f"missing certification recipe for {names}")
    return plan["rom"], recipes
