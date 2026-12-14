#!/usr/bin/env python3
"""The Godot executable PSIV runs: one resolver for every launcher and verifier.

    python3 tools/godot.py

prints the executable's path, or the reason there is none on stderr with exit
status 1. `PSIV_GODOT` names the executable; when it is unset or empty, `godot`
on `PATH` is used. Either way the executable must report the version that
`.godot-version` at the repository root pins (`godot --version` prints
`4.7.1.stable.official.<commit>`) and be a `stable` build, so a different
Godot, or a release candidate of the pinned one, is refused rather than run.
That file is the one place the version is written, so changing the version is
a one-line edit there, plus `pin` below. `python3 tools/godot.py check` checks
the same without printing the path.

    python3 tools/godot.py pin

writes `tools/godot-downloads.json` for the version `.godot-version` pins: the
official Linux editor zip and export templates, with the SHA-512 sums from the
release's `SHA512-SUMS.txt`. `flake.nix` downloads the editor from it, and a
release build the templates (`rust/psiv-release`). Renovate bumps
`.godot-version` when Godot releases (`renovate.json`); `psiv-check docs`
(`rust/psiv-check/src/godot_pins.rs`) fails until `pin` has run for the new
version. It needs no Godot.

    python3 tools/godot.py prepare

prepares the Godot project for its first run by calling `psiv-native-verify`
(`rust/psiv-native-verify/src/run_root.rs`) to write
`godot/.godot/extension_list.cfg` listing `res://psiv.gdextension` beside any
extension already listed.

    python3 tools/godot.py run [--dir DIR [--replace]] [--keep] [--profile P]
        [--library FILE] [-- <godot arguments>]

runs the game from a fresh run root (`create_run_root`, owned by
`psiv-native-verify`), removed when Godot exits unless `--keep`; environment
variables (`PSIV_SAVE_DIR`, the debug selectors) pass through. Every Godot run
a repository tool starts, and every documented launch, runs from a run root,
never from the checkout's `godot/`, and its command line comes from
`godot_command`, the one argv builder.

`tools/godot.py` stays a thin stdlib launcher and resolver: `psiv-native-verify`
owns run-root snapshotting, `extension_list.cfg` preparation, and safe cleanup,
and `psiv-exit-leaks` owns exit-leak scanning. Library calls (`prepare`,
`prepared`, `create_run_root`, `remove_run_root`, `snapshot_file`,
`snapshot_tree`) reuse an already-current or `PSIV_NATIVE_VERIFY_BINARY` helper
and never run Cargo inside a Godot or Python lock; the CLI `prepare` and `run`
subcommands provision the helper once via `tools/native_verifier.py` first.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from pathlib import Path

try:  # imported as `tools.godot` by tests and verifiers
    from tools import native_verifier, rust_helper
except ModuleNotFoundError:  # direct `python3 tools/godot.py`, or `from godot import`
    import native_verifier
    import rust_helper

ROOT = Path(__file__).resolve().parent.parent

#: The pinned version, one line such as `4.7.1`.
VERSION_FILE = ROOT / ".godot-version"

#: The environment variable that names the executable.
ENV = "PSIV_GODOT"

#: Godot's official downloads PSIV uses, per version, with the SHA-512 sums
#: Godot publishes for them (`SHA512-SUMS.txt` beside each release). flake.nix
#: reads the same file for the Nix shell's Godot.
DOWNLOADS_FILE = ROOT / "tools" / "godot-downloads.json"
#: Where Godot publishes a release's files.
RELEASE_URL = "https://github.com/godotengine/godot/releases/download/{version}-stable/{file}"
#: What each pinned version needs: the Linux editor zip (the Nix shell's
#: Godot, and the one a release build exports with) and the export templates,
#: by their names in a release.
DOWNLOAD_FILES = {"editor": "Godot_v{version}-stable_linux.x86_64.zip",
                  "templates": "Godot_v{version}-stable_export_templates.tpz"}
#: The release file that lists every other file's SHA-512.
SUMS_FILE = "SHA512-SUMS.txt"
#: Seconds a download may take.
DOWNLOAD_TIMEOUT = 60

#: Seconds `godot --version` may take.
VERSION_TIMEOUT = 30

#: The Godot project, the extension index its import writes, and the entry
#: that index must hold for the game's classes to load.
PROJECT = ROOT / "godot"
EXTENSION_INDEX = Path(".godot/extension_list.cfg")
EXTENSION_ENTRY = "res://psiv.gdextension"

#: The library the project's `psiv.gdextension` loads, per build profile,
#: relative to the directory that holds the project.
LIBRARY_NAME = "libpsiv_godot.so"
PROFILES = ("debug", "release")

#: A run root's record of itself, and the pack link inside it.
RUN_ROOT_RECORD = "run-root.json"
RUN_ROOT_PACK = "runtime-pack"

_VERSION_RE = re.compile(r"\A\d+\.\d+(?:\.\d+)?\Z")
_SHA512_RE = re.compile(r"\A[0-9a-f]{128}\Z")


class GodotError(RuntimeError):
    """No usable Godot: none named or found, not runnable, or the wrong version."""


def required_version(path: Path = VERSION_FILE) -> str:
    """The version `.godot-version` pins, such as `4.7.1`."""
    try:
        text = path.read_text(encoding="utf-8").strip()
    except OSError as error:
        raise GodotError(f"cannot read the pinned Godot version: {error}") from error
    if not _VERSION_RE.match(text):
        raise GodotError(f"{path} must hold one version such as 4.7.1, not {text!r}")
    return text


def pins_from_sums(version: str, sums: str) -> dict[str, dict[str, str]]:
    """`version`'s downloads entry, from its release's `SHA512-SUMS.txt`
    text (`<sum>  <file>` lines). Raises `GodotError` when it lists one of
    `DOWNLOAD_FILES` without a well-formed sum."""
    listed = {}
    for line in sums.splitlines():
        words = line.split()
        if len(words) == 2 and _SHA512_RE.match(words[0]):
            listed[words[1].lstrip("*")] = words[0]
    entry = {}
    for kind, pattern in DOWNLOAD_FILES.items():
        name = pattern.format(version=version)
        if name not in listed:
            raise GodotError(f"Godot {version}'s {SUMS_FILE} lists no SHA-512 for {name}")
        entry[kind] = {"file": name, "sha512": listed[name]}
    return entry


def _fetch_text(url: str) -> str:
    import urllib.request
    try:
        with urllib.request.urlopen(url, timeout=DOWNLOAD_TIMEOUT) as response:
            return response.read().decode("utf-8")
    except (OSError, UnicodeDecodeError) as error:
        raise GodotError(f"cannot fetch {url}: {error}") from error


def pin(version: str | None = None, path: Path = DOWNLOADS_FILE,
        fetch: Callable[[str], str] = _fetch_text) -> dict[str, dict[str, str]]:
    """Write `path` for `version` (default the pinned one) from its
    release's published sums, replacing any other version's; returns the
    entry. Raises `GodotError`."""
    version = required_version() if version is None else version
    entry = pins_from_sums(version, fetch(RELEASE_URL.format(version=version, file=SUMS_FILE)))
    try:
        path.write_text(json.dumps({version: entry}, indent=2) + "\n",
                        encoding="utf-8", newline="\n")
    except OSError as error:
        raise GodotError(f"cannot write {path}: {error}") from error
    return entry


def reported_version(output: str) -> tuple[str, str] | None:
    """The version and build status in `godot --version` output: its leading
    numeric fields and the field after them.

    `4.7.1.stable.official.a13da4feb` is (4.7.1, stable); a `.0` patch release
    prints as `4.7.stable...`, which is 4.7; a release candidate prints
    `4.7.1.rc1.official...`, status `rc1`.
    """
    words = output.strip().split()
    if not words:
        return None
    fields = words[0].split(".")
    numbers = []
    for field in fields:
        if not field.isdigit():
            break
        numbers.append(field)
    if len(numbers) < 2:
        return None
    status = fields[len(numbers)] if len(fields) > len(numbers) else ""
    return ".".join(numbers), status


def same_version(left: str, right: str) -> bool:
    """True when two versions name the same release (`4.7` is `4.7.0`)."""
    def fields(version: str) -> list[int]:
        values = [int(part) for part in version.split(".")]
        return values + [0] * (3 - len(values))
    return fields(left) == fields(right)


def find(env: Mapping[str, str] | None = None,
         which: Callable[..., str | None] = shutil.which) -> Path | None:
    """The executable `PSIV_GODOT` names, else `godot` on PATH, unchecked.

    Cheap and silent, so a tool can look it up at import; `check` it before
    running it. None when neither names one.
    """
    env = os.environ if env is None else env
    named = env.get(ENV, "")
    if named:
        return Path(named).expanduser()
    found = which("godot", path=env.get("PATH"))
    return Path(found) if found else None


def linux_runtime_env_file(env: Mapping[str, str] | None = None,
                           which: Callable[..., str | None] = shutil.which) -> Path | None:
    """Sibling `share/godot-runtime-env.json` beside the flake's Godot wrapper, if any."""
    found = find(env, which)
    if found is None:
        return None
    try:
        resolved = found.resolve()
    except OSError:
        resolved = found
    candidate = resolved.parent.parent / "share" / "godot-runtime-env.json"
    return candidate if candidate.is_file() else None


def check(path: Path | None, version_file: Path = VERSION_FILE) -> Path:
    """`path`, once it is an executable reporting the pinned version.

    Raises `GodotError` naming the cause otherwise.
    """
    required = required_version(version_file)
    if path is None:
        raise GodotError(f"no Godot: set {ENV} to the Godot {required} executable, "
                         "or put it on PATH as `godot`")
    if not (path.is_file() and os.access(path, os.X_OK)):
        raise GodotError(f"{path} is not an executable file ({ENV}, or `godot` on PATH)")
    try:
        proc = subprocess.run([str(path), "--version"], capture_output=True, text=True,
                              timeout=VERSION_TIMEOUT, check=False)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise GodotError(f"cannot run {path} --version: {error}") from error
    reported = reported_version(proc.stdout)
    if proc.returncode != 0 or reported is None:
        raise GodotError(f"{path} --version reported no version (exit {proc.returncode})")
    version, status = reported
    if status != "stable":
        raise GodotError(f"{path} is Godot {version} {status or 'with no build status'}; "
                         f"PSIV needs the stable {required} release ({version_file.name})")
    if not same_version(version, required):
        raise GodotError(f"{path} is Godot {version}; PSIV needs {required} "
                         f"({version_file.name})")
    return path


def resolve(env: Mapping[str, str] | None = None,
            which: Callable[..., str | None] = shutil.which,
            version_file: Path = VERSION_FILE) -> Path:
    """The Godot executable to run: `find`, then `check`."""
    return check(find(env, which), version_file)


def prepare_run_root_helper() -> Path:
    """Provision `psiv-native-verify` before CLI or launcher run-root/prepare work."""
    try:
        return native_verifier.prepare()
    except (OSError, ValueError) as error:
        raise GodotError(str(error)) from error


def _run_root_exchange(request: dict) -> dict:
    """Run one `run-root-*` operation through `psiv-native-verify` without compiling."""
    try:
        answer = native_verifier.verify(request)
    except (OSError, ValueError) as error:
        raise GodotError(str(error)) from error
    if not isinstance(answer, dict):
        raise GodotError(f"Rust native verifier answered {type(answer).__name__}, not an object")
    return answer


def prepared(project: Path = PROJECT) -> bool:
    """True when `project`'s extension index lists the game's extension."""
    answer = _run_root_exchange({"operation": "run-root-prepared", "project": str(Path(project))})
    value = answer.get("prepared")
    if not isinstance(value, bool):
        raise GodotError("Rust native verifier answered without boolean 'prepared'")
    return value


def prepare(project: Path = PROJECT) -> bool:
    """Make `project` ready to run: list the game's extension in its index.

    Returns True when it wrote the index and False when the extension was
    already listed. Other extensions the index lists are kept.
    """
    answer = _run_root_exchange({"operation": "run-root-prepare", "project": str(Path(project))})
    value = answer.get("wrote")
    if not isinstance(value, bool):
        raise GodotError("Rust native verifier answered without boolean 'wrote'")
    return value


def library_path(source: Path = ROOT, profile: str = "debug") -> Path:
    """The library a project beside `source`'s `rust/` loads for `profile`."""
    if profile not in PROFILES:
        raise GodotError(f"unknown build profile {profile!r}; one of {', '.join(PROFILES)}")
    return Path(source) / "rust" / "target" / profile / LIBRARY_NAME


def snapshot_file(source: Path, target: Path) -> str:
    """Copy `source` to the new file `target` via `psiv-native-verify`."""
    answer = _run_root_exchange({
        "operation": "run-root-snapshot-file",
        "source": str(Path(source)),
        "target": str(Path(target)),
    })
    method = answer.get("method")
    if method not in ("reflink", "copy"):
        raise GodotError(f"Rust native verifier answered with unknown snapshot method {method!r}")
    return method


def snapshot_tree(source: Path, target: Path) -> str:
    """Copy directory tree `source` to the new `target` via `psiv-native-verify`."""
    answer = _run_root_exchange({
        "operation": "run-root-snapshot-tree",
        "source": str(Path(source)),
        "target": str(Path(target)),
    })
    method = answer.get("method")
    if method not in ("hardlink", "copy"):
        raise GodotError(f"Rust native verifier answered with unknown snapshot method {method!r}")
    return method


@dataclass(frozen=True)
class RunRoot:
    """A run root `create_run_root` made; `projects[0]` is the one a single
    run passes to `--path`."""

    root: Path
    projects: tuple[Path, ...]
    library: Path
    library_sha256: str
    record: dict

    @property
    def project(self) -> Path:
        return self.projects[0]

    @property
    def pack(self) -> Path:
        return self.root / RUN_ROOT_PACK

    def release(self) -> None:
        """Remove what the run root holds but its record: the projects, the
        library snapshot and the pack link. The run's evidence policy keeps
        `run-root.json` (the library's path and sha256), not the 200 MB copy."""
        remove_run_root(self.root, keep_record=True)


def _run_root_from_record(record: dict) -> RunRoot:
    root_value = record.get("root")
    project_values = record.get("projects")
    library_value = record.get("library")
    digest_value = record.get("library_sha256")
    if (not isinstance(root_value, str)
            or not isinstance(project_values, list) or not project_values
            or not all(isinstance(item, str) for item in project_values)
            or not isinstance(library_value, str)
            or not isinstance(digest_value, str)):
        raise GodotError("Rust native verifier answered with a malformed run-root record")
    return RunRoot(
        Path(root_value),
        tuple(Path(item) for item in project_values),
        Path(library_value),
        digest_value,
        record,
    )


def create_run_root(root: Path, *, profile: str = "debug", projects: int = 1,
                    library: Path | None = None, pack: Path | None = None,
                    source: Path = ROOT) -> RunRoot:
    """Make a run root at `root`, a directory that must not exist yet.

    Delegates to `psiv-native-verify` (`rust/psiv-native-verify/src/run_root.rs`).
    Raises `GodotError`."""
    if isinstance(projects, bool) or not isinstance(projects, int):
        raise GodotError(f"projects must be an integer, not {projects!r}")
    record = _run_root_exchange({
        "operation": "run-root-create",
        "root": str(Path(root)),
        "profile": profile,
        "projects": projects,
        "library": None if library is None else str(Path(library)),
        "pack": None if pack is None else str(Path(pack)),
        "source": str(Path(source)),
    })
    return _run_root_from_record(record)


def remove_run_root(root: Path, keep_record: bool = False) -> None:
    """Remove what `create_run_root` made at `root` via `psiv-native-verify`.

    Refuses a directory that is not a run root and leaves any foreign files and
    `run-root.json` intact."""
    if not isinstance(keep_record, bool):
        raise GodotError(f"keep_record must be a boolean, not {keep_record!r}")
    answer = _run_root_exchange({
        "operation": "run-root-remove",
        "root": str(Path(root)),
        "keep_record": keep_record,
    })
    if answer.get("removed") is not True:
        raise GodotError("Rust native verifier answered without removal confirmation")


def require() -> None:
    """Raise `GodotError` unless the pinned Godot resolves: a launcher's early
    check, before it does any work. It returns nothing, since `godot_command`
    resolves Godot itself."""
    resolve()


def godot_command(run_root: RunRoot, *args: str, project: Path | None = None,
                  prefix: tuple[str, ...] = ()) -> list[str]:
    """The one Godot command line a repository tool runs: `prefix`, the
    resolved Godot, `--path` at one of `run_root`'s projects (default the
    first), then `args`.

    Godot is resolved here, so no launcher holds its path or builds its own
    command: tests/test_run_root.py's census refuses any other code that
    resolves Godot, names `--path` or a `godot` project, or starts a bare
    `godot`. Raises `GodotError`."""
    project = run_root.project if project is None else Path(project)
    if project not in run_root.projects:
        raise GodotError(f"{project} is not a project of the run root {run_root.root}")
    return [*prefix, str(resolve()), "--path", str(project), *args]


#: The one check of Godot's own leak reports at exit (#123) is the Rust binary
#: `psiv-exit-leaks` (rust/psiv-exit-leaks, whose lib names every report form
#: it matches and whose tests hold every tool here that starts Godot to it).
#: What follows is only the glue that builds and runs it.
EXIT_LEAKS_PACKAGE = "psiv-exit-leaks"
EXIT_LEAKS = rust_helper.Helper(EXIT_LEAKS_PACKAGE, "PSIV_EXIT_LEAKS_BINARY", EXIT_LEAKS_PACKAGE)

_exit_leaks_binary: Path | None = None


def exit_leaks_binary() -> Path:
    """`psiv-exit-leaks`: `PSIV_EXIT_LEAKS_BINARY` (the Python suite sets it),
    else built once per process from this checkout into the Rust helpers' own
    target (rust_helper.HELPER_TARGET). It has no dependencies: seconds cold,
    nothing when current. So it builds without a reservation, inside whatever
    Godot or extension holder its caller has."""
    global _exit_leaks_binary
    if _exit_leaks_binary is None:
        try:
            _exit_leaks_binary = rust_helper.provision(ROOT, [EXIT_LEAKS], lock=False)[EXIT_LEAKS.override]
        except (OSError, ValueError) as error:
            raise GodotError(str(error)) from error
    return _exit_leaks_binary


def logged_exit_leaks(*logs: Path) -> list[str]:
    """The leak reports Godot made at exit in a run's logs (its captured stdout
    and stderr, its `--log-file`), as `psiv-exit-leaks` finds them: each line
    once, none for a clean exit. Every verifier that runs Godot fails the run
    on any line this returns; a check that cannot run raises `GodotError`."""
    if not logs:
        return []
    command = [str(exit_leaks_binary()), *map(str, logs)]
    result = subprocess.run(command, capture_output=True, encoding="utf-8", errors="replace",
                            check=False)
    if result.returncode not in (0, 1):
        raise GodotError(f"{EXIT_LEAKS_PACKAGE} exit {result.returncode}: {result.stderr.strip()}")
    return result.stdout.splitlines()


def run_main(argv: list[str]) -> int:
    """`run`: Godot from a fresh run root, with the arguments after `--`."""
    parser = argparse.ArgumentParser(
        prog="python3 tools/godot.py run",
        description="Run the game from a fresh run root: "
                    "python3 tools/godot.py run [options] [-- <godot arguments>]")
    parser.add_argument("--dir", type=Path,
                        help="the run root (default: a new one under build/run-roots/)")
    parser.add_argument("--replace", action="store_true",
                        help="remove the run root already at --dir first")
    parser.add_argument("--keep", action="store_true",
                        help="keep the run root when Godot exits (default: remove it)")
    parser.add_argument("--profile", choices=PROFILES, default="debug")
    parser.add_argument("--library", type=Path,
                        help="the library to snapshot (default: rust/target/<profile>/)")
    own, godot_args = (argv[:argv.index("--")], argv[argv.index("--") + 1:]) \
        if "--" in argv else (argv, [])
    args = parser.parse_args(own)
    stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    root = args.dir or ROOT / "build" / "run-roots" / f"{stamp}-{os.getpid()}"
    try:
        require()  # before any work: a missing Godot must leave no run root
        prepare_run_root_helper()
        if args.replace and os.path.lexists(root):
            remove_run_root(root)
        made = create_run_root(root, profile=args.profile, library=args.library)
    except GodotError as error:
        print(f"godot: {error}", file=sys.stderr)
        return 1
    try:
        command = godot_command(made, *godot_args)
    except GodotError as error:
        if not args.keep:
            remove_run_root(made.root)
        print(f"godot: {error}", file=sys.stderr)
        return 1
    try:
        process = subprocess.Popen(command)
    except OSError as error:
        if not args.keep:
            remove_run_root(made.root)
        print(f"godot: cannot start {command[0]}: {error}", file=sys.stderr)
        return 1
    # After the start, so the launcher's wait cannot see it on a failed start.
    print(f"godot: run root {made.root}, library sha256 {made.library_sha256}", file=sys.stderr)

    def forward(signum, _frame):  # Ctrl-C and a shell's TERM reach the game
        try:
            process.send_signal(signum)
        except ProcessLookupError:  # the game exited first
            pass

    forwarded = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)
    previous = {number: signal.signal(number, forward) for number in forwarded}
    code = 1
    try:
        code = process.wait()
    finally:
        for number, handler in previous.items():
            signal.signal(number, handler)
        if not args.keep:
            try:
                remove_run_root(made.root)
            except GodotError as error:  # the game's exit code still stands
                print(f"godot: could not remove {made.root}: {error}", file=sys.stderr)
    return code


def main(argv: list[str] | None = None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    if argv[:1] == ["run"]:
        return run_main(argv[1:])
    if argv == ["pin"]:
        try:
            entry = pin()
        except GodotError as error:
            print(f"godot: {error}", file=sys.stderr)
            return 1
        print(f"godot: pinned {', '.join(item['file'] for item in entry.values())} "
              f"in {DOWNLOADS_FILE.relative_to(ROOT)}", file=sys.stderr)
        return 0
    if argv not in ([], ["prepare"], ["check"]):
        print("usage: python3 tools/godot.py [prepare | check | pin | run [options] -- <args>]",
              file=sys.stderr)
        return 2
    try:
        godot = resolve()
        if argv == ["prepare"]:
            prepare_run_root_helper()
            ran = prepare()
            print(f"godot: {PROJECT.name}/ {'prepared' if ran else 'already prepared'}",
                  file=sys.stderr)
        elif argv == ["check"]:
            print(f"godot: {godot} is the pinned Godot", file=sys.stderr)
        else:
            print(godot)
    except GodotError as error:
        print(f"godot: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
