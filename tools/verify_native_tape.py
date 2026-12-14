"""Replay one campaign tape through Godot's ordinary input and compare a slot.

The replay holds one godot-class slot of the shared heavy lock
(tools/heavy_lock.py) itself, so no wrapper is needed; under a holder it is a
no-op. Godot runs from a run root in the output directory (tools/godot.py
`create_run_root`): a snapshot of the built extension and the pack resolved
once, so a build may relink the checkout's library while the replay lasts, and
the receipt names the library it ran by sha256. Tape parsing and its FNV save-start check live in psiv-runtime's
TapeFeed; this launcher does neither. Every invocation creates a fresh save
directory and retains raw logs/receipts.
"""

from __future__ import annotations

import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import signal
import stat
import subprocess
import sys
import time
from contextlib import contextmanager

try:  # imported as `tools.verify_native_tape` by tests
    from tools.heavy_lock import GODOT as GODOT_CLASS, heavy_lock_path, hold_heavy_lock
    from tools import memory_policy, tape_observations
    from tools.memory_policy import cadence_error, rss_verdict
    from tools.repo_files import repo_files
    from tools.godot import (GodotError, create_run_root, exit_leaks_binary, godot_command,
                             logged_exit_leaks, prepare_run_root_helper,
                             require as require_godot)
except ModuleNotFoundError:  # direct `python3 tools/verify_native_tape.py`
    from heavy_lock import GODOT as GODOT_CLASS, heavy_lock_path, hold_heavy_lock
    import memory_policy
    import tape_observations
    from memory_policy import cadence_error, rss_verdict
    from repo_files import repo_files
    from godot import (GodotError, create_run_root, exit_leaks_binary, godot_command,
                       logged_exit_leaks, prepare_run_root_helper, require as require_godot)


ROOT = Path(__file__).resolve().parents[1]


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def file_identity(path: Path) -> dict:
    path = path.resolve(strict=True)
    stat = path.stat()
    return {"path": str(path), "sha256": sha256(path), "device": stat.st_dev,
            "inode": stat.st_ino, "size": stat.st_size,
            "mtime_ns": stat.st_mtime_ns, "ctime_ns": stat.st_ctime_ns}


def source_entry_identity(path: Path) -> dict:
    """Identify a repository entry without traversing a linked asset tree."""
    info = path.lstat()
    identity = {"mode": info.st_mode, "device": info.st_dev, "inode": info.st_ino,
                "size": info.st_size, "mtime_ns": info.st_mtime_ns,
                "ctime_ns": info.st_ctime_ns}
    if stat.S_ISLNK(info.st_mode):
        identity["kind"] = "symlink"
        identity["link_sha256"] = hashlib.sha256(os.fsencode(os.readlink(path))).hexdigest()
    elif stat.S_ISREG(info.st_mode):
        identity["kind"] = "file"
        identity["sha256"] = sha256(path)
    else:
        identity["kind"] = "special"
    return identity


def source_identity(root: Path = ROOT) -> dict:
    def git(*args: str) -> bytes:
        return subprocess.check_output(["git", *args], cwd=root)

    status = git("status", "--porcelain=v1", "-z", "--untracked-files=all")
    fields = status.split(b"\0")
    if fields.pop() != b"":
        raise ValueError("unterminated Git porcelain status")
    dirty_status = []
    index = 0
    while index < len(fields):
        record = fields[index]
        if len(record) < 4 or record[2:3] != b" ":
            raise ValueError("malformed Git porcelain status")
        state = record[:2]
        item = {"status": os.fsdecode(state), "path": os.fsdecode(record[3:])}
        if b"R" in state or b"C" in state:
            index += 1
            if index >= len(fields):
                raise ValueError("missing Git rename/copy origin")
            item["other_path"] = os.fsdecode(fields[index])
        dirty_status.append(item)
        index += 1
    repository_entries = {name: source_entry_identity(root / name)
                          for name in repo_files(root)}
    return {"head": git("rev-parse", "HEAD").decode().strip(),
            "dirty_status": dirty_status,
            "diff_sha256": hashlib.sha256(git("diff", "--no-ext-diff", "--binary", "HEAD")).hexdigest(),
            "repository_entries": repository_entries}


def read_json_report(path: Path, log: Path | None = None):
    """The JSON report a native run wrote at `path`, or None when it wrote
    none. A report that does not parse (a run killed mid-write) raises a
    `ValueError` naming the file and the run's log, not a bare decode error."""
    if not path.is_file():
        return None
    try:
        return json.loads(path.read_text())
    except ValueError as error:
        where = f"; the run's log is {log}" if log is not None else ""
        raise ValueError(f"{path} is not valid JSON ({error}){where}") from error


@contextmanager
def sigterm_raises():
    """For the block, SIGTERM raises `SystemExit` instead of ending the
    interpreter on the spot, so cleanup in `except`/`finally` runs as it does
    for Ctrl-C. Outside the main thread signals cannot be set: a no-op there."""
    def raise_exit(signum, _frame):
        raise SystemExit(128 + signum)
    try:
        previous = signal.signal(signal.SIGTERM, raise_exit)
    except ValueError:
        yield
        return
    try:
        yield
    finally:
        signal.signal(signal.SIGTERM, previous)


def terminate_process_group(process: subprocess.Popen, grace_s: float = 2.0) -> None:
    """Stop only this invocation's new session, including xvfb-run children."""
    try:
        os.killpg(process.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    # Keep the group leader unreaped until after SIGKILL, so its PGID cannot
    # be reused while an uncooperative Godot/Xvfb child remains in the group.
    time.sleep(grace_s)
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    process.wait()


def mapped_extension(pid: int, library: Path) -> dict | None:
    """Observe the actual Linux process map while Godot has the extension loaded."""
    try:
        lines = Path(f"/proc/{pid}/maps").read_text().splitlines()
    except OSError:
        return None
    for line in lines:
        fields = line.split(maxsplit=5)
        if len(fields) == 6 and fields[5] == str(library):
            return {"pid": pid, "path": fields[5], "device_in_proc_maps": fields[3],
                    "inode": int(fields[4]), "segment": fields[0],
                    "observed_at_utc": datetime.now(timezone.utc).isoformat()}
    return None


def mapped_extension_in_process_tree(pid: int, library: Path) -> dict | None:
    """`xvfb-run` is a shell parent; Godot loads the library in its child."""
    seen = set()
    pending = [pid]
    while pending:
        current = pending.pop()
        if current in seen:
            continue
        seen.add(current)
        mapped = mapped_extension(current, library)
        if mapped is not None:
            return mapped
        try:
            children = Path(f"/proc/{current}/task/{current}/children").read_text()
        except OSError:
            continue
        pending.extend(int(child) for child in children.split())
    return None


def identities_stable(code_before: dict, code_after: dict, git_before: dict,
                      git_after: dict, pack_before: str, pack_after: str,
                      tape_before: str, tape_after: str) -> bool:
    return (code_before == code_after and git_before == git_after
            and pack_before == pack_after and tape_before == tape_after)


def checkpoints_passed(result: dict | None, checkpoints: Path | None) -> bool:
    """Every declared chapter checkpoint was reached and matched its save."""
    if checkpoints is None:
        return True
    declared = json.loads(checkpoints.read_text())
    reached = result.get("checkpoints") if isinstance(result, dict) else None
    return (isinstance(reached, list) and len(reached) == len(declared)
            and all(item.get("match") is True and item.get("label") == want["label"]
                    and item.get("frame") == want["frame"]
                    for item, want in zip(reached, declared)))


def checkpoint_save_hashes(checkpoints: Path | None) -> dict:
    """SHA-256 of every chapter save a checkpoint list names, by label."""
    if checkpoints is None:
        return {}
    return {entry["label"]: sha256(Path(entry["expect_save"]))
            for entry in json.loads(checkpoints.read_text())}


def host_power(sys_root: Path = Path("/sys"), proc_root: Path = Path("/proc")) -> dict:
    """What the host could give the replay: mains power, the CPU clock cap and
    the load average when the replay ended. A replay's wall time (and so how
    much audio it renders) depends on all three, so an RSS receipt records them
    beside its numbers."""
    def read(path: Path) -> str | None:
        try:
            return path.read_text().strip()
        except OSError:
            return None

    supplies = {}
    for supply in sorted((sys_root / "class/power_supply").glob("*")):
        supplies[supply.name] = {"type": read(supply / "type"), "online": read(supply / "online"),
                                 "status": read(supply / "status")}
    cpufreq = sys_root / "devices/system/cpu/cpu0/cpufreq"
    return {"power_supply": supplies, "loadavg": read(proc_root / "loadavg"),
            "cpu0_bios_limit_khz": read(cpufreq / "bios_limit"),
            "cpu0_scaling_max_freq_khz": read(cpufreq / "scaling_max_freq"),
            "cpu0_cpuinfo_max_freq_khz": read(cpufreq / "cpuinfo_max_freq")}


def parser() -> argparse.ArgumentParser:
    command = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    command.add_argument("--tape", type=Path, required=True)
    command.add_argument("--from-save", type=Path)
    command.add_argument("--expect-save", type=Path)
    command.add_argument("--expect-written-save", type=Path,
                         help="ordinary camp SAVE file to match in isolated PSIV_SAVE_DIR")
    command.add_argument("--expect-map", type=lambda value: int(value, 0))
    command.add_argument("--expect-cell", help="x,y in the endpoint's cell grid")
    command.add_argument("--pack", type=Path, default=ROOT / "runtime-pack")
    command.add_argument("--out", type=Path, required=True)
    command.add_argument("--library", type=Path,
                         help="the built extension to snapshot (default: the checkout's debug "
                              "library); verify_native_route's CONTINUE probes pass one "
                              "snapshot so every probe runs the same library")
    command.add_argument("--timeout", type=int, default=600)
    command.add_argument("--checkpoints", type=Path,
                         help="JSON list of {frame, label, expect_save}: compare the slot "
                              "snapshot with each saved chapter at its frame, in one replay")
    command.add_argument("--stop-at", type=int,
                         help="replay only the first N gameplay frames of the tape")
    command.add_argument("--rss-every", type=int,
                         help="record the Godot process's resident memory every N gameplay frames")
    command.add_argument("--rss-warmup-frames", type=int,
                         help="frames before the RSS baseline (caches and pools fill first)")
    command.add_argument("--rss-bound-mb", type=float,
                         help="fail when memory grows more than this past warm-up (needs "
                              "--rss-every; see rss_verdict for what is measured)")
    command.add_argument("--rss-object-bound", type=int,
                         default=None,
                         help="Godot object-count bound outside the named caches "
                              "(psiv-native-verify measured default when omitted)")
    command.add_argument("--rss-probe-save", type=Path,
                         help="the save the memory bracket loads through the title's CONTINUE "
                              "before and after the tape (copied into the isolated probe slot); "
                              "required with --rss-bound-mb")
    command.add_argument("--observations", type=Path,
                         help="JSON list of {frame, label, capture?}; state after frame pads, optional PNG")
    command.add_argument("--render-capture", action="store_true")
    command.add_argument("--drop-pad-at", type=int, help="negative control: replace one byte with neutral")
    return command


def prepare_native_verifier() -> None:
    """Resolve/build `psiv-native-verify` before reserving a Godot-only slot."""
    try:
        prepare_run_root_helper()
    except GodotError as error:
        parser().error(str(error))


def prepare_memory_policy() -> None:
    """Resolve/build the policy before reserving a Godot-only slot."""
    try:
        memory_policy.rss_config()
    except (OSError, ValueError, KeyError) as error:
        parser().error(str(error))


def main(argv: list[str] | None = None) -> int:
    args = parser().parse_args(argv)
    if args.rss_bound_mb is not None or args.rss_probe_save is not None:
        prepare_memory_policy()
    else:
        prepare_native_verifier()
    with hold_heavy_lock(heavy_lock_path(ROOT), lock_class=GODOT_CLASS):
        return replay(args)


def replay(args: argparse.Namespace) -> int:
    """The replay `main` parsed, run while it holds its godot slot."""
    tape = args.tape.resolve(strict=True)
    source = args.from_save.resolve(strict=True) if args.from_save else None
    expected = args.expect_save.resolve(strict=True) if args.expect_save else None
    written = args.expect_written_save.resolve(strict=True) if args.expect_written_save else None
    pack = args.pack.resolve(strict=True)
    if not (pack / "manifest.json").is_file():
        parser().error(f"pack lacks manifest.json: {pack}")
    try:
        require_godot()
        exit_leaks_binary()
    except GodotError as error:
        parser().error(str(error))
    if args.timeout <= 0:
        parser().error("--timeout must be positive")
    if args.stop_at is not None and args.stop_at < 1:
        parser().error("--stop-at must be a positive frame count")
    if args.rss_every is not None and args.rss_every < 1:
        parser().error("--rss-every must be a positive frame count")
    if args.rss_bound_mb is not None and args.rss_every is None:
        parser().error("--rss-bound-mb needs --rss-every")
    if args.rss_bound_mb is not None and (args.rss_warmup_frames is None
                                          or args.rss_warmup_frames < args.rss_every):
        parser().error("--rss-bound-mb needs --rss-warmup-frames of at least --rss-every: "
                       "the verdict needs a warm-up sample, and memory grows while the first "
                       "maps and battles load")
    if args.rss_bound_mb is not None:
        try:
            problem = cadence_error(args.rss_every)
        except (OSError, ValueError) as error:
            parser().error(str(error))
        if problem:
            parser().error(f"--rss-every: {problem}")
    if args.rss_bound_mb is not None and args.rss_probe_save is None:
        parser().error("--rss-bound-mb needs --rss-probe-save: the memory bracket closes the check")
    probe_save = args.rss_probe_save.resolve(strict=True) if args.rss_probe_save else None
    if probe_save and args.from_save:
        parser().error("--rss-probe-save needs a new-game tape: a save-start tape owns slot 1")
    checkpoints = args.checkpoints.resolve(strict=True) if args.checkpoints else None
    if args.expect_cell:
        parts = args.expect_cell.split(",")
        if len(parts) != 2 or any(not part.isdecimal() for part in parts):
            parser().error("--expect-cell is decimal x,y")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    try:
        run_root = create_run_root(out / "run-root", pack=pack, source=ROOT,
                                   library=args.library)
    except GodotError as error:
        print(f"native tape: {error}")
        return 1
    try:
        return replay_from(args, run_root, tape, source, expected, written, pack,
                           probe_save, checkpoints, out)
    finally:
        # The receipt keeps run-root.json (the library's sha256), not the copy.
        run_root.release()


def replay_from(args, run_root, tape, source, expected, written, pack, probe_save,
                checkpoints, out) -> int:
    """The replay itself, from `run_root`; `replay` checked its arguments."""
    saves = out / "saves"
    saves.mkdir()
    native_report = out / "native.json"
    snapshot = out / "slot_1.snapshot.sram"
    run_log = out / "godot-run.log"
    godot_log = out / "godot.log"
    capture = out / "selected-1280x800.png"
    tape_sha_before = sha256(tape)
    observations_path = getattr(args, "observations", None)
    try:
        observations = tape_observations.load_requests(observations_path, tape_sha_before) if observations_path else []
    except (OSError, ValueError) as error:
        print(f"native tape: invalid observations: {error}")
        return 1
    observations_file = out / "observations.json"
    if observations:
        observations_file.write_text(json.dumps(observations, indent=2) + "\n")
    observation_dir = out / "observations"
    observation_dir.mkdir()
    rendered = args.render_capture or any(item.get("capture", False) for item in observations)
    source_before = sha256(source) if source else None
    probe_sha = sha256(probe_save) if probe_save else None
    rss_cfg = memory_policy.rss_config() if probe_save else None
    if probe_save:
        # A copy: the source save is never opened for writing.
        (saves / f"slot_{rss_cfg['probe_slot'] + 1}.sram").write_bytes(probe_save.read_bytes())
    expected_sha = sha256(expected) if expected else None
    written_sha = sha256(written) if written else None
    # No inherited selector, autostart, retail-pace or load-slot override may
    # turn an ordinary-input replay into a debug fixture.
    removed_psiv_keys = sorted(key for key in os.environ if key.startswith("PSIV_"))
    env = {key: value for key, value in os.environ.items()
           if not key.startswith("PSIV_")}
    env.update({
        # The run root's link to the pack's real path, resolved once.
        "PSIV_RUNTIME_PACK": str(run_root.pack),
        "PSIV_SAVE_DIR": str(saves),
        "PSIV_NATIVE_TAPE": "1",
        "PSIV_DEBUG_ROUTE": "1",  # endpoint observation only
        "PSIV_TAPE_FILE": str(tape),
        "PSIV_TAPE_SOURCE_SAVE": str(source) if source else "",
        "PSIV_TAPE_EXPECT_SAVE": str(expected) if expected else "",
        "PSIV_TAPE_EXPECT_MAP": str(args.expect_map) if args.expect_map is not None else "",
        "PSIV_TAPE_EXPECT_CELL": args.expect_cell or "",
        "PSIV_TAPE_REQUIRE_SAVE_SLOT": "0" if written else "",
        "PSIV_TAPE_REPORT": str(native_report),
        "PSIV_TAPE_SNAPSHOT_OUT": str(snapshot),
        "PSIV_TAPE_CAPTURE": str(capture) if args.render_capture else "",
        "PSIV_TAPE_CHECKPOINTS": str(checkpoints) if checkpoints else "",
        "PSIV_TAPE_OBSERVATIONS": str(observations_file) if observations else "",
        "PSIV_TAPE_OBSERVATION_DIR": str(observation_dir),
        "PSIV_TAPE_STOP_AT": str(args.stop_at) if args.stop_at is not None else "",
        "PSIV_TAPE_RSS_EVERY": str(args.rss_every) if args.rss_every is not None else "",
        **({"PSIV_TAPE_PROBE_SLOT": str(rss_cfg["probe_slot"]), "PSIV_TAPE_PROBE_SHA256": probe_sha,
            "PSIV_TAPE_PROBE_SAVE": str(probe_save),
            "PSIV_TAPE_PROBE_RUN_SLOT": rss_cfg["run_slot_file"],
            "PSIV_TAPE_PROBE_SETTLE": str(rss_cfg["probe_settle_frames"]),
            "PSIV_TAPE_PROBE_SAMPLES": str(rss_cfg["probe_samples"]),
            "PSIV_TAPE_PROBE_EVERY": str(rss_cfg["probe_sample_every"]),
            "PSIV_TAPE_PROBE_TIMEOUT": str(rss_cfg["probe_timeout_frames"])}
           if probe_save else {}),
        "LIBGL_ALWAYS_SOFTWARE": "1",
    })
    if args.drop_pad_at is not None:
        env["PSIV_TAPE_DROP_AT"] = str(args.drop_pad_at)
    if rendered:
        prefix = ("xvfb-run", "-a")
        flags = ["--display-driver", "x11", "--rendering-method", "gl_compatibility",
                 "--rendering-driver", "opengl3", "--audio-driver", "Dummy", "--fixed-fps", "60"]
    else:
        prefix = ()
        flags = ["--headless", "--disable-render-loop", "--audio-driver", "Dummy",
                 "--fixed-fps", "60"]
    try:
        command = godot_command(run_root, *flags, "--log-file", str(godot_log), "--script",
                                str(ROOT / "tools/native/native_tape.gd"), prefix=prefix)
    except GodotError as error:
        print(f"native tape: {error}")
        return 1
    library = run_root.library
    code_paths = {"extension": library, "driver": ROOT / "tools/native/native_tape.gd",
                  "verifier": Path(__file__), "godot": Path(command[len(prefix)])}
    code_before = {name: file_identity(path) for name, path in code_paths.items()}
    git_before = source_identity()
    pack_manifest_before = sha256(pack / "manifest.json")
    saves_before = checkpoint_save_hashes(checkpoints)
    start = time.monotonic()
    started_at_utc = datetime.now(timezone.utc).isoformat()
    mapped = None
    with run_log.open("w") as handle, sigterm_raises():
        process = subprocess.Popen(command, cwd=ROOT, env=env, stdout=handle,
                                   stderr=subprocess.STDOUT, start_new_session=True)
        deadline = start + args.timeout
        try:
            # A positive receipt must bind the code on disk to the library mapped
            # by this Godot process, not just to a later file with the same name.
            while process.poll() is None and time.monotonic() < deadline:
                mapped = mapped_extension_in_process_tree(process.pid, library.resolve())
                if mapped is not None:
                    break
                time.sleep(0.02)
            try:
                code = process.wait(timeout=max(0, deadline - time.monotonic()))
            except subprocess.TimeoutExpired:
                terminate_process_group(process)
                code = 124
        except BaseException:  # SIGINT/SIGTERM or an error: leave no Godot or Xvfb behind
            if process.returncode is None:
                terminate_process_group(process, grace_s=0.5)
            raise
    elapsed = time.monotonic() - start
    ended_at_utc = datetime.now(timezone.utc).isoformat()
    code_after = {name: file_identity(path) for name, path in code_paths.items()}
    git_after = source_identity()
    pack_manifest_after = sha256(pack / "manifest.json")
    tape_sha_after = sha256(tape)
    saves_after = checkpoint_save_hashes(checkpoints)
    identity_stable = identities_stable(code_before, code_after, git_before,
                                        git_after, pack_manifest_before,
                                        pack_manifest_after, tape_sha_before,
                                        tape_sha_after)
    # /proc/maps may report the underlying mount's device number while stat
    # sees its bind-mounted number; path and inode are the stable join here.
    mapped_library_matches = (mapped is not None
                              and mapped["path"] == code_before["extension"]["path"]
                              and mapped["inode"] == code_before["extension"]["inode"])
    source_after = sha256(source) if source else None
    # With the bracket, slot 1 holds the probe save again after the run; the
    # driver kept the run's own slot file beside it.
    live_slot = saves / (rss_cfg["run_slot_file"] if probe_save else "slot_1.sram")
    result = read_json_report(native_report, run_log)
    save_acks = result.get("camp_save_acks") if isinstance(result, dict) else None
    acknowledged = (isinstance(save_acks, list) and len(save_acks) == 3
                    and isinstance(save_acks[0], int) and save_acks[0] > 0)
    receipt = {
        "command": command, "exit_code": code, "elapsed_s": round(elapsed, 3),
        "started_at_utc": started_at_utc, "ended_at_utc": ended_at_utc,
        "code_identity_before": code_before, "code_identity_after": code_after,
        "source_identity_before": git_before, "source_identity_after": git_after,
        "identity_stable": identity_stable,
        "mapped_extension": mapped, "mapped_library_matches_preflight": mapped_library_matches,
        "pack_manifest_sha256_before": pack_manifest_before,
        "tape_sha256_before": tape_sha_before,
        "effective_psiv_env": {key: env[key] for key in sorted(env) if key.startswith("PSIV_")},
        "removed_inherited_psiv_keys": removed_psiv_keys,
        "run_root": run_root.record,
        "tape": str(tape), "tape_sha256": tape_sha_after,
        "source_save": str(source) if source else None,
        "source_sha256_before": source_before, "source_sha256_after": source_after,
        "live_slot_sha256": sha256(live_slot) if live_slot.is_file() else None,
        "expected_save": str(expected) if expected else None,
        "expected_sha256": expected_sha,
        "expected_written_save": str(written) if written else None,
        "expected_written_sha256": written_sha,
        "ordinary_save_matches": bool(written and live_slot.is_file()
                                      and sha256(live_slot) == written_sha),
        "ordinary_save_acknowledged": acknowledged,
        "snapshot_sha256": sha256(snapshot) if snapshot.is_file() else None,
        "pack": str(pack), "pack_manifest_sha256": pack_manifest_after,
        "native_report": result,
        "godot_log": str(godot_log), "run_log": str(run_log),
        "capture": str(capture) if capture.is_file() else None,
        "exit_leaks": logged_exit_leaks(run_log, godot_log),
    }
    receipt["checkpoints_file"] = str(checkpoints) if checkpoints else None
    receipt["checkpoint_saves_sha256"] = saves_before
    receipt["checkpoint_saves_stable"] = saves_before == saves_after
    receipt["checkpoints_passed"] = checkpoints_passed(result, checkpoints)
    receipt["observations"] = observations
    receipt["observations_passed"] = tape_observations.passed(observations, result, observation_dir)
    receipt["host_power"] = host_power()
    receipt["rss_probe_save"] = str(probe_save) if probe_save else None
    receipt["rss_probe_save_sha256_before"] = probe_sha
    receipt["rss_probe_save_sha256_after"] = sha256(probe_save) if probe_save else None
    receipt["rss"] = (rss_verdict((result or {}).get("rss_samples"), args.rss_warmup_frames,
                                  args.rss_bound_mb, args.rss_object_bound,
                                  probes=(result or {}).get("rss_probes"))
                      if args.rss_bound_mb is not None else None)
    receipt["pass"] = (
        code == 0 and result is not None and result.get("result") == "pass"
        and not receipt["exit_leaks"]
        and identity_stable and mapped_library_matches
        and source_before == source_after
        and receipt["rss_probe_save_sha256_before"] == receipt["rss_probe_save_sha256_after"]
        and (source is None or (result.get("source_hash_verified_before_copy") is True
                                and result.get("source_copied") is True))
        and snapshot.is_file()
        and receipt["checkpoints_passed"] and receipt["checkpoint_saves_stable"]
        and receipt["observations_passed"]
        and (receipt["rss"] is None or receipt["rss"]["pass"])
        and (expected is None or receipt["snapshot_sha256"] == expected_sha)
        and (written is None or (receipt["ordinary_save_acknowledged"]
                                and receipt["ordinary_save_matches"]))
    )
    receipt_path = out / "receipt.json"
    receipt_path.write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n")
    if receipt["rss"] is not None:
        rss = receipt["rss"]
        if rss.get("static_available") is False:
            print("native tape: release-template memory coverage: counted Rust heap, Godot "
                  "objects and cache ceilings; Godot static bytes and orphan monitor unavailable; "
                  "RSS is diagnostic only")
        if "rust_heap" in rss:
            bracket = rss["bracket"]
            print(f"native tape: RSS bracket {'PASS' if bracket['pass'] else 'FAIL'}; " + (
                f"end probe over start: Godot static +{bracket['static_growth_mb']} MB, "
                f"live Rust +{bracket['rust_live_growth_mb']} MB (RSS residual "
                f"{bracket['residual_growth_mb']:+} MB, not judged), objects "
                f"+{bracket['object_growth']}" if "static_growth_mb" in bracket
                else bracket["reason"]))
            print(f"native tape: RSS {'PASS' if rss['pass'] else 'FAIL'}; frames "
                  f"{rss['baseline_frame']}..{rss['last_frame']}: live Rust heap "
                  f"+{rss['rust_heap']['growth_mb']} MB; field floors over "
                  f"{rss['floor_frames']} frames: Godot static "
                  f"+{rss['godot_static']['growth_mb']} MB (map {rss['godot_static']['worst_map']}"
                  f"{', outside caches' if rss['godot_static'].get('outside_caches') else ''}), "
                  f"objects +{rss['objects']['growth']} (map {rss['objects']['worst_map']}"
                  f"{', outside caches' if rss['objects'].get('outside_caches') else ''}), drift "
                  f"{rss['static_drift']['drift_mb']} MB and {rss['object_drift']['drift']} objects; "
                  f"widest coverage gap {rss['coverage']['widest_gap_frames']} frames "
                  f"(reported; limit {rss['gap_limit_frames']}); bounds {rss['bound_mb']} MB, "
                  f"{rss['object_bound']} objects; {len(rss['maps'])} maps judged, "
                  f"{len(rss['maps_unjudged'])} unjudged; RSS {rss['rss_mb']['baseline']} -> "
                  f"{rss['rss_mb']['last']} MB")
        else:
            print(f"native tape: RSS FAIL; {rss['reason']}")
    for line in receipt["exit_leaks"]:
        print(f"native tape: Godot reported at exit: {line}")
    print(f"native tape: {'PASS' if receipt['pass'] else 'FAIL'}; "
          f"{elapsed:.2f}s; receipt={receipt_path}")
    return 0 if receipt["pass"] else 1


if __name__ == "__main__":
    sys.exit(main())
