"""Cases for tools/certify.py, the single entry point for the certified pairs.

    PYTHONPATH=. python3 -m unittest tests.test_certify -v

Hermetic: no Godot, no oracle host, no local game assets. They pin the shape of
the pair table (so a pair cannot silently lose its hash or its recipe), the
hash check that stops a regenerated or edited oracle frame from re-baselining a
certified pair, the launches (pairs that share an environment share one Godot
launch, pairs that differ never do, and one launch's exit leak fails all its
pairs), and the parallel run: N workers really overlap, never share a display
or project, take the longest launch first, and `main` takes the extension class for
the build and N godot slots for the captures. One case starts real Xvfb
servers when Xvfb is installed.
"""
import contextlib
import hashlib
import inspect
import io
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

from tools import certify, certify_workers, native_verifier, rust_helper
from tools.heavy_lock import Hold

SIX = ["opening-p1", "opening-p2", "meeting-rika", "anger-tower-barrier", "ending-elsydeon",
       "ending-elsydeon-tone", "title", "battle-0x88", "camp-root"]
BATTLE = ["battle-status", "battle-status-2", "battle-fusion", "battle-strip", "battle-tech",
          "battle-attack-last-first-mapping", "battle-attack-next-mapping", "battle-attack-strike"]
ENDING_LOOP = ["ending-tone-loop-before", "ending-tone-loop-rise", "ending-tone-loop-white"]
RYKROS_TONE = ["rykros-tone-before", "rykros-tone-rise", "rykros-tone-restore", "rykros-tone-after"]
EVENT_BATTLE_ENTRY = ["event-battle-white-first", "event-battle-white-hold",
                      "event-battle-fade-first", "event-battle-fade-second"]
EVENT_BATTLE_SWEEP = ["event-battle-sweep", "event-battle-settled", "event-battle-before-roll"]
BATTLE_OPENING = ["battle-opening-name", "battle-opening-options"]
ENCOUNTER_ENTRY = ["encounter-white-first", "encounter-white-hold",
                   "encounter-fade-first", "encounter-fade-second"]
EVENT_BATTLE_FIELD = ["retained-window-press", "retained-portrait-press",
                      "event-battle-band-first", "event-battle-portrait-covered",
                      "event-battle-window-covered"]
ECLIPSE_TORCH = ["eclipse-torch-white", "eclipse-torch-white-2"]
NAMES = (SIX[:6] + ENDING_LOOP + SIX[6:] + BATTLE + ["ship-menu", "teleport-towns", "teleport-message", "teleport-close",
                          "teleport-close-towns", "recovery-flash", "rykros-palette-cycle"]
         + RYKROS_TONE + ["rykros-portrait", "zio-barrier-ramp", "retained-window-page"]
         + EVENT_BATTLE_FIELD + EVENT_BATTLE_ENTRY + EVENT_BATTLE_SWEEP + BATTLE_OPENING + ENCOUNTER_ENTRY + ECLIPSE_TORCH)
PREEMPTIVE = ["preemptive-" + suffix for suffix in
              ["first", "grown", "text", "text-last", "close", "thin", "options-grow", "options"]]
NAMES += PREEMPTIVE
ROOT = Path(__file__).resolve().parent.parent


class PairTableCase(unittest.TestCase):
    def test_native_plan_matches_the_running_driver(self):
        plan = native_verifier.verify({"operation": "certification-plan"})
        self.assertEqual(plan["flags"], certify._CERTIFY_FLAGS)
        self.assertEqual(set(plan["stripped_inherited_env_keys"]), certify.CAPTURE_EXCLUDED)
        for pair, (name, env, tick, frame, digest, recipe) in zip(plan["pairs"], certify.PAIRS, strict=True):
            with self.subTest(pair=name):
                self.assertEqual(pair, dict(name=name, env=env, tick=tick, oracle_frame=frame,
                                            oracle_sha256=digest, recipe=recipe, region=(recipe or {}).get("region")))
        groups = certify_workers.group_tasks([pair[:3] for pair in certify.PAIRS])
        for actual, group in zip(plan["groups"], groups, strict=True):
            self.assertEqual(actual, dict(name=group.name, env=group.env, last_tick=group.last_tick,
                                          items=[dict(pair=p, tick=t) for p, t in group.items],
                                          quit_after=group.last_tick + certify.QUIT_MARGIN,
                                          timeout_s=certify.capture_timeout(group.last_tick)))

    def test_native_identity_matches_the_inputs_used_by_the_driver(self):
        expected = rust_helper.source_inputs(ROOT, native_verifier.HELPER.inputs)
        actual = native_verifier.verify({"operation": "identity"})
        self.assertEqual(list(actual), list(expected))
        self.assertEqual(list(actual), list(native_verifier.INPUTS))
        for path, contents in expected.items():
            self.assertTrue(actual[path] == contents, path)

    def test_the_certified_pairs_are_present_once_in_order(self):
        self.assertEqual([pair[0] for pair in certify.PAIRS], NAMES)

    def test_preemptive_pairs_preserve_the_measured_fixture_and_boundaries(self):
        frames = [24842, 24849, 24850, 24886, 24887, 24894, 24897, 24900]
        pairs = [p for p in certify.PAIRS if p[0] in PREEMPTIVE]
        self.assertEqual(len(pairs), len(frames))
        for pair, frame in zip(pairs, frames, strict=True):
            _, env, tick, path, _, recipe = pair
            self.assertEqual(env, certify.PREEMPTIVE)
            self.assertEqual(tick, frame - 24811)
            self.assertTrue(path.endswith(f"frame_{frame}.png"))
            self.assertEqual(recipe["patches"], ["24840:FFFFEF0C:58B4"])
            self.assertIn(frame, recipe["frames"])
            self.assertNotIn("region", recipe)

    def test_the_six_original_pairs_keep_their_pins(self):
        # The battle pairs were added after these six; their ticks and frames
        # must not move with them.
        pins = {pair[0]: (pair[2], pair[3], pair[4]) for pair in certify.PAIRS}
        self.assertEqual(pins["battle-0x88"][:2], (200, "oracle/frames/frame_25000.png"))
        self.assertEqual(pins["camp-root"][:2], (60, "oracle/frames/frame_7675.png"))
        self.assertEqual(pins["title"][:2], (480, "oracle/frames/title/frame_450.png"))

    def test_battle_pairs_name_a_session_fixture_and_a_regenerable_frame(self):
        for name, env, _, frame, _, recipe in certify.PAIRS:
            if name in BATTLE:
                with self.subTest(pair=name):
                    self.assertIn("PSIV_DEBUG_BATTLE_WINDOW", env)
                    self.assertIsNotNone(recipe)
                    self.assertTrue((ROOT / recipe["tape"]).is_file())
                    # Oracle frames are local and ignored, never committed.
                    self.assertTrue(frame.startswith("build/certify/oracle/"))

    def test_the_ship_menu_pair_names_its_event_fixture_and_a_regenerable_frame(self):
        pair = next(p for p in certify.PAIRS if p[0] == "ship-menu")
        _, env, tick, frame, digest, recipe = pair
        # The clone starts the real scene (Cutscene_InsideSpaceship) through the
        # session's event fixture, not a hand-built menu.
        self.assertEqual(env, {"PSIV_DEBUG_EVENT": "0x800D"})
        self.assertIs(recipe, certify.TAPE_35)
        # Still settled with cursor and marker hidden, once the scene's
        # `InitVRAMAndCRAM` and `Pal_FadeIn` spend their 31 frames (#637).
        self.assertEqual(tick, 101)
        self.assertEqual(frame, "build/certify/oracle/ship-menu/frame_7293.png")
        self.assertEqual(digest, "af4aaf169ea283c1784dad98822f02adcaa64684ccd3a5d037596df58f3300b8")
        self.assertTrue((ROOT / recipe["tape"]).is_file())
        self.assertTrue(frame.startswith("build/certify/oracle/"))
        # The fixture is tape 28's frame-7000 reload and a frame-7200 event
        # entry, with AlysFound (F101 bit 7), all spelled as patches.
        self.assertIn("7200:FFFFECA8:800D", recipe["patches"])
        self.assertIn("7000:FFFFEC28:00BF", recipe["patches"])
        self.assertIn("7000:FFFFF101:80", recipe["patches"])

    def test_the_ending_pair_names_its_event_fixture_and_a_regenerable_frame(self):
        pair = next(p for p in certify.PAIRS if p[0] == "ending-elsydeon")
        _, env, tick, frame, _, recipe = pair
        # The scene layers at a camera other than (0,0): the ending's map $13.
        self.assertEqual(env["PSIV_DEBUG_EVENT"], "0x8021")
        self.assertIs(recipe, certify.TAPE_38)
        # Its windows run `RunText3` and need no dialogue harness (#645):
        # neither the autoclose nor the retail pace's synthetic Speak.
        self.assertEqual(env, certify.ENDING)
        self.assertFalse(set(certify.SCENE) & set(env))
        self.assertEqual(tick, 1744)
        self.assertEqual(recipe["frames"], [8930])
        self.assertTrue((ROOT / recipe["tape"]).is_file())
        self.assertTrue(frame.startswith("build/certify/oracle/"))
        self.assertIn("7200:FFFFECA8:8021", recipe["patches"])
        self.assertNotIn("region", recipe)

    def test_event_battle_field_pairs_keep_the_press_and_covered_rows(self):
        expected = [(514, 7800, [24, 160, 272, 48]),
                    (514, 7800, [40, 104, 48, 48]),
                    (515, 7801, [0, 104, 320, 16]),
                    (519, 7805, [0, 72, 320, 80]),
                    (526, 7812, [0, 16, 320, 192])]
        pairs = [p for p in certify.PAIRS if p[0] in EVENT_BATTLE_FIELD]
        for pair, (tick, number, region) in zip(pairs, expected, strict=True):
            name, env, shot, frame, _, recipe = pair
            self.assertEqual(env, {"PSIV_DEBUG_EVENT": "0x7D", **certify.SCENE}, name)
            self.assertEqual(shot, tick, name)
            self.assertTrue(frame.endswith(f"frame_{number}.png"), name)
            self.assertIn(number, recipe["frames"], name)
            self.assertEqual(recipe["patches"], certify.TAPE_45["patches"], name)
            self.assertEqual(recipe["region"], region, name)

    def test_the_event_battle_entry_pairs_share_the_last_pages_run(self):
        # Tape 45's event battle (#663, #679): the entry and sweep frames,
        # the last page's patches and offset (clone tick t shows t + 7286),
        # including both edges of the field.
        page = next(p for p in certify.PAIRS if p[0] == "retained-window-page")
        pairs = [p for p in certify.PAIRS if p[0] in EVENT_BATTLE_ENTRY + EVENT_BATTLE_SWEEP]
        frames = []
        for name, env, tick, frame, _, recipe in pairs:
            self.assertEqual(env, page[1], name)
            self.assertEqual(recipe["patches"], page[5]["patches"], name)
            self.assertNotIn("region", recipe, name)
            number = int(frame.rsplit("_", 1)[1].removesuffix(".png"))
            self.assertEqual(number - tick, 7286, name)
            self.assertIn(number, recipe["frames"], name)
            frames.append(number)
        self.assertEqual(frames, [7814, 7840, 7857, 7859, 7863, 7870, 7873])
        self.assertEqual(page[2] + 7286, 7797)

    def test_the_teleport_pair_certifies_its_window_region_only(self):
        pair = next(p for p in certify.PAIRS if p[0] == "teleport-towns")
        _, env, _, frame, _, recipe = pair
        self.assertEqual(env, {"PSIV_DEBUG_CAMP": "telepipe"})
        self.assertTrue((ROOT / recipe["tape"]).is_file())
        self.assertTrue(frame.startswith("build/certify/oracle/"))
        # The town list's window, (18,13) 14x12 cells, in pixels.
        self.assertEqual(recipe["region"], [144, 104, 112, 96])
        # Every other comparison includes the top row and left column.
        cropped = [p[0] for p in certify.PAIRS if p[5] and p[5].get("region")]
        self.assertEqual(cropped, ["teleport-towns", "teleport-message",
                                   "teleport-close", "teleport-close-towns",
                                   "recovery-flash", "retained-window-page",
                                   *EVENT_BATTLE_FIELD])
        self.assertEqual(certify.TAPE_42["region"], [0, 72, 320, 152])
        message = next(p for p in certify.PAIRS if p[0] == "teleport-message")
        # The message window, $45: (7,21) 26x5 cells.
        self.assertEqual(message[5]["region"], [56, 168, 208, 40])
        # The windows closing after the acknowledgement (#128): each pair
        # holds the rectangle of the window it watches close.
        close = {p[0]: p for p in certify.PAIRS if p[0].startswith("teleport-close")}
        self.assertEqual(close["teleport-close"][5]["region"], message[5]["region"])
        self.assertEqual(close["teleport-close-towns"][5]["region"], recipe["region"])
        for _, env, tick, _, _, close_recipe in close.values():
            self.assertEqual(env, {"PSIV_DEBUG_CAMP": "telepipe-close"})
            # Tick 31 shows 8356, the first step after the 8355 press.
            self.assertEqual(close_recipe["frames"], [8325 + tick])

    def test_battle_pairs_pin_the_enemy_clock_the_oracle_receipt_names(self):
        for name, env, _, _, _, _ in certify.PAIRS:
            if name in ("battle-strip", "battle-tech", "battle-status", "battle-status-2"):
                with self.subTest(pair=name):
                    self.assertIn("PSIV_DEBUG_BATTLE_PHASE", env)

    def test_table_palette_pairs_capture_active_rows_and_real_scene_art(self):
        pairs = {p[0]: p for p in certify.PAIRS}
        rykros = pairs["rykros-palette-cycle"]
        zio = pairs["zio-barrier-ramp"]
        self.assertEqual((rykros[1]["PSIV_DEBUG_EVENT"], rykros[2]), ("0x801b", 1327))
        self.assertEqual((zio[1]["PSIV_DEBUG_EVENT"], zio[2]), ("0x30", 290))
        self.assertEqual(zio[1]["PSIV_DEBUG_EVENT_FRAME"], "42")
        self.assertNotIn("region", rykros[5])
        portrait = pairs["rykros-portrait"]
        self.assertEqual((portrait[1]["PSIV_DEBUG_EVENT"], portrait[2]), ("0x801b", 1004))
        self.assertEqual(portrait[3], "build/certify/oracle/rykros-portrait/frame_8216.png")
        self.assertNotIn("region", portrait[5])
        self.assertNotIn("region", zio[5])
        self.assertEqual(rykros[5]["frames"], [8580])
        self.assertEqual(zio[5]["frames"], [7462])
        # Source fixture inputs, with no palette, timer or mapping patches.
        self.assertEqual(rykros[5]["patches"], ["7200:FFFFECA8:801B", "7200:FFFFEC20:000C"])
        self.assertEqual(zio[5]["patches"][-2:], ["7202:FFFFECA8:0030", "7202:FFFFEC20:000C"])

    def test_the_retained_window_pair_certifies_its_box_from_its_event_fixture(self):
        pair = next(p for p in certify.PAIRS if p[0] == "retained-window-page")
        _, env, tick, frame, _, recipe = pair
        # `Event_FractOozeFound` (#644): the session's `$7D` fixture against
        # tape 45's Monsen reload, then the event entry once the map-name
        # panel is gone.
        self.assertEqual(env, {"PSIV_DEBUG_EVENT": "0x7D", **certify.SCENE})
        self.assertIs(recipe, certify.TAPE_45)
        self.assertEqual((tick, recipe["frames"]), (511, [7797]))
        self.assertEqual(frame, "build/certify/oracle/retained-window-page/frame_7797.png")
        self.assertTrue((ROOT / recipe["tape"]).is_file())
        self.assertEqual(recipe["patches"][-2:], ["7224:FFFFECA8:007D", "7224:FFFFEC20:000C"])
        self.assertIn("7000:FFFFEC28:0073", recipe["patches"])
        # The text window's box: (3,20) 34x6 cells, in pixels.
        self.assertEqual(recipe["region"], [24, 160, 272, 48])

    def test_eclipse_torch_pairs_certify_both_white_flashes_from_one_fixture(self):
        flashes = [p for p in certify.PAIRS if p[0] in ECLIPSE_TORCH]
        self.assertEqual([p[0] for p in flashes], ECLIPSE_TORCH)
        for name, env, _, frame, _, recipe in flashes:
            with self.subTest(pair=name):
                # `Event_EclipseTorchUsed` (#593): the session's `$47` fixture
                # against tape 46's Dezolis reload and event entry.
                self.assertEqual(env, {"PSIV_DEBUG_EVENT": "0x47", "PSIV_DEBUG_EVENT_FRAME": "35",
                                       **certify.SCENE})
                self.assertIs(recipe, certify.TAPE_46)
                self.assertTrue(frame.startswith("build/certify/oracle/eclipse-torch-white/"))
        recipe = certify.TAPE_46
        self.assertTrue((ROOT / recipe["tape"]).is_file())
        self.assertIn("7000:FFFFEC28:0001", recipe["patches"])
        self.assertIn("7000:FFFFF400:0001", recipe["patches"])
        self.assertEqual(recipe["patches"][-2:], ["7224:FFFFECA8:0047", "7224:FFFFEC20:000C"])
        self.assertNotIn("region", recipe)
        # The panel DMA spends one bare frame before the 120 map updates.
        # Five extra ordinary idle frames align the native palette phase with
        # tape 46: sample the second frame of the first fill and the first
        # of the second, with the original oracle frames and hashes.
        self.assertEqual([p[2] for p in flashes], [159, 200])
        self.assertEqual(recipe["frames"], [7355, 7396])
        self.assertEqual(flashes[0][4], flashes[1][4])

    def test_rykros_tone_pairs_share_one_run_and_pin_each_plateau(self):
        tone = [p for p in certify.PAIRS if p[0] in RYKROS_TONE]
        self.assertEqual([p[0] for p in tone], RYKROS_TONE)
        for name, env, tick, frame, _, recipe in tone:
            with self.subTest(pair=name):
                self.assertEqual(env, {"PSIV_DEBUG_EVENT": "0x801b", **certify.SCENE})
                self.assertIs(recipe, certify.TAPE_43_TONE)
                self.assertTrue(frame.startswith("build/certify/oracle/rykros-tone/"))
        # Three explicit DMA frames precede the tone. Its and the restore's
        # steps follow Main_Frame_Count modulo four, so the restored plateau
        # still matches at 970; a uniform +3 shift would capture a later step.
        self.assertEqual([p[2] for p in tone], [929, 945, 970, 989])
        self.assertEqual([p[3] for p in tone],
                         [f"build/certify/oracle/rykros-tone/frame_{at}.png"
                          for at in [8141, 8157, 8185, 8201]])
        self.assertEqual(certify.TAPE_43_TONE["frames"], [8141, 8157, 8185, 8201])
        self.assertEqual(certify.TAPE_43_TONE["patches"], certify.TAPE_43["patches"])
        self.assertEqual(certify.TAPE_43_TONE["tape"], certify.TAPE_43["tape"])
        self.assertNotIn("region", certify.TAPE_43_TONE)
        # The restore lands on the untoned frame the tone started from.
        self.assertEqual(tone[0][4], tone[3][4])

    def test_ending_loop_pairs_share_one_run_at_one_tick_offset(self):
        loop = [p for p in certify.PAIRS if p[0] in ENDING_LOOP]
        self.assertEqual([p[0] for p in loop], ENDING_LOOP)
        for name, env, tick, frame, _, recipe in loop:
            with self.subTest(pair=name):
                self.assertEqual(env, certify.ENDING)
                # Tape 38's own run and fixture, past the Elsydeon break.
                self.assertEqual(recipe["tape"], certify.TAPE_38["tape"])
                self.assertEqual(recipe["patches"], certify.TAPE_38["patches"])
                # The ending's windows page on their own (#645); the loop
                # follows at t + 7236 after the initial fades spend their frames (#637).
                self.assertEqual(frame, f"build/certify/oracle/ending-tone-loop/frame_{tick + 7236}.png")
                self.assertIn(tick + 7236, recipe["frames"])
        # Before, the fourth step, white: each inside its plateau.
        self.assertEqual([p[2] for p in loop], [2657, 2674, 2714])
        # One recipe and the whole surface for all three: the rise
        # includes the window and Chaz's portrait, which stay up and toned
        # through the loop (#636).
        for pair in loop:
            self.assertIs(pair[5], certify.TAPE_38_LOOP)
        self.assertEqual(certify.TAPE_38_LOOP["frames"], [9893, 9910, 9950])
        self.assertNotIn("region", certify.TAPE_38_LOOP)
        self.assertFalse(hasattr(certify, "TAPE_38_LOOP_RISE"))

    def test_every_pair_pins_a_sha256_and_a_positive_tick(self):
        for name, env, tick, frame, digest, _ in certify.PAIRS:
            with self.subTest(pair=name):
                self.assertRegex(digest, r"^[0-9a-f]{64}$")
                self.assertGreater(tick, 0)
                self.assertTrue(frame.endswith(".png"))
                self.assertIsInstance(env, dict)

    def test_opening_goes_through_the_real_title_start(self):
        # #44: a hand-built PSIV_DEBUG_EVENT=0x9f fixture rotted unnoticed.
        for name, env, _, _, _, recipe in certify.PAIRS:
            if name.startswith("opening"):
                with self.subTest(pair=name):
                    self.assertEqual(env.get("PSIV_DEBUG_TITLE_AUTOSTART"), "1")
                    self.assertEqual(env.get("PSIV_DEBUG_TITLE_SHOT"), "1")
                    self.assertNotIn("PSIV_DEBUG_EVENT", env)
                    self.assertIs(recipe, certify.TAPE_27)

    def test_opening_pairs_share_one_regeneration_run(self):
        frames = {Path(p[3]).name: p[5]["frames"] for p in certify.PAIRS
                  if p[0].startswith("opening")}
        self.assertEqual(sorted(frames), ["frame_4000.png", "frame_5200.png"])
        self.assertEqual(certify.TAPE_27["frames"], [4000, 5200])

    def test_recipes_name_their_own_frame(self):
        for name, _, _, frame, _, recipe in certify.PAIRS:
            if recipe is not None:
                with self.subTest(pair=name):
                    number = int(Path(frame).stem.split("_")[1])
                    self.assertIn(number, recipe["frames"])
                    self.assertTrue(recipe["tape"].startswith("oracle/tapes/"))

    def test_xvfb_args_and_godot_flags_come_from_certify_flags_json(self):
        flags_path = ROOT / "tools" / "certify_flags.json"
        self.assertEqual(certify.CERTIFY_FLAGS_PATH.resolve(), flags_path.resolve())
        data = json.loads(flags_path.read_text(encoding="utf-8"))
        self.assertEqual(set(data), {"xvfb_args", "godot_flags"})
        self.assertEqual(certify.XVFB_ARGS, data["xvfb_args"])
        self.assertEqual(certify.GODOT_FLAGS, data["godot_flags"])
        self.assertEqual(certify.XVFB_ARGS, ["-screen", "0", "640x480x24", "-nolisten", "tcp"])
        self.assertEqual(certify.GODOT_FLAGS, [
            "--display-driver", "x11", "--rendering-method", "gl_compatibility",
            "--rendering-driver", "opengl3", "--audio-driver", "Dummy", "--fixed-fps", "60",
        ])


class OracleFrameHashCase(unittest.TestCase):
    def setUp(self):
        self._dir = tempfile.TemporaryDirectory()
        self.addCleanup(self._dir.cleanup)
        self.root = Path(self._dir.name)

    def write_frame(self, content):
        path = self.root / "frame.png"
        path.write_bytes(content)
        return path, hashlib.sha256(content).hexdigest()

    def test_a_frame_matching_its_pin_is_accepted(self):
        path, digest = self.write_frame(b"certified frame")
        found, error = certify.oracle_frame("p", str(path), digest, None, self.root)
        self.assertEqual((found, error), (path, None))

    def test_a_frame_differing_from_its_pin_is_refused(self):
        # Negative control: an edited or regenerated frame must not re-baseline.
        path, digest = self.write_frame(b"certified frame")
        path.write_bytes(b"edited frame")
        found, error = certify.oracle_frame("p", str(path), digest, None, self.root)
        self.assertIsNone(found)
        self.assertIn("!= certified", error)

    def test_a_missing_frame_without_a_recipe_is_refused(self):
        found, error = certify.oracle_frame("p", str(self.root / "gone.png"), "0" * 64,
                                            None, self.root)
        self.assertIsNone(found)
        self.assertIn("missing oracle frame", error)

    def test_a_missing_frame_is_regenerated_then_hash_checked(self):
        target = self.root / "out" / "frame_1.png"
        recipe = {"tape": "t.tape", "patches": [], "frames": [1]}

        def fake_regenerate(_recipe, frame_path, _log):
            frame_path.parent.mkdir(parents=True, exist_ok=True)
            frame_path.write_bytes(b"regenerated")
            return 0

        good = hashlib.sha256(b"regenerated").hexdigest()
        with mock.patch.object(certify, "regenerate", fake_regenerate):
            found, error = certify.oracle_frame("p", str(target), good, recipe, self.root)
            self.assertEqual((found, error), (target, None))
            target.unlink()
            found, error = certify.oracle_frame("p", str(target), "1" * 64, recipe, self.root)
            self.assertIsNone(found)
            self.assertIn("!= certified", error)

    def test_a_failing_regeneration_is_reported(self):
        recipe = {"tape": "t.tape", "patches": [], "frames": [1]}
        with mock.patch.object(certify, "regenerate", lambda *args: 7):
            found, error = certify.oracle_frame("p", str(self.root / "f.png"), "0" * 64,
                                                recipe, self.root)
        self.assertIsNone(found)
        self.assertIn("exited 7", error)


class BuildByDefaultTest(unittest.TestCase):
    """A capture must come from the checked-out sources (a stale extension once
    certified the wrong code), so building is the default."""

    def test_default_builds(self):
        self.assertFalse(certify.build_parser().parse_args([]).no_build)

    def test_no_build_is_explicit(self):
        self.assertTrue(certify.build_parser().parse_args(["--no-build"]).no_build)

    def test_legacy_build_flag_still_parses(self):
        self.assertFalse(certify.build_parser().parse_args(["--build"]).no_build)


class CompareTest(unittest.TestCase):
    """The comparison is the Rust `presentation-rmse`, built beside the
    extension; a pair's region reaches it as `--region x,y,width,height`."""

    def run_compare(self, region):
        completed = subprocess.CompletedProcess([], 0, stdout="godot=1x1 rmse=0.000000\n", stderr="")
        with mock.patch.object(certify.subprocess, "run", return_value=completed) as run:
            rmse, _ = certify.compare(Path("shot.png"), Path("frame.png"), region)
        return rmse, run.call_args.args[0]

    def test_a_region_is_passed_to_the_rust_comparison(self):
        rmse, command = self.run_compare([144, 104, 112, 96])
        self.assertEqual(rmse, "0.000000")
        self.assertEqual(command, [str(certify.COMPARE), "--region", "144,104,112,96",
                                   "shot.png", "frame.png"])
        self.assertEqual(certify.COMPARE.parent, ROOT / "rust" / "target" / "debug")

    def test_a_whole_frame_pair_passes_no_region(self):
        _, command = self.run_compare(None)
        self.assertEqual(command, [str(certify.COMPARE), "shot.png", "frame.png"])


class CaptureTimeoutTest(unittest.TestCase):
    """The capture budget scales with the tick it must reach."""

    def test_long_pairs_get_longer_budgets(self):
        self.assertGreater(certify.capture_timeout(4550), certify.capture_timeout(60))

    def test_the_longest_pair_outlasts_ten_frames_a_second(self):
        longest = max(tick for _, _, tick, *_ in certify.PAIRS)
        self.assertGreaterEqual(certify.capture_timeout(longest), (longest + certify.QUIT_MARGIN) / 10)


class JobCountTest(unittest.TestCase):
    def test_the_default_is_three_or_the_slot_cap_when_smaller(self):
        self.assertEqual(certify_workers.job_count(None, 5), 3)
        self.assertEqual(certify_workers.job_count(None, 2), 2)

    def test_more_workers_than_slots_is_refused(self):
        self.assertEqual(certify_workers.job_count(3, 3), 3)
        for bad in (0, 4):
            with self.subTest(jobs=bad), self.assertRaises(ValueError):
                certify_workers.job_count(bad, 3)


class GroupTasksTest(unittest.TestCase):
    """Pairs with identical environments replay one deterministic run, so
    they share one Godot launch; any difference keeps them apart."""

    TABLE = [pair[:3] for pair in certify.PAIRS]

    def test_the_table_is_24_launches_holding_every_pair_once(self):
        groups = certify_workers.group_tasks(self.TABLE)
        self.assertEqual((len(self.TABLE), len(groups)), (62, 24))
        launched = [pair for group in groups for pair, _ in group.items]
        self.assertEqual(sorted(launched), sorted(NAMES))
        envs = {pair: env for pair, env, _ in self.TABLE}
        for group in groups:
            with self.subTest(group=group.name):
                self.assertTrue(all(envs[pair] == group.env for pair, _ in group.items))
        self.assertEqual(len({tuple(sorted(group.env.items())) for group in groups}), 24)

    def test_the_longest_launch_starts_first_its_captures_in_tick_order(self):
        groups = certify_workers.group_tasks(self.TABLE)
        lasts = [group.last_tick for group in groups]
        self.assertEqual(lasts, sorted(lasts, reverse=True))
        self.assertEqual([group.name for group in groups[:3]],
                         ["opening-p1", "ending-elsydeon", "rykros-palette-cycle"])
        rykros = groups[2]  # named for its first pair in table order
        self.assertEqual([tick for _, tick in rykros.items], [929, 945, 970, 989, 1004, 1327])
        for group in groups:
            ticks = [tick for _, tick in group.items]
            self.assertEqual(ticks, sorted(ticks), group.name)

    def test_pairs_at_one_tick_share_their_launch(self):
        groups = certify_workers.group_tasks(self.TABLE)
        shared = next(group for group in groups if group.name == "retained-window-page")
        self.assertEqual([pair for pair, tick in shared.items if tick == 514],
                         ["retained-window-press", "retained-portrait-press"])
        self.assertEqual(len(shared.items), 15)
        self.assertEqual(shared.last_tick, 605)

    def test_key_order_never_splits_and_any_difference_never_shares(self):
        same = certify_workers.group_tasks([("a", {"X": "1", "Y": "2"}, 5),
                                            ("b", {"Y": "2", "X": "1"}, 9)])
        self.assertEqual([(g.name, g.items) for g in same], [("a", (("a", 5), ("b", 9)))])
        # Negative controls: one value, one extra key, one missing key.
        for other in ({"X": "1", "Y": "3"}, {"X": "1", "Y": "2", "Z": "0"}, {"X": "1"}):
            with self.subTest(env=other):
                apart = certify_workers.group_tasks([("a", {"X": "1", "Y": "2"}, 5),
                                                     ("b", other, 9)])
                self.assertEqual([g.items for g in apart], [(("b", 9),), (("a", 5),)])


class RunCapturesTest(unittest.TestCase):
    """`run_captures` with stand-ins for Xvfb and Godot."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.receipt = Path(tmp.name)
        self.opened = []
        self.in_use = set()
        self.started = []
        self.peak = 0
        self.projects_in_use = set()
        self.guard = threading.Lock()

    @contextlib.contextmanager
    def display(self, log):
        name = f":{len(self.opened)}"
        self.opened.append(log)
        yield name

    def take(self, barrier=None):
        def run(name, env, items, receipt, display, project):
            with self.guard:
                self.assertNotIn(display, self.in_use, "two captures on one display")
                self.assertNotIn(project, self.projects_in_use, "two captures in one project")
                self.in_use.add(display)
                self.projects_in_use.add(project)
                self.started.append(name)
                self.peak = max(self.peak, len(self.in_use))
            if barrier is not None:
                barrier.wait()  # breaks unless `parties` captures overlap
            with self.guard:
                self.in_use.discard(display)
                self.projects_in_use.discard(project)
            return ({pair: receipt / f"{pair}.png" for pair, _ in items}, 0,
                    receipt / f"{name}-run.log", receipt / f"{name}-godot.log")
        return run

    def captures(self, tasks, jobs, take, **kwargs):
        """`run_captures` over `tasks`' launches, one stand-in project per possible worker."""
        projects = kwargs.pop("projects", tuple(Path(f"godot-{n}") for n in range(3)))
        return certify_workers.run_captures(certify_workers.group_tasks(tasks), jobs,
                                            self.receipt, self.display, take,
                                            projects=projects, **kwargs)

    #: One environment each, so one launch each.
    TASKS = [(f"pair-{tick}", {"T": str(tick)}, tick) for tick in (60, 4550, 200, 480, 3550, 160)]

    def test_identical_environments_share_one_launch(self):
        scene = {"PSIV_DEBUG_EVENT": "0x7D"}
        tasks = [("page", scene, 511), ("window", scene, 514), ("portrait", scene, 514),
                 ("covered", scene, 526), ("camp", {"PSIV_DEBUG_CAMP": "1"}, 60)]
        launches = []

        def take(name, env, items, receipt, display, project):
            launches.append((name, env, items))
            return self.take()(name, env, items, receipt, display, project)

        shots = self.captures(tasks, 3, take)
        self.assertEqual(sorted(launches, key=lambda launch: launch[0]), [
            ("camp", {"PSIV_DEBUG_CAMP": "1"}, (("camp", 60),)),
            ("page", scene, (("page", 511), ("window", 514), ("portrait", 514), ("covered", 526)))])
        self.assertEqual(len(self.opened), 2)  # no worker without a launch
        shared = {shots[pair] for pair in ("page", "window", "portrait", "covered")}
        self.assertEqual({(c.code, c.seconds, c.group, c.run_log, c.godot_log) for c in shared},
                         {(0, shots["page"].seconds, "page", self.receipt / "page-run.log",
                           self.receipt / "page-godot.log")})
        self.assertEqual(len({c.shot for c in shared}), 4)
        self.assertEqual(shots["camp"].group, "camp")

    def test_n_workers_overlap_on_their_own_displays(self):
        shots = self.captures(self.TASKS, 3, self.take(threading.Barrier(3, timeout=10)))
        self.assertEqual(sorted(shots), sorted(name for name, _, _ in self.TASKS))
        self.assertEqual(len(self.opened), 3)
        self.assertEqual(self.peak, 3)

    def test_negative_control_one_worker_never_overlaps(self):
        self.captures(self.TASKS, 1, self.take())
        self.assertEqual(self.peak, 1)
        with self.assertRaises(threading.BrokenBarrierError):
            self.captures(self.TASKS[:2], 1, self.take(threading.Barrier(2, timeout=0.5)))

    def test_the_longest_pair_starts_first(self):
        self.captures(self.TASKS, 1, self.take())
        ticks = [int(name.split("-")[1]) for name in self.started]
        self.assertEqual(ticks, sorted(ticks, reverse=True))

    def test_a_failing_capture_cancels_the_queued_ones(self):
        def failing(name, env, items, receipt, display, project):
            self.started.append(name)
            raise RuntimeError("godot launch failed")

        results = {}
        with self.assertRaises(RuntimeError):
            self.captures(self.TASKS, 1, failing, results=results)
        self.assertEqual(self.started, ["pair-4550"])  # the rest never started
        self.assertEqual(results, {})

    def test_the_capture_is_always_passed(self):
        """`capture_group` needs the run root, so no default `take` could run."""
        parameters = inspect.signature(certify_workers.run_captures).parameters
        self.assertIs(parameters["take"].default, inspect.Parameter.empty)
        self.assertIs(parameters["display"].default, inspect.Parameter.empty)
        self.assertIs(parameters["projects"].default, inspect.Parameter.empty)
        self.assertIs(inspect.signature(certify.capture_group).parameters["run_root"].default,
                      inspect.Parameter.empty)

    def test_no_more_workers_than_tasks(self):
        self.captures(self.TASKS[:2], 3, self.take())
        self.assertEqual(len(self.opened), 2)

    def test_each_worker_keeps_its_own_project(self):
        seen = {}

        def take(name, env, items, receipt, display, project):
            with self.guard:
                seen.setdefault(display, set()).add(project)
            return {name: receipt / f"{name}.png"}, 0, receipt / "run.log", receipt / "godot.log"

        self.captures(self.TASKS, 3, take)
        self.assertEqual(len(seen), 3)
        self.assertTrue(all(len(projects) == 1 for projects in seen.values()), seen)
        self.assertEqual(len(set().union(*seen.values())), 3)

    def test_negative_control_fewer_projects_than_workers_is_refused(self):
        with self.assertRaises(ValueError):
            self.captures(self.TASKS, 3, self.take(), projects=(Path("godot"),))


#: A stand-in X server: writes its pid to $FAKE_XVFB_PID, then reports display
#: 77 on its -displayfd, then runs until signalled.
FAKE_XVFB = """
import os, sys, time
open(os.environ["FAKE_XVFB_PID"] + ".tmp", "w").write(str(os.getpid()))
os.rename(os.environ["FAKE_XVFB_PID"] + ".tmp", os.environ["FAKE_XVFB_PID"])
os.write(int(sys.argv[sys.argv.index("-displayfd") + 1]), b"77\\n")  # after the pid
time.sleep(120)
"""

#: Opens one worker display with the stand-in server, says `ready`, waits to
#: be killed. With `argv[2] == "unarmed"`, the parent-death signal is left out.
DISPLAY_OWNER = f"""
import sys, time
sys.path.insert(0, {str(ROOT / "tools")!r})
import certify
certify.XVFB_COMMAND = [sys.executable, sys.argv[1]]
if sys.argv[2] == "unarmed":
    certify.die_with_parent = lambda: None
with certify.xvfb_display(sys.argv[3]) as display:
    print("ready", display, flush=True)
    time.sleep(120)
"""


class XvfbOrphanTest(unittest.TestCase):
    """A certify killed outright (SIGKILL: no handler, no finally) must not
    leave its X servers running."""

    def run_owner(self, mode):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        tmp = Path(scratch.name)
        fake = tmp / "fake_xvfb.py"
        fake.write_text(FAKE_XVFB)
        pid_file = tmp / "xvfb.pid"
        owner = subprocess.Popen([sys.executable, "-c", DISPLAY_OWNER, str(fake), mode,
                                  str(tmp / "xvfb.log")], stdout=subprocess.PIPE, text=True,
                                 env={**os.environ, "FAKE_XVFB_PID": str(pid_file)})
        self.addCleanup(owner.wait, 30)
        self.addCleanup(owner.kill)
        self.assertEqual(owner.stdout.readline().split(), ["ready", ":77"])
        owner.stdout.close()
        server = int(pid_file.read_text())
        self.addCleanup(self.kill_quietly, server)
        owner.kill()
        owner.wait(timeout=30)
        return server

    @staticmethod
    def alive(pid):
        try:
            state = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0]
        except OSError:
            return False
        return state != "Z"

    @staticmethod
    def kill_quietly(pid):
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass

    def test_a_killed_certify_takes_its_x_server_with_it(self):
        server = self.run_owner("armed")
        for _ in range(100):  # bounded: 10 s for the kernel's signal to land
            if not self.alive(server):
                break
            time.sleep(0.1)
        self.assertFalse(self.alive(server), "the X server outlived certify")

    def test_negative_control_without_the_death_signal_the_server_is_orphaned(self):
        server = self.run_owner("unarmed")
        time.sleep(1.0)
        self.assertTrue(self.alive(server))


@unittest.skipUnless(shutil.which("Xvfb"), "Xvfb is not installed")
class XvfbDisplayTest(unittest.TestCase):
    def test_concurrent_servers_get_distinct_displays(self):
        with tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as stack:
            names = [stack.enter_context(certify.xvfb_display(Path(tmp) / f"x{i}.log"))
                     for i in range(2)]
            self.assertRegex(names[0], r"^:\d+$")
            self.assertNotEqual(names[0], names[1])


class CaptureEnvironmentTest(unittest.TestCase):
    """`capture_group` runs one Godot launch with the run root's pack and its
    own schedule, whatever the caller set."""

    def launch(self, items, caller=None):
        with tempfile.TemporaryDirectory() as directory:
            receipt = Path(directory)
            project = receipt / "run-root" / "godot-1"
            ran = {}

            def run(command, env, **_):
                ran["command"], ran["env"] = command, env
                ran["schedule"] = json.loads(Path(env["PSIV_DEBUG_SHOT_SCHEDULE"]).read_text())
                ran["saves"] = sorted(Path(env["PSIV_SAVE_DIR"]).iterdir())
                return mock.Mock(returncode=0)

            with mock.patch.dict(os.environ, {"PSIV_RUNTIME_PACK": "/caller/pack", **(caller or {})}), \
                    mock.patch.object(certify.subprocess, "run", run):
                run_root = mock.Mock(root=receipt / "run-root",
                                     projects=(receipt / "run-root/godot", project))

                def command(root, *args, project, prefix):  # godot_command, unresolved
                    self.assertIs(root, run_root)
                    return [*prefix, "godot", "--path", str(project), *args]

                with mock.patch.object(certify, "godot_command", command):
                    returned = certify.capture_group(items[0][0], {"PSIV_DEBUG_EVENT": "0x7D"},
                                                     items, receipt, ":7", project,
                                                     run_root=run_root)
        return receipt, project, ran, returned

    def test_a_caller_set_pack_does_not_reach_the_capture(self):
        receipt, project, ran, _ = self.launch((("title", 60),))
        self.assertEqual(ran["env"]["PSIV_RUNTIME_PACK"], str(receipt / "run-root/runtime-pack"))
        self.assertEqual(ran["command"][ran["command"].index("--path") + 1], str(project))

    def test_one_launch_schedules_every_pair_and_runs_past_the_last(self):
        items = (("page", 511), ("window", 514), ("portrait", 514), ("covered", 526))
        receipt, _, ran, (shots, code, run_log, godot_log) = self.launch(items)
        self.assertEqual(ran["schedule"], [
            {"tick": tick, "shot": str(receipt / f"{pair}-t{tick}.png"),
             "state": str(receipt / f"{pair}-state.json")} for pair, tick in items])
        self.assertEqual(shots, {pair: receipt / f"{pair}-t{tick}.png" for pair, tick in items})
        self.assertEqual((code, run_log, godot_log),
                         (0, receipt / "page-run.log", receipt / "page-godot.log"))
        self.assertEqual(ran["env"]["PSIV_DEBUG_SHOT_SCHEDULE"], str(receipt / "page-schedule.json"))
        self.assertEqual(ran["env"]["PSIV_SAVE_DIR"], str(receipt / "page-saves"))
        self.assertEqual(ran["saves"], [])  # one fresh, empty save directory
        command = ran["command"]
        self.assertEqual(command[:2], ["timeout", f"{certify.capture_timeout(526)}s"])
        self.assertEqual(command[command.index("--quit-after") + 1], str(526 + certify.QUIT_MARGIN))
        self.assertEqual(command[command.index("--log-file") + 1], str(godot_log))

    def test_capture_keeps_scripted_settings_even_with_a_caller_override(self):
        # Even a nonexistent explicit path opts out of verification-neutral mode.
        caller = {"PSIV_SETTINGS": "/caller/preferences.json", "XAUTHORITY": "/caller/auth",
                  "LANG": "C"}
        _, _, ran, _ = self.launch((("title", 60),), caller=caller)
        self.assertIsNone(ran["env"].get("PSIV_SETTINGS"))
        self.assertIsNone(ran["env"].get("XAUTHORITY"))
        self.assertEqual(ran["env"]["LANG"], caller["LANG"])

    def test_a_callers_single_shot_selectors_never_reach_a_launch(self):
        single = {"PSIV_DEBUG_SHOT", "PSIV_DEBUG_SHOT_FRAME", "PSIV_DEBUG_SHOT_LAST",
                  "PSIV_DEBUG_STATE"}
        _, _, ran, _ = self.launch((("title", 60),), caller=dict.fromkeys(single, "/caller/x"))
        self.assertEqual(single & set(ran["env"]), set())


class MainLocksTest(unittest.TestCase):
    """`main` takes the extension class for the build, then one godot slot per
    worker for the captures, and refuses more workers than slots up front."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.addCleanup(os.chdir, os.getcwd())
        self.holds = []

    @contextlib.contextmanager
    def hold(self, lock_class="exclusive", slots=1, **_):
        self.holds.append((lock_class, slots))
        yield Hold(self.tmp / "heavy.lock", lock_class, slots, nested=False)

    def run_main(self, argv, slots="3", interrupt_after=None, godot=Path("godot"),
                 prepare_error=None, leaks=lambda *_: []):
        frame = self.tmp / "frame.png"
        frame.write_bytes(b"f")

        def captures(groups, jobs, receipt, display, take, results, projects):
            self.jobs = jobs
            self.take = take
            self.projects = projects
            self.launches = [group.name for group in groups]
            pairs = [(group, pair) for group in groups for pair, _ in group.items]
            for count, (group, pair) in enumerate(pairs):
                if count == interrupt_after:
                    raise KeyboardInterrupt
                results[pair] = certify_workers.Capture(
                    frame, 0, 0.0, group.name, receipt / f"{group.name}-run.log",
                    receipt / f"{group.name}-godot.log")
            return results

        def require():
            if isinstance(godot, Exception):
                raise godot

        def run_root(root, projects, source):
            self.prepared.append((root, projects))
            if isinstance(prepare_error, Exception):
                raise prepare_error
            made = [root / ("godot" if n == 0 else f"godot-{n}") for n in range(projects)]
            return mock.Mock(root=root, projects=tuple(made), library_sha256="0" * 64,
                             record={"root": str(root), "created_s": 0.1})

        self.prepared = []
        self.run_calls = mock.Mock(return_value=mock.Mock(returncode=0))
        with mock.patch.object(certify, "hold_heavy_lock", self.hold), \
                mock.patch.object(certify, "require_godot", require), \
                mock.patch.object(certify, "exit_leaks_binary"), \
                mock.patch.object(certify.oracle_host, "prepare"), \
                mock.patch.object(certify, "logged_exit_leaks", side_effect=leaks) as self.leaks, \
                mock.patch.object(certify, "create_run_root", run_root), \
                mock.patch.dict(os.environ, {"PSIV_GODOT_SLOTS": slots}), \
                mock.patch.object(certify, "subprocess", run=self.run_calls), \
                mock.patch.object(certify, "git_info", return_value={"short_sha": "abc"}), \
                mock.patch.object(certify, "receipt_dir", return_value=self.tmp / "receipt"), \
                mock.patch.object(certify, "oracle_frame", return_value=(frame, None)), \
                mock.patch.object(certify, "run_captures", captures), \
                mock.patch.object(certify, "compare", return_value=("0.000000", "")), \
                contextlib.redirect_stdout(io.StringIO()) as out:
            code = certify.main(argv)
        return code, out.getvalue()

    def test_the_build_is_extension_class_and_the_captures_hold_one_slot_per_worker(self):
        """The extension class, not exclusive: the captures load the run
        root's snapshot, so the build may share the machine (tools/godot.py)."""
        code, out = self.run_main(["--only", "title", "camp-root", "battle-0x88", "--jobs", "2"])
        self.assertEqual(code, 0, out)
        self.assertEqual(self.holds, [("extension", 1), ("godot", 2)])
        self.assertEqual(self.jobs, 2)

    def test_pairs_sharing_an_environment_share_one_launch_and_one_worker(self):
        code, out = self.run_main(["--no-build", "--only", "retained-window-press",
                                   "retained-portrait-press", "teleport-close",
                                   "teleport-close-towns"])
        self.assertEqual(code, 0, out)
        self.assertEqual(self.holds, [("godot", 2)])  # two launches, not four pairs
        self.assertEqual(self.launches, ["retained-window-press", "teleport-close"])
        receipt = json.loads((self.tmp / "receipt" / "certify.json").read_text())
        self.assertEqual((receipt["launches"], receipt["jobs"]), (2, 2))
        groups = {pair["pair"]: pair["capture_group"] for pair in receipt["pairs"]}
        self.assertEqual(groups, {"retained-window-press": "retained-window-press",
                                  "retained-portrait-press": "retained-window-press",
                                  "teleport-close": "teleport-close",
                                  "teleport-close-towns": "teleport-close"})
        self.assertTrue(all(pair["pass"] and pair["capture_sha256"] for pair in receipt["pairs"]))

    def test_an_exit_leak_fails_every_pair_of_its_launch_only(self):
        def leaks(run_log, godot_log):
            return ["ObjectDB instances leaked at exit"] if "retained" in run_log.name else []

        code, out = self.run_main(["--no-build", "--only", "retained-window-press",
                                   "retained-portrait-press", "title"], leaks=leaks)
        self.assertEqual(code, 1, out)
        self.assertEqual(self.leaks.call_count, 2)  # once per launch
        receipt = json.loads((self.tmp / "receipt" / "certify.json").read_text())
        pairs = {pair["pair"]: pair for pair in receipt["pairs"]}
        for name in ("retained-window-press", "retained-portrait-press"):
            self.assertFalse(pairs[name]["pass"], name)
            self.assertIn("Godot reported at exit: ObjectDB", pairs[name]["error"])
        self.assertTrue(pairs["title"]["pass"])  # its own launch exited clean

    def test_the_build_builds_the_comparison_beside_the_extension(self):
        code, out = self.run_main(["--only", "title"])
        self.assertEqual(code, 0, out)
        builds = [call.args[0] for call in self.run_calls.call_args_list
                  if call.args and call.args[0][:2] == ["cargo", "build"]]
        self.assertEqual(len(builds), 1, builds)
        self.assertIn(["-p", "psiv-compare"], [builds[0][i:i + 2] for i in range(len(builds[0]))])
        self.assertIn(["-p", "psiv-godot"], [builds[0][i:i + 2] for i in range(len(builds[0]))])
        self.assertIn(["-p", "psiv-native-verify"], [builds[0][i:i + 2] for i in range(len(builds[0]))])

    def test_no_build_takes_only_the_godot_slots(self):
        code, out = self.run_main(["--no-build", "--only", "title", "camp-root"])
        self.assertEqual(code, 0, out)
        self.assertEqual(self.holds, [("godot", 2)])  # the default 3, capped by two pairs

    def test_an_interrupted_run_still_writes_its_receipt_then_reraises(self):
        with self.assertRaises(KeyboardInterrupt):
            self.run_main(["--no-build", "--only", "title", "camp-root"], interrupt_after=1)
        receipt = json.loads((self.tmp / "receipt" / "certify.json").read_text())
        self.assertEqual(receipt["interrupted"], "KeyboardInterrupt: ")
        pairs = {pair["pair"]: pair for pair in receipt["pairs"]}
        self.assertTrue(pairs["title"]["pass"])
        self.assertFalse(pairs["camp-root"]["pass"])
        self.assertIn("interrupted", pairs["camp-root"]["error"])

    def test_negative_control_a_finished_run_is_not_marked_interrupted(self):
        code, out = self.run_main(["--no-build", "--only", "title", "camp-root"])
        self.assertEqual(code, 0, out)
        receipt = json.loads((self.tmp / "receipt" / "certify.json").read_text())
        self.assertIsNone(receipt["interrupted"])

    def test_godot_is_resolved_once_and_the_project_prepared_before_captures(self):
        code, out = self.run_main(["--no-build", "--only", "title"], godot=Path("/x/godot"))
        self.assertEqual(code, 0, out)
        self.assertEqual(self.prepared, [(self.tmp / "receipt" / "run-root", 1)])
        self.assertEqual(list(self.take.keywords), ["run_root"])

    def test_the_captures_run_from_one_run_root_with_a_project_per_worker(self):
        code, out = self.run_main(["--no-build", "--only", "title", "camp-root", "battle-0x88",
                                   "--jobs", "3"])
        self.assertEqual(code, 0, out)
        self.assertEqual(self.prepared, [(self.tmp / "receipt" / "run-root", 3)])
        self.assertEqual(len(set(self.projects)), 3)
        receipt = json.loads((self.tmp / "receipt" / "certify.json").read_text())
        self.assertEqual(receipt["run_root"]["root"], str(self.tmp / "receipt" / "run-root"))

    def test_a_project_that_cannot_be_prepared_is_refused(self):
        error = certify.GodotError("cannot write godot/.godot/extension_list.cfg: denied")
        code, out = self.run_main(["--no-build", "--only", "title"], prepare_error=error)
        self.assertEqual(code, 2)
        self.assertIn("certify: refused, cannot write godot/.godot/extension_list.cfg", out)

    def test_more_jobs_than_slots_is_refused_before_any_lock(self):
        code, out = self.run_main(["--jobs", "4"], slots="3")
        self.assertEqual(code, 2)
        self.assertIn("slot cap is 3", out)
        self.assertEqual(self.holds, [])

    def test_a_missing_or_wrong_godot_is_refused_before_any_lock(self):
        error = certify.GodotError("/x/godot is Godot 4.6.1; PSIV needs 4.7.1 (.godot-version)")
        code, out = self.run_main(["--only", "title"], godot=error)
        self.assertEqual(code, 2)
        self.assertIn("certify: refused, /x/godot is Godot 4.6.1", out)
        self.assertEqual(self.holds, [])


if __name__ == "__main__":
    unittest.main()
