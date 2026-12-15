"""The native verifier must reject changed code, even with a passing game."""

from pathlib import Path
import hashlib
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest

from unittest import mock
import contextlib
import io
import json

from tests import scratch_git
from tools import memory_policy, verify_native_tape
from tools.godot import required_version
from tools.heavy_lock import (HEAVY_LOCK_ENV, HELD_CLASS_ENV, HELD_ENV, HELD_SLOTS_ENV,
                              PRIORITY_ENV)
from tools.verify_native_tape import (checkpoint_save_hashes, checkpoints_passed,
                                      file_identity, host_power, identities_stable,
                                      read_json_report, source_identity,
                                      terminate_process_group)

EVERY = 2500


def samples(*rows, every=EVERY, residual=0.0):
    """One synthetic RSS sample per row of (rss_mb, static_mb, objects, map[, activity])."""
    out = []
    for i, row in enumerate(rows):
        rss, static, objects, map_id, *rest = row
        out.append({"frame": every * (i + 1), "elapsed_ms": 1000 * (i + 1),
                    "rss_kb": int(rss * 1024), "static_kb": int(static * 1024),
                    "rust_live_bytes": int((rss - static - residual) * 1024 * 1024),
                    "objects": int(objects), "map": map_id,
                    "activity": rest[0] if rest else "field"})
    return out


def _probe_cache(entries=0, textures=None, nodes=0, other=0, mb=0.0, ceiling=100):
    return {"entries": float(entries),
            "textures": float(entries if textures is None else textures),
            "nodes": float(nodes), "other_objects": float(other),
            "bytes": float(int(mb * 1024 * 1024)), "ceiling": float(ceiling)}


def probe(static=100, objects=2800, extension=150, settled=True, count=None,
          caches=None, orphans=0, per_texture=2, residual=0.0, monitor=True):
    """A settled synthetic bracket probe shaped from `psiv-native-verify`'s `rss-config`."""
    cfg = memory_policy.rss_config()
    settle = cfg["probe_settle_frames"]
    every = cfg["probe_sample_every"]
    sample_count = cfg["probe_samples"] if count is None else count
    caches = caches if caches is not None else {"battle_command_tiles": _probe_cache()}
    return {"settled": settled, "frames_waited": settle + 2000,
            "objects_per_texture": per_texture, "orphan_monitor_alive": monitor,
            "samples": [{"frame": settle + every * (i + 1),
                         "rss_kb": int((static + extension + residual) * 1024),
                         "rust_live_bytes": int(extension * 1024 * 1024),
                         "static_kb": int(static * 1024), "objects": objects,
                         "orphan_nodes": orphans, "nodes": 30, "caches": caches,
                         "activity": "field", "map": 19} for i in range(sample_count)]}


def bracket(start_static=100, end_static=100, start_objects=2800, end_objects=2800,
            start_extension=150, end_extension=150):
    return {"start": probe(start_static, start_objects, start_extension),
            "end": probe(end_static, end_objects, end_extension)}


#: Every case's heavy lock is a throwaway file, never the repository's own: the
#: verifiers take a godot slot themselves, and a held real lock must not stall
#: (or be stalled by) these cases.
_LOCK_DIR = tempfile.TemporaryDirectory(prefix="native-lock-")
_LOCK_ENV = mock.patch.dict(os.environ, {HEAVY_LOCK_ENV: str(Path(_LOCK_DIR.name) / "heavy.lock")})


def setUpModule():
    _LOCK_ENV.start()  # first, so its stop restores the markers popped below
    for key in (HELD_ENV, HELD_CLASS_ENV, HELD_SLOTS_ENV, PRIORITY_ENV):
        os.environ.pop(key, None)


def tearDownModule():
    _LOCK_ENV.stop()
    _LOCK_DIR.cleanup()


class NativeTapeIdentityGuard(unittest.TestCase):
    def test_direct_cli_imports_the_file_list_owner_without_pythonpath(self):
        root = Path(__file__).resolve().parents[1]
        env = dict(os.environ)
        env.pop("PYTHONPATH", None)
        run = subprocess.run([sys.executable, str(root / "tools/verify_native_tape.py"),
                              "--help"], cwd=root, env=env,
                             capture_output=True, text=True)
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertIn("--tape", run.stdout)

    def test_cli_help_and_parser_never_invoke_native_verifier_or_cargo(self):
        with mock.patch.object(memory_policy, "_resolve",
                               side_effect=AssertionError("unexpected helper lookup")):
            args = verify_native_tape.parser().parse_args(["--tape", "t", "--out", "o"])
        self.assertIsNone(args.rss_object_bound)
        if os.name != "nt":
            root = Path(__file__).resolve().parents[1]
            with tempfile.TemporaryDirectory() as directory:
                cargo = Path(directory) / "cargo"
                cargo.write_text("#!/bin/sh\necho unexpected cargo >&2\nexit 99\n")
                cargo.chmod(0o755)
                env = dict(os.environ, PATH=directory + os.pathsep + os.environ["PATH"])
                env.pop("PSIV_NATIVE_VERIFY_BINARY", None)
                run = subprocess.run([sys.executable, str(root / "tools/verify_native_tape.py"),
                                      "--help"], cwd=root, env=env,
                                     capture_output=True, text=True)
                self.assertEqual(run.returncode, 0, run.stderr)
                self.assertIn("--rss-object-bound", run.stdout)

    def test_frame_addressed_requests_are_accepted_by_the_replay_entrypoint(self):
        args = verify_native_tape.parser().parse_args([
            "--tape", "run.tape", "--out", "native-output",
            "--observations", "requests.json"])
        self.assertEqual(args.observations, Path("requests.json"))

    def test_changed_extension_or_driver_cannot_keep_a_stable_receipt(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            paths = {"extension": root / "libpsiv_godot.so",
                     "driver": root / "native_tape.gd"}
            for name, path in paths.items():
                path.write_bytes(f"stub {name}".encode())
            before = {name: file_identity(path) for name, path in paths.items()}
            git = {"head": "fixed", "dirty_paths": [], "diff_sha256": "fixed"}
            self.assertTrue(identities_stable(before, before, git, git,
                                              "pack", "pack", "tape", "tape"))
            for changed in paths:
                with self.subTest(changed=changed):
                    before = {name: file_identity(path) for name, path in paths.items()}
                    original = paths[changed].read_bytes()
                    paths[changed].write_bytes(original + b" changed")
                    after = {name: file_identity(path) for name, path in paths.items()}
                    self.assertNotEqual(before[changed]["sha256"], after[changed]["sha256"])
                    self.assertFalse(identities_stable(before, after, git, git,
                                                       "pack", "pack", "tape", "tape"))
                    paths[changed].write_bytes(original)

    def test_untracked_directory_symlink_is_hashed_without_following_it(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            scratch_git.init(root, branch=None)
            subprocess.run(["git", "-C", str(root), "-c", "user.name=Test",
                            "-c", "user.email=test@example.invalid", "commit",
                            "--allow-empty", "-qm", "base"], check=True)
            link = root / "runtime-pack"
            first = root / "missing-protected-assets"
            link.symlink_to(first, target_is_directory=True)
            before = source_identity(root)
            self.assertEqual(before["repository_entries"]["runtime-pack"]["kind"],
                             "symlink")
            self.assertEqual(before["repository_entries"]["runtime-pack"]["link_sha256"],
                             hashlib.sha256(os.fsencode(str(first))).hexdigest())
            link.unlink()
            link.symlink_to(root / "another-missing-directory", target_is_directory=True)
            after = source_identity(root)
            self.assertNotEqual(before["repository_entries"], after["repository_entries"])
            self.assertFalse(identities_stable({}, {}, before, after,
                                               "pack", "pack", "tape", "tape"))

    def test_quoted_and_newline_filename_keeps_its_actual_path(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            scratch_git.init(root, branch=None)
            subprocess.run(["git", "-C", str(root), "-c", "user.name=Test",
                            "-c", "user.email=test@example.invalid", "commit",
                            "--allow-empty", "-qm", "base"], check=True)
            name = 'new "quote"\nline.txt'
            path = root / name
            path.write_bytes(b"first")
            before = source_identity(root)
            self.assertEqual(before["repository_entries"][name]["sha256"],
                             hashlib.sha256(b"first").hexdigest())
            self.assertIn({"status": "??", "path": name}, before["dirty_status"])
            path.write_bytes(b"second")
            after = source_identity(root)
            self.assertNotEqual(before["repository_entries"], after["repository_entries"])
            self.assertFalse(identities_stable({}, {}, before, after,
                                               "pack", "pack", "tape", "tape"))

    def test_timeout_cleanup_kills_owned_child_not_only_shell(self):
        with tempfile.TemporaryDirectory() as directory:
            pid_file = Path(directory) / "child.pid"
            # The pid is written beside the file and renamed into place: the
            # file appears with its contents, never empty between its creation
            # and the write.
            parent_code = (
                "import pathlib, subprocess, sys, time; "
                "child=subprocess.Popen([sys.executable, '-c', "
                "'import signal,time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(60)']); "
                "staged=pathlib.Path(sys.argv[1] + '.tmp'); staged.write_text(str(child.pid)); "
                "staged.replace(sys.argv[1]); time.sleep(60)"
            )
            parent = subprocess.Popen([sys.executable, "-c", parent_code,
                                       str(pid_file)], start_new_session=True)
            child_pid = None
            try:
                deadline = time.monotonic() + 5
                while not pid_file.is_file() and time.monotonic() < deadline:
                    time.sleep(0.02)
                self.assertTrue(pid_file.is_file())
                child_pid = int(pid_file.read_text())
                terminate_process_group(parent, grace_s=0.2)
                self.assertIsNotNone(parent.returncode)
                child_stat = Path(f"/proc/{child_pid}/stat")
                deadline = time.monotonic() + 2
                while True:
                    try:
                        state = child_stat.read_text().split(") ", 1)[1][0]
                    except FileNotFoundError:
                        break
                    if state in {"Z", "X"}:
                        break
                    if time.monotonic() >= deadline:
                        self.fail(f"owned child {child_pid} survived timeout cleanup: {state}")
                    time.sleep(0.02)
            finally:
                if parent.poll() is None:
                    terminate_process_group(parent, grace_s=0.1)
                if child_pid is not None:
                    try:
                        state = Path(f"/proc/{child_pid}/stat").read_text().split(") ", 1)[1][0]
                    except FileNotFoundError:
                        pass
                    else:
                        if state not in {"Z", "X"}:
                            os.kill(child_pid, signal.SIGKILL)


class NativeReport(unittest.TestCase):
    def test_a_truncated_report_names_the_file_and_the_log(self):
        with tempfile.TemporaryDirectory() as temp:
            report, log = Path(temp) / "report.json", Path(temp) / "run.log"
            self.assertIsNone(read_json_report(report, log))
            report.write_text('{"camp_save_acks": [1, ')
            with self.assertRaisesRegex(ValueError, "report.json is not valid JSON.*run.log"):
                read_json_report(report, log)
            report.write_text('{"pass": true}')
            self.assertEqual(read_json_report(report, log), {"pass": True})


class NativeTapeHostPower(unittest.TestCase):
    def test_host_power_reads_supplies_the_cpu_cap_and_the_load(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "sys/class/power_supply/AC").mkdir(parents=True)
            (root / "sys/class/power_supply/AC/type").write_text("Mains\n")
            (root / "sys/class/power_supply/AC/online").write_text("1\n")
            cpufreq = root / "sys/devices/system/cpu/cpu0/cpufreq"
            cpufreq.mkdir(parents=True)
            (cpufreq / "bios_limit").write_text("2300000\n")
            (root / "proc").mkdir()
            (root / "proc/loadavg").write_text("2.68 2.41 2.31 3/912 130360\n")
            power = host_power(root / "sys", root / "proc")
        self.assertEqual(power["power_supply"]["AC"]["online"], "1")
        self.assertIsNone(power["power_supply"]["AC"]["status"])
        self.assertEqual(power["cpu0_bios_limit_khz"], "2300000")
        self.assertIsNone(power["cpu0_scaling_max_freq_khz"])
        self.assertEqual(power["loadavg"], "2.68 2.41 2.31 3/912 130360")


FAKE_GODOT = """#!{python}
# Stands in for Godot: answers the resolver's version query, then writes the
# driver's report and slot snapshot. A real replay runs long after the verifier
# has read its process map; this one stays up until the stand-in for that read
# has run (it leaves FAKE_MAPPED_SIGNAL), or the replay could end before the
# verifier first looks, and the receipt would rightly fail unbound (#369).
import json, os, sys, time
if sys.argv[1:] == ["--version"]:
    print("{version}.stable.official.fake")
    sys.exit(0)
samples = json.loads(os.environ["FAKE_RSS_SAMPLES"])
probes = json.loads(os.environ["FAKE_RSS_PROBES"])
slot = os.environ.get("PSIV_TAPE_PROBE_SLOT")
if slot is not None:
    # The probe save the verifier copied is where the driver looks for it.
    path = os.path.join(os.environ["PSIV_SAVE_DIR"], "slot_%d.sram" % (int(slot) + 1))
    assert open(path, "rb").read() == b"probe save", path
with open(os.environ["PSIV_TAPE_SNAPSHOT_OUT"], "wb") as out:
    out.write(b"slot")
with open(os.environ["PSIV_TAPE_REPORT"], "w") as out:
    json.dump({{"result": "pass", "rss_samples": samples, "rss_probes": probes}}, out)
deadline = time.monotonic() + 30  # under the cases' --timeout 60
while not os.path.exists(os.environ["FAKE_MAPPED_SIGNAL"]) and time.monotonic() < deadline:
    time.sleep(0.01)
"""


class NativeTapeReceiptRss(unittest.TestCase):
    """`main` itself: a failing RSS verdict fails the receipt, everything else
    being a pass (Godot, the process map and Git are stood in for)."""

    def run_main(self, rows, extra=(), probes=None, maps_checkout=False, observed=True,
                 sample_records=None):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            probe_save = root / "academy.sram"
            probe_save.write_bytes(b"probe save")
            extra = [str(probe_save) if arg == "PROBE" else arg for arg in extra]
            # The run root copies the project's files as Git lists them.
            scratch_git.init(root, branch=None)
            (root / "godot").mkdir()
            (root / "godot/project.godot").write_text("[application]\n")
            library = root / "rust/target/debug/libpsiv_godot.so"
            library.parent.mkdir(parents=True)
            library.write_bytes(b"extension")
            (root / "tools/native").mkdir(parents=True)
            (root / "tools/native/native_tape.gd").write_text("# driver\n")
            pack = root / "pack"
            pack.mkdir()
            (pack / "manifest.json").write_text("{}")
            tape = root / "run.tape"
            tape.write_text("tape")
            godot = root / "godot-bin"
            godot.write_text(FAKE_GODOT.format(python=sys.executable, version=required_version()))
            godot.chmod(0o755)
            signal_path = root / "mapped-observed"
            def mapped(pid, path):  # Godot maps the run root's snapshot
                if maps_checkout:  # negative control: the checkout's own library
                    path = library.resolve()
                signal_path.touch()  # the fake Godot may exit now
                if not observed:  # negative control: it exited before the first look
                    return None
                return {"path": str(path), "inode": path.stat().st_ino}
            fake_probes = (probes if probes is not None
                           else (bracket() if "--rss-bound-mb" in extra else {}))
            env = {"FAKE_MAPPED_SIGNAL": str(signal_path),
                   "FAKE_RSS_SAMPLES": json.dumps(samples(*rows) if sample_records is None else sample_records),
                   "FAKE_RSS_PROBES": json.dumps(fake_probes)}
            with mock.patch.object(verify_native_tape, "ROOT", root), \
                    mock.patch.dict(os.environ, {"PSIV_GODOT": str(godot)}), \
                    mock.patch.object(verify_native_tape, "exit_leaks_binary"), \
                    mock.patch.object(verify_native_tape, "logged_exit_leaks", return_value=[]), \
                    mock.patch.object(verify_native_tape, "mapped_extension_in_process_tree",
                                      side_effect=mapped), \
                    mock.patch.object(verify_native_tape, "source_identity",
                                      return_value={"head": "test"}), \
                    mock.patch.dict(os.environ, env), \
                    contextlib.redirect_stdout(io.StringIO()):
                code = verify_native_tape.main([
                    "--tape", str(tape), "--pack", str(pack), "--out", str(root / "out"),
                    "--timeout", "60", "--rss-every", "2500", *extra])
                receipt = json.loads((root / "out/receipt.json").read_text())
                receipt["_run_root_left"] = sorted(
                    entry.name for entry in (root / "out/run-root").iterdir())
        return code, receipt

    def test_the_replay_runs_from_a_run_root_and_records_its_library(self):
        code, receipt = self.run_main([(300, 100, 10, 1)] * 6)
        self.assertEqual(code, 0)
        run_root = receipt["run_root"]
        self.assertEqual(run_root["library_sha256"], hashlib.sha256(b"extension").hexdigest())
        command = receipt["command"]
        self.assertEqual(command[command.index("--path") + 1], run_root["projects"][0])
        self.assertEqual(receipt["effective_psiv_env"]["PSIV_RUNTIME_PACK"], run_root["pack"])
        self.assertEqual(receipt["code_identity_before"]["extension"]["path"],
                         run_root["library"])
        # The owner keeps the record and drops the bulk once the run ends.
        self.assertEqual(receipt["_run_root_left"], ["run-root.json"])

    def test_negative_control_godot_mapping_the_checkout_library_fails(self):
        code, receipt = self.run_main([(300, 100, 10, 1)] * 6, maps_checkout=True)
        self.assertEqual(code, 1)
        self.assertIs(receipt["mapped_library_matches_preflight"], False)
        self.assertIs(receipt["pass"], False)

    def test_negative_control_a_godot_never_seen_mapping_its_library_fails(self):
        code, receipt = self.run_main([(300, 100, 10, 1)] * 6, observed=False)
        self.assertEqual(code, 1)
        self.assertIsNone(receipt["mapped_extension"])
        self.assertIs(receipt["mapped_library_matches_preflight"], False)
        self.assertIs(receipt["pass"], False)

    def test_a_flat_run_passes_and_a_failing_rss_verdict_fails_the_receipt(self):
        bound = ("--rss-warmup-frames", "5000", "--rss-bound-mb", "16", "--rss-probe-save", "PROBE")
        flat = [(300, 100, 10, 1)] * 6
        code, receipt = self.run_main(flat, bound)
        self.assertEqual(code, 0, receipt.get("rss"))
        self.assertIs(receipt["pass"], True)
        self.assertEqual(receipt["rss"]["object_bound"],
                         memory_policy.rss_config()["default_object_bound"])
        growing = [(300, 100, 10, 1)] * 4 + [(400, 100, 10, 1), (500, 100, 10, 1)]
        code, receipt = self.run_main(growing, bound)
        self.assertEqual(code, 1)
        self.assertIs(receipt["rss"]["pass"], False)
        self.assertIs(receipt["pass"], False)
        # The bracket alone: a flat run whose end probe holds 40 MB more.
        code, receipt = self.run_main(flat, bound, bracket(end_static=140))
        self.assertEqual(code, 1)
        self.assertIs(receipt["rss"]["bracket"]["pass"], False)
        self.assertEqual(receipt["rss"]["bracket"]["static_growth_mb"], 40.0)
        self.assertEqual(receipt["rss_probe_save_sha256_before"],
                         receipt["rss_probe_save_sha256_after"])

    def test_release_probe_failures_write_a_failed_receipt_and_report_without_crashing(self):
        bound = ("--rss-warmup-frames", "5000", "--rss-bound-mb", "16", "--rss-probe-save", "PROBE")
        for defect in ("missing", "unsettled", "unreadable", "malformed", "capability"):
            with self.subTest(defect=defect):
                recorded = samples(*([(250, 0, 2800, 1)] * 8))
                probes = bracket()
                for item in recorded + probes["start"]["samples"] + probes["end"]["samples"]:
                    item.update(static_available=False, static_kb=0)
                for probe in probes.values():
                    probe.update(orphan_monitor_available=False, orphan_monitor_alive=False)
                if defect == "missing":
                    probes.pop("end")
                elif defect == "unsettled":
                    probes["end"]["settled"] = False
                elif defect == "unreadable":
                    probes["end"]["samples"][0]["rss_kb"] = 0
                elif defect == "malformed":
                    probes["end"]["samples"][0].pop("caches")
                else:
                    probes["end"]["orphan_monitor_available"] = True
                code, receipt = self.run_main([], bound, probes=probes, sample_records=recorded)
                self.assertEqual(code, 1)
                self.assertFalse(receipt["pass"])
                self.assertFalse(receipt["rss"]["bracket"]["pass"])
                self.assertIsInstance(receipt["rss"]["bracket"]["reason"], str)
                self.assertNotIn("static_growth_mb", receipt["rss"]["bracket"])

    def test_a_bound_without_a_warmup_sample_or_at_a_coarse_cadence_is_refused(self):
        for extra in (("--rss-bound-mb", "16", "--rss-probe-save", "PROBE"),
                      ("--rss-warmup-frames", "2499", "--rss-bound-mb", "16",
                       "--rss-probe-save", "PROBE"),
                      # No bracket: the probe save is required.
                      ("--rss-warmup-frames", "5000", "--rss-bound-mb", "16"),
                      # A cadence too coarse for the floor window (FLOOR_FRAMES).
                      ("--rss-every", "25000", "--rss-warmup-frames", "25000",
                       "--rss-bound-mb", "16", "--rss-probe-save", "PROBE")):
            with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
                self.run_main([(300, 100, 10, 1)] * 6, extra)

class DriverCheckpoints(unittest.TestCase):
    """The tape verifier's side of the contract."""

    def listed(self, root: Path, frames=(10, 15)):
        saves = []
        for index, frame in enumerate(frames):
            path = root / f"s{index}.sram"
            path.write_bytes(bytes([index]))
            saves.append({"frame": frame, "label": f"c{index}", "expect_save": str(path)})
        path = root / "checkpoints.json"
        path.write_text(json.dumps(saves))
        return path

    def test_every_checkpoint_must_be_reached_and_match(self):
        with tempfile.TemporaryDirectory() as directory:
            listed = self.listed(Path(directory))
            good = {"checkpoints": [{"label": "c0", "frame": 10, "match": True},
                                    {"label": "c1", "frame": 15, "match": True}]}
            self.assertTrue(checkpoints_passed(good, listed))
            self.assertTrue(checkpoints_passed(None, None))
            short = {"checkpoints": good["checkpoints"][:1]}
            wrong_frame = {"checkpoints": [dict(good["checkpoints"][0], frame=11),
                                           good["checkpoints"][1]]}
            differs = {"checkpoints": [good["checkpoints"][0],
                                       dict(good["checkpoints"][1], match=False)]}
            for bad in (None, {}, short, wrong_frame, differs):
                with self.subTest(bad=bad):
                    self.assertFalse(checkpoints_passed(bad, listed))

    def test_a_chapter_save_that_changes_during_the_replay_is_seen(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            listed = self.listed(root)
            before = checkpoint_save_hashes(listed)
            self.assertEqual(sorted(before), ["c0", "c1"])
            self.assertEqual(before, checkpoint_save_hashes(listed))
            (root / "s1.sram").write_bytes(b"changed")
            self.assertNotEqual(before, checkpoint_save_hashes(listed))
            self.assertEqual(checkpoint_save_hashes(None), {})


class TakesItsGodotSlot(unittest.TestCase):
    """The replay holds one godot-class slot of the heavy lock itself."""

    def held_while_replaying(self, *wrapper):
        seen = {}

        def replay(args):
            seen.update({key: os.environ.get(key) for key in (HELD_ENV, HELD_CLASS_ENV)})
            return 0

        with mock.patch.object(verify_native_tape, "replay", replay), wrapper[0] if wrapper \
                else contextlib.nullcontext():
            self.assertEqual(verify_native_tape.main(["--tape", "t", "--out", "o"]), 0)
        return seen

    def test_the_replay_holds_a_godot_slot_of_the_heavy_lock(self):
        lock = str(Path(os.environ[HEAVY_LOCK_ENV]).resolve())
        self.assertEqual(self.held_while_replaying(), {HELD_ENV: lock, HELD_CLASS_ENV: "godot"})

    def test_negative_control_under_an_exclusive_holder_it_takes_nothing_new(self):
        lock = str(Path(os.environ[HEAVY_LOCK_ENV]).resolve())
        outer = mock.patch.dict(os.environ, {HELD_ENV: lock, HELD_CLASS_ENV: "exclusive"})
        self.assertEqual(self.held_while_replaying(outer),
                         {HELD_ENV: lock, HELD_CLASS_ENV: "exclusive"})


if __name__ == "__main__":
    unittest.main()
