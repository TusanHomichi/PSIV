"""Python gate adapter for the Rust-owned source guard; no scanning policy here."""
from functools import lru_cache
import json
from pathlib import Path
import subprocess

try:
    from tools import rust_helper
except ModuleNotFoundError:
    import rust_helper

ROOT = Path(__file__).resolve().parents[1]
CRATES = ("psiv-core", "psiv-data", "psiv-runtime", "kit-pack")
HELPER = rust_helper.Helper("psiv-check", "PSIV_CHECK_BINARY", "Rust float guard")


@lru_cache(maxsize=1)
def binary():
    # Nix and the Python suite supply a built binary. A focused local run
    # builds it once per process into the helpers' own target, under the
    # build reservation; the gate's exclusive holder nests safely.
    return str(rust_helper.provision(ROOT, [HELPER])[HELPER.override])


def request(operation, **fields):
    result = subprocess.run([binary(), "float", "--json"],
                            input=json.dumps(dict(operation=operation, **fields)),
                            text=True, capture_output=True, check=False)
    if result.returncode:
        raise RuntimeError(result.stderr)
    return json.loads(result.stdout)


def float_sites(source):
    return [tuple(site) for site in request('float', source=source)]


def violations(root):
    return [f"{site['path']}:{site['line']}: float syntax {site['token']}"
            for site in request('scan', root=str(root))]


def doc_examples(source):
    for example in request('docs', source=source):
        yield example['source'], example['lines']
