"""The one runner behind tools/verify_ending_staff.py and verify_ending_credits.py.

Both regenerate an Ending scene's oracle frames and native captures in one
scene run and hand them to psiv-native-verify, which owns acceptance and file
identity in Rust. A scene differs only in its `EndingScene` row: the verifier
operation prefix, the native driver, its output variable and the tick Godot
quits at. Rendering pauses between observations; simulation never skips frames.
All ROM-derived inputs and outputs stay local, under build/ending-<name>/.
"""
from __future__ import annotations

import argparse
from dataclasses import dataclass
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
from oracle import host_binary  # noqa: E402
from tools.certify import GODOT_FLAGS, compare, xvfb_display  # noqa: E402
from tools import native_verifier  # noqa: E402
from tools.native_verifier import git_info, utc_stamp  # noqa: E402
from tools.godot import (create_run_root, exit_leaks_binary, godot_command,  # noqa: E402
                         logged_exit_leaks)
from tools.heavy_lock import EXTENSION, GODOT, hold_heavy_lock  # noqa: E402

#: Seconds the native scene run may take before `timeout` ends it.
NATIVE_TIMEOUT_S = 1200


@dataclass(frozen=True)
class EndingScene:
    """What one Ending verifier varies."""
    name: str          # "staff": operations ending-staff-*, build/ending-staff/
    output_env: str    # the variable the native driver writes its captures under
    quit_after: int    # the tick Godot quits at, past the scene's last observation
    driver: str        # the native driver, under tools/native/


def run(command, log, env=None):
    print("running:", " ".join(map(str, command)), flush=True)
    with log.open("w") as stream:
        result = subprocess.run(command, env=env, stdout=stream, stderr=subprocess.STDOUT)
    if result.returncode:
        raise RuntimeError(f"exit {result.returncode}: {log}")


def reexec_under_heavy(argv) -> None:
    """The machine slot precedes the repo lock, as it does for full gates. A
    machine without the `heavy` wrapper has no slot to take, so the run goes on
    under the repo lock alone."""
    if not os.environ.get("HEAVY_JOBS") and shutil.which("heavy"):
        os.execvp("heavy", ["heavy", "--", sys.executable, *argv])


def native_run(scene: EndingScene, output: Path) -> tuple[list[str], dict]:
    """The native scene run on its own Xvfb display; returns its exit leaks,
    from the captured output and Godot's `--log-file`, and the run root record."""
    with hold_heavy_lock(lock_class=GODOT):
        run_root = create_run_root(output / "run-root", source=ROOT)
        try:
            saves = output / "saves"
            saves.mkdir()
            env = {k: v for k, v in os.environ.items()
                   if not k.startswith("PSIV_DEBUG_") and k not in ("PSIV_LOAD_SLOT", "XAUTHORITY")}
            env.update(PSIV_DEBUG_EVENT="0x8021", PSIV_DEBUG_ROUTE="1", PSIV_DEBUG_SCENE_TICKS="1",
                       PSIV_SAVE_DIR=str(saves), PSIV_RUNTIME_PACK=str(run_root.pack),
                       LIBGL_ALWAYS_SOFTWARE="1", **{scene.output_env: str(output)})
            godot_log = output / "godot.log"
            command = godot_command(run_root, "--log-file", str(godot_log), *GODOT_FLAGS,
                                    "--quit-after", str(scene.quit_after),
                                    "--script", str(ROOT / "tools/native" / scene.driver),
                                    prefix=("timeout", str(NATIVE_TIMEOUT_S)))
            with xvfb_display(output / "xvfb.log") as display:
                run(command, output / "native.log", {**env, "DISPLAY": display})
            leaks = logged_exit_leaks(*(log for log in (output / "native.log", godot_log)
                                        if log.is_file()))
        finally:
            run_root.release()
    return leaks, run_root.record


def verify(scene: EndingScene, build: bool) -> int:
    os.chdir(ROOT)
    output = ROOT / "build" / f"ending-{scene.name}" / utc_stamp(datetime.now(timezone.utc))
    output.mkdir(parents=True)
    started = time.monotonic()
    operation = f"ending-{scene.name}"
    native_verifier.prepare()
    plan = native_verifier.verify({"operation": f"{operation}-plan"})
    with hold_heavy_lock(lock_class=EXTENSION):
        if build:
            run(["cargo", "build", "--manifest-path", "rust/Cargo.toml",
                 "-p", "psiv-godot", "-p", "psiv-compare"], output / "build.log")
        exit_leaks_binary()
    oracle = output / "oracle"
    oracle.mkdir()
    command = [str(host_binary.ensure()),
               "--core", "oracle/core/genesis_plus_gx_libretro.so", "--rom", "Phantasy Star IV (USA).md",
               "--map", "oracle/ram_map.tsv", "--tape", plan["tape"],
               "--out", "/dev/null", "--dump-frames",
               ",".join(str(pair["frame"]) for pair in plan["pairs"]), "--dump-frames-dir", str(oracle)]
    for patch in plan["patches"]:
        command += ["--ram-patch", patch]
    run(command, output / "oracle.log")
    native_verifier.verify({"operation": f"{operation}-oracle", "directory": str(oracle)})
    leaks, run_root_record = native_run(scene, output)
    captures = native_verifier.verify({"operation": f"{operation}-observations",
                                       "directory": str(output)})
    comparisons = []
    for native, pair in zip(captures, plan["pairs"]):
        label, frame = pair["label"], pair["frame"]
        rmse, report = compare(output / f"{label}.png", oracle / f"frame_{frame}.png", plan["region"])
        comparisons.append({"label": native["label"], "rmse": rmse, "comparison": report})
    control = plan["negative_control"]
    rmse, report = compare(output / f"{control['native_label']}.png",
                           oracle / f"frame_{control['oracle_frame']}.png", plan["region"])
    request = {"operation": operation, "directory": str(output), "root": str(ROOT),
               "comparisons": comparisons, "negative_control": {"rmse": rmse, "comparison": report},
               "exit_leaks": leaks, "metadata": {"git": git_info(ROOT), "run_root": run_root_record,
               "elapsed_s": round(time.monotonic() - started, 2)}}
    (output / "comparisons.json").write_text(json.dumps(request, indent=2) + "\n")
    receipt = native_verifier.verify(request)
    (output / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
    print(json.dumps(receipt, indent=2))
    return 0


def main(scene: EndingScene, description: str, argv=None) -> int:
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument("--no-build", action="store_true")
    args = parser.parse_args(argv)
    reexec_under_heavy(sys.argv)
    try:
        return verify(scene, build=not args.no_build)
    except (OSError, RuntimeError, ValueError) as error:
        print(f"ending {scene.name}: {error}", file=sys.stderr)
        return 1
