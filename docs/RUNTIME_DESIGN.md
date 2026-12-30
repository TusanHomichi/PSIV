# PSIV runtime architecture

This describes the implementation structure and fidelity decisions. It owns
the layer boundaries; retail measurements live in the subsystem documents
linked below.

## Data and runtime layers

`psiv-pack` extracts the verified US ROM into a local pack. The native game
loads that pack; it does not run the emulator. The Cargo workspace contains
these crates:

| Component | Role |
| --- | --- |
| [psiv-data](../rust/psiv-data/) | Serde types, `PlayerSettings` & schema ([settings.rs](../rust/psiv-data/src/settings.rs)), pack loading and validation, in-memory mod overlays on [reborn-kit](https://github.com/TusanHomichi/reborn-kit) (`ModCatalog` load order, `PackOverlay` with requirements, total conversions, `$add`/`$delete`, `kit-expr` rules, `kit-runtime` hooks/providers, `kit-state` sidecar schemas, `kit-wasm` providers, and `kit-ui` themes/audio cues/WGSL shaders; [mods/](../rust/psiv-data/src/mods/)), `.script` scene DSL ([scene_script/](../rust/psiv-data/src/scene_script/)), [Tiled import and export](../rust/psiv-data/src/tiled/) with shared `kit-tiled` property lookup and tile decoding, JSON Schema generation (`docs/schemas/`), and data-driven scene DTOs ([modding](MODDING.md)) |
| [psiv-pack](../rust/psiv-pack/) | The sole runtime pack builder (`psiv-pack <rom> <pack>`), MIT zero-ROM starter pack generator (`psiv-pack sandbox <out-dir>`, [sandbox/](../rust/psiv-pack/src/sandbox/)), and unified mod CLI (`psiv-pack mod init/check/test/inspect/validate/scaffold/diff/map-export/map-import/schema`): the setup screen, release packages, and repository tools all run it |
| [psiv-core](../rust/psiv-core/) | Deterministic field, battle (`BattleRngMode`), event, party and save rules; no dependencies or engine types |
| [psiv-runtime](../rust/psiv-runtime/) | Pack-to-core conversion, game orchestration, cooperative `kit-script` mod coroutine execution ([mod_runtime/](../rust/psiv-runtime/src/mod_runtime/)), persistence integration and presentation snapshots |
| [psiv-sound](../rust/psiv-sound/) | Live PSIV driver, FM/PSG/DAC playback, chip and mod cue routing (`playback.rs`), `AudioMix` gain/balance/mute/mono mix controls, and register traces |
| [opn2](https://github.com/TusanHomichi/opn2) | Standalone MIT YM2612/YM3438 FM synthesizer. `psiv-sound` uses its discrete YM2612 mode from crates.io in [Cargo.toml](../rust/Cargo.toml). |
| [sn76489](https://github.com/TusanHomichi/sn76489) | Standalone MIT SN76489/Sega VDP PSG synthesizer. `psiv-sound` uses its Sega VDP mode from crates.io in [Cargo.toml](../rust/Cargo.toml). |
| [psiv-shell](../rust/psiv-shell/) | Engine-free desktop shell view models (`options_model`, `pause_model`, `mod_ui`), `settings.json` store (`settings_store`), mod boot/prevalidation (`mod_boot`), install/ROM candidate scanning (`install`, `pack_setup_scan`), and save-directory isolation policy (`save_dir`) shared cleanly below host bridges |
| [bevy](../bevy/) | Native Bevy desktop host over [psiv-shell](../rust/psiv-shell/) and `kit-bevy-host`: rendering, viewport/aspect scaling, CRT/shader post-processing, audio output, remappable pad/key input, `F1` Options overlay, `settings.json` host adapter, in-process ROM & MIT sandbox setup, `--dev` hot reload, per-mod save-store logging, and title Mods manager, plus headless capture binaries (`psiv-bevy-capture`, `psiv-bevy-tape`, `psiv-bevy-preview`). The runtime `Session` owns every game mode — field, scenes, dialogue, shops, camp, battle, title and game over |
| [psiv-campaign](../rust/psiv-campaign/) | The headless campaign runner: plays a route file through `Session::frame(pad)` with ordinary pad input and writes a replayable tape ([campaign runner](campaign/CAMPAIGN_RUNNER.md)) |
| [psiv-compare](../rust/psiv-compare/) | Presentation comparison (`presentation-rmse`) and cartridge scene-load work/registry analysis (`psiv-scene-loads`) |
| [psiv-oracle](../rust/psiv-oracle/) | Development-only [paired cartridge diagnostics](#paired-cartridge-diagnostics). The game defines the clock, memory layout and stop condition. The shared kit advances each emulator independently. |
| [psiv-frame](../rust/psiv-frame/) | Engine-free rendering from a `Session` and the pack ([#886](https://github.com/TusanHomichi/PSIV/issues/886)). The [software frame](scenes/SOFTWARE_FRAME.md) draws the title and [composes an observed field](scenes/SOFTWARE_FRAME.md#the-observed-field) with covers, dialogue and the camp menu. The separate [map layer](scenes/SOFTWARE_FRAME.md#the-map-layer) samples the current layout, tile animation and conveyor blits at the camera (clamped or wrapping), and the [field layer](scenes/SOFTWARE_FRAME.md#the-field-layer) draws the field sprites the session determines between its base and priority overlay, using the placement rules the Bevy host shares. Their coverage applies only to what each layer drew, since windows and other actors can obscure it. The [battle plane](scenes/SOFTWARE_FRAME.md#the-battle-plane) supplies ordered window, damage and cursor draws to the Bevy host. The battle art module also draws dynamic enemy tiles and selects both attack priorities from the runtime age. The [ending credits compositor](scenes/89_Ending.md#credits-renderer-079d0c) supplies RGBA8 pixels to the Bevy host. |
| [psiv-check](../rust/psiv-check/) | Repository checks (`docs`, `paths`, `feature-map`, `event-census`, `citations`, `rom-tables`, `size`, `issues`, `candidate`, and source-level `float` guard scanning Rust tokens and CommonMark Rustdoc examples across `psiv-core`, `psiv-data` and `psiv-runtime`) |
| [psiv-gate](../rust/psiv-gate/) | [Gate execution and receipts](development/verification.md#hosted-ci-steward-gate-and-candidate-verification), kept-worktree pull-request gating (`psiv-gate pr-gate`), kept-worktree preparation (`psiv-gate worktree`), worktree local-input caching (`psiv-gate local-inputs`), heavy-run lock supervision (`psiv-gate lock`), and process-tree measurement (`psiv-gate tree-rss`, sampling `/proc` `VmRSS`, CPU clocks, and load average; [#887](https://github.com/TusanHomichi/PSIV/issues/887)) |
| [psiv-native-verify](../rust/psiv-native-verify/) | Native observation contracts, standalone presentation verifiers (`alarm`, `order`, `zema`), recorded state validation, file identity checks, native RSS and release memory verdicts, and Bevy capture orchestration (`certify`, `ending`, `flash-attack`, `route`, `tape`) |
| [psiv-testkit](../rust/psiv-testkit/) | Scratch directories for the workspace's tests and the campaign runner's replay save store: the one sanctioned `temp_dir()` call ([development](DEVELOPMENT.md#run-checks)); `EvidenceDir`, the pack input audit's run directory, kept when the run fails and removed when it passes, and `mirror_files`, the content mirror that audit builds in ([verification](development/verification.md)) |

Game rules belong in the core; the runtime coordinates them, and the Bevy host presents
results and sends input, deciding nothing about game state. Runtime pack
extraction belongs in `psiv-pack` (`rust/psiv-pack/`); pack schema changes need
matching extraction and consumer validation; see [extraction](EXTRACTION.md).
The pack is a local input
([AGENTS.md](../AGENTS.md#protect-local-inputs-and-evidence)).

### Where presentation lives

The [original inventory](https://github.com/TusanHomichi/PSIV/blob/65750c25/docs/RUNTIME_DESIGN.md#where-presentation-still-lives)
counted 126 files and 42,981 lines in the retired Godot adapter at
`d46c095a`. Of those, 17,927 lines mixed retail presentation with engine
plumbing. By `65750c25`, both hosts used the same field, stage and window
compositors, capture clock and tape sequencer, shrinking the Godot adapter
to 75 files and 27,739 lines before it was retired in favour of the Bevy
host (`bevy/`).

| Retired Godot responsibility at `65750c25` | Files | Lines | Module roots |
|---|---:|---:|---|
| Player shell | 30 | 14,662 | `mod_ui`, `options_*`, `pack_setup*`, `pause_ui*`, `shell_*`, `pillarbox`, `post_process` |
| Platform, packs and viewport | 11 | 4,913 | `install`, `mod_boot*`, `hot_reload`, `pack_assets`, `save_dir`, `self_check`, `settings_store`, `viewport`, `smooth_camera` |
| Layer uploads and display | 15 | 2,912 | `battle`, `cutscene/{manifest,mod}`, `field_canvas`, `stage_plane`, `window_plane`, `field_overlay`, `transitions`, `plane`, `field_status`, `field_visuals`, `display`, `retail_surface` |
| Boot and diagnostics | 9 | 2,034 | `boot`, `debug`, `debug_config`, `tape_feed`, `field_palette_probe`, `rust_heap`, `test_support`, `named_caches`, `resident_memory` |
| Session and audio dispatch | 5 | 1,378 | `lib`, `title_bridge`, `runtime_events`, `sound_hooks`, `cutscene/state` |
| Audio output | 3 | 1,319 | `audio`, `audio_router`, `audio_shutdown` |
| Input | 2 | 521 | `input`, `input_remap` |

Count each historical snapshot with `git ls-tree -r --name-only <rev>` and
`git grep -h -e '^' <rev>` against the former adapter directory.

[`PresentationState`](../rust/psiv-frame/src/presenter.rs) observes each
runtime output once. `FieldCanvas` draws the map and sprites. `StagePlane`
composes battles, scenes, titles and credits. `WindowPlane` draws menu and
dialogue windows. The hosts upload those layers and apply the camera,
cover and player interface. The [software frame](scenes/SOFTWARE_FRAME.md)
documents the strict whole-frame checks and the cases where they refuse a
draw.

Keep presentation timing tied to the session. For instance, field sprite
animation depends on which frames run field objects, and a cutscene can
hide or replace those objects. Drawing twice must not advance either clock.
Client input, rendering, and persistence proofs run through the Bevy
verification hosts (`psiv-bevy-capture`, `psiv-bevy-tape`, `psiv-bevy-preview`)
and `psiv-native-verify` ([native drivers](campaign/NATIVE_DRIVERS.md)).

The [Bevy development host](DEVELOPMENT.md#bevy-development-host) uses
`kit-bevy-host` for keyboard edges, texture uploads and GPU readback.
PSIV supplies the 60 Hz session clock, camera and layer ordering. Scheduled
captures draw the live field, picture, stage, window and cover planes
at the same pre-input boundary as the retired Godot host. Sandbox controls also upload
the strict software frame to a single sprite so they can check rendering
independently of the live layers.

## The public runtime API

A game is a `Session` (`rust/psiv-runtime/src/session/mod.rs`), and that is the
whole of the runtime's public surface: `Session::frame(pad)` is
a frame of game, `Session::runtime()` hands out the read-only runtime for
presentation, the frame carries the views a shell draws (`Frame::battle`,
`Frame::title`, `Frame::game_over`, `Frame::notice` and the open menus'
`ShopView`/`CampView`), and `Session::start(data)` is the only way to build one
(`rust/psiv-runtime/src/session/start.rs`):

| Start | What it is |
| --- | --- |
| `with_battles(files)` | the run's battle pack: without it no encounter rolls |
| `with_saves(store)` | the run's save directory, as a `SaveStore` |
| `with_step_frames(frames)` | a harness that walks at a different pace |
| `with_battle_rng(mode)` | selects `BattleRngMode` (`RetailFeel`, `Fair`, or `Seeded`); updatable live via `Session::set_battle_rng` |
| `with_mod_scenes(scenes)` | registers compiled mod scene overrides (`scenes/*.script` / `.json`) into the built runtime |
| `with_mod_rules(rules)` | installs compiled declarative/WASM mod rules (`rules/*.json`) into the built runtime |
| `with_entry_override(entry)` | starts `new_game()` on an alternate `(map_id, spawn_idx)` instead of the retail opening event |
| `with_suppress_retail_triggers(suppress)` | suppresses compiled retail field triggers for campaign/total-conversion mods |
| `power_on()` | retail's boot: the pack's own first control, at the title |
| `field()` | the same boot with no front door (the debug selectors) |
| `new_game()` | the title's START: the initializer, battles armed, the opening fired |
| `continue_slot(n)` | the title's CONTINUE: slot `n` through the store |
| `from_slot_bytes(bytes, slot)` | a slot file's bytes, without a directory |
| `from_save(save)` | one decoded save: the fixtures' and tests' hand-built state |

The certification fixtures are the other documented way in
(`rust/psiv-runtime/src/session/debug.rs` plus the `Session::debug_*`
selectors), and they hand back sessions too.

`Runtime` — the engine's state — is crate-private in both directions: no
constructor and no method that takes `&mut self` is `pub`. A shell that tries to
build one, or to call a mutator through `Session::runtime()`, fails to compile
for the right reason, and the crate carries the proof: a `compile_fail` doctest
on `Runtime` (`rust/psiv-runtime/src/lib.rs`), the two on `Session`'s module,
and a source check (`rust/psiv-runtime/src/suites/visibility.rs`,
`no_runtime_mutator_is_public`) that fails when a new `pub fn (&mut self)` lands
in an `impl Runtime` block. The runtime's own rule tests moved inside the crate
with the mutators (`rust/psiv-runtime/src/suites/`, formerly
`rust/psiv-runtime/tests/`), because a gameplay rule that ticks the field with
an `Input` is not a pad-driven session; the pad-driven ones stayed integration
tests.

Two entry points in the crate are deliberately not games
(`rust/psiv-runtime/src/tools/`): the oracle-tape replay driver
(`psiv-runtime/src/bin/psiv-replay.rs`) and the legacy-save repair
(`psiv-runtime/examples/repair_progression.rs`). Both need the seams above to do
one whole documented job — replay a recorded tape and hand back a row per frame,
repair a copied slot in and a repaired slot out — and neither hands out a
`&mut Runtime`.

What remains of the shell is pictures, input mapping and the directory policy:
`rust/psiv-shell/src/save_dir.rs`
resolves `PSIV_SAVE_DIR` (refusing a scripted run that names none) and hands
`psiv_runtime::SaveStore` to the constructor, which owns every slot read, write
and erase from then on.

## The session frame

One `Session` (`rust/psiv-runtime/src/session/mod.rs`) owns the runtime and
turns a joypad byte into a frame of game: `Session::frame(pad)` is the one call
per 60 Hz frame. A window that is up owns the frame; otherwise an open shop or
inn window (`session/shop.rs`) or camp menu and chest window (`session/camp/`)
does, and the Camp button or a chest the field opened starts them. Everything
else is the field's frame: the dialogue window's input half, a pending `$F6`,
then the field or the scene, then the events that open windows (a talk, a
counter, a scene's own line, a choice, "nothing here", applied in
`session/route.rs`), then the window's own half — the cartridge's node order, so
the box takes its first open-animation step on the frame it opens. The `Frame`
carries the runtime events left for the shell, what the session opened
(`Frame::routed`), the dialogue signals, the scene a `$F6` started, the field
input it resolved and, for a menu frame, the camp's events, sound and the
failure of a SAVE the session itself wrote (`Frame::camp_save_error`). The menus' windows are views the shell draws (`ShopView`, `CampView`):
pages, cursors, the roster snapshot and the line a command answered with. The
shop catalog (counters, stock, inn rates) is `shops.json` read through
`psiv-data`; equip against unequip is decided from the equipment bytes, and a
sale pays half the item record's price word (`ps4.asm:135570`) for any item.
Some menu commands do not answer inside their own window: they destroy it and
hand the field to an event, exactly as the cartridge's `Field_MenuExit` does
(`ps4.asm:117150-117169`). `session/menu_scene.rs` owns that hand-off for both —
the ITEM menu's vehicle actions, which leave the menu closed, and Aiedo's inn,
which rebuilds its window and charges the bill when the scene returns
(`docs/camp/SHOPS.md`, "Finding 3").
The other hand-off runs the opposite way: a scene op that needs a window of the
session's own. `SceneOp::DestinationMenu` (the ship's `loc_63BC4`) blocks the
scene and reaches the session as a `ScenePresentation` event; `session/route.rs`
opens the destination mode (`session/destination.rs`), which owns the pad until
the player answers: a `DestinationView` for the shell (rows, cursor, the typed
confirm message, the closing phase) and `Runtime::answer_destination` back to the
scene, which retains the answer until `CommitDestination` writes `World_Index`
after the menu fade for a confirm; Cancel writes nothing
(`docs/scenes/41_InsideSpaceship.md`). The flight legs after it are
`SceneOp::LoadFlightMap` requests the runtime resolves from the cartridge's tables
by the current map and `World_Index`; a table with no row is a scene fault.
START and CONTINUE replace the runtime and clear the per-frame menu-scene
handoff with the other menu/window latches, so an old inn bill cannot consume
an unrelated later `SceneEnded`. Vehicle ITEM scenes snap the live party via
one core boarding rule and wait for the existing runtime camera glide only
when the retail original-coordinate bit test requires it. Every scene camera
pan is `SceneOp::PanCamera`: `Event_MoveCamera` runs X then Y on the runtime's
glide, and the scene waits for the arrival as the cartridge does.
The persistent `Saved_Sound_Index` byte lives in runtime: START clears it,
CONTINUE/field entry seed it from the loaded map, ordinary field loads update
it, and scene writes update or compare it before the Bevy host receives a chosen
sound op. Real-session Bevy restores read that runtime word without consuming
it, so repeated battle returns retain the selected track. Boarding also tells
the Bevy host to retain that sound through scene end without a synthetic restart. A
one-shot cue survives only for runtime-less debug fixtures. See
[Map-music transition boundary](#map-music-transition-boundary) below for the
`$ECED` map-load edge and zero-word restore rule.
The directions and the talk button resolve in the cartridge's order
(`Pad::field_input`, `rust/psiv-runtime/src/pad.rs`: `FieldObj_MovementsTbl`'s
sixteen d-pad masks — an opposing pair cancels, a horizontal beats a vertical —
and `FieldControls_GetInput`'s talk press taking the frame); the menus read
presses as edges against the previous frame's pad. The Bevy host sends the pad and
presents the frame; there is no mode left in front of the call.

## The front door and the end of play

The title is a session mode like any other
(`rust/psiv-runtime/src/session/title.rs`): the phases and their frame counts
(the Sega hold, the reveal transfer, the `#$233` Press Start hold,
`ps4.asm:86926`), the option window CONTINUE/START/ERASE DATA, the three-row
slot lists and the ARE YOU SURE? confirmation, all driven by the pad and
reported as a `TitleView` that [the software renderer](scenes/SOFTWARE_FRAME.md#the-title)
draws. START builds the retail initializer
inside the session, CONTINUE loads a slot through the session's `SaveStore`, and
ERASE DATA zeroes the picked slot's payload — no shell answers a request.
A defeat is the other boundary (`session/game_over.rs`): the field-status
windows (`session/notices.rs`) are acknowledged by the pad, and the fourteen
frames that follow gate the title's return, exactly as the shell's own fade
counted them. `Session::start_title()` puts a session at the front door; the
shell calls it on a power-on boot and the fade calls it on a defeat.

## The battle frame

A battle is a mode of the same session, not a script the shell plays
(`rust/psiv-runtime/src/session/battle/`). `EncounterRolled` or a scene's
`SceneBattleStarted` starts the runtime's own battle inside the field frame, and
from the next frame `Session::frame(pad)` runs the battle loop instead of the
field: the shared vblank/RNG tick, the command menu (the main options, the
per-character window, the target lists, the mounted skill window), beat playback
with the retail dwell of `12 * (Battle_Speed + 1)` frames and the post-battle
pages' confirm waits, the epilogue that pays the pools and levels the party, and
the frame the map refresh returns on. `Frame::battle` carries the loop's
read-only `BattleView` — the menu and its cursor, the narration window, the
damage block, the party strip, the enemies with their visibility, the beat and
its progress, live enemy attack objects with absolute ages and poses, plus the
retail sound cues the frame raised — and the Bevy host draws it,
deciding nothing. The buttons are the cartridge's own where its routines name
them (`Battle_MainOptions`, `Battle_CharCommand`, the tech/skill/item windows,
`Battle_VehSkills`; dispatched from `RunBattleRoutines2`, `ps4.asm:1123`), and the per-character window's
one-list layout keeps the shell's four-direction mapping with that difference
recorded in `session/battle/menu/`.

## State, events and persistence

The field uses 16-pixel collision cells with integer step progress. Map data,
transition predicates and object occupancy determine movement; the runtime
applies story-dependent map changes. The persistent roster, inventory and flags
survive battles and map changes.

The final flag model is four banks, with chest flags sharing extended events:

| Bank | Retail RAM | Meaning |
| --- | --- | --- |
| Event | `$F100` | Event IDs `$00–$FF` |
| Extended event / chest | `$F120` | Event IDs `$100–$1FF`; chest `n` is event `0x100+n` |
| Temporary event | `$F140` | Explicitly managed temporary flags |
| Town | `$F160` | Town flags |

There is no separate `$F156` flag bank. Earlier disassembly-label readings were
wrong; the correction and measured evidence remain in
[docs/source-notes/README.md](source-notes/README.md).

Triggers select retail scene transcriptions (or mod-authored scene overrides
loaded from `scenes/*.script` / `.json`; see [modding](MODDING.md) and the
[data-driven scenes design](scenes/DATA_DRIVEN_SCENES_SPIKE.md)). The core's
`SceneOp` interpreter accepts both zero-allocation compiled retail scenes and
owned data scenes, updating state and emitting effects; the runtime owns the
dialogue continuation —
the byte walk, the yes/no answers, the `$FA`/`$F2`/`$F6`/`$F7` codes and every
frame count that gates them — while the Bevy host handles actor motion and pixels.
The runtime's `DialogueRunner` (`rust/psiv-runtime/src/dialogue/`) owns the
message box: the open animation (nine frames, derived from the pack's window
geometry), the typewriter (one glyph per three frames, one per frame while
Speak is held), the choices, and the branches, which read the live `GameState`
at the moment they are evaluated. It runs in two halves per frame — the pad's
presses before the field tick, the `$F2` actions and the typewriter after it —
because that is the cartridge's node order, and the split is what keeps a flag
write on the correct side of a field tick. Its input is one `Pad` (the joypad
byte of `ps4.constants.asm:1877-1884`); its outputs are presentation signals and
a `DialogueView` snapshot the window node draws. The pack it walks is part of the
loaded data (`GameData::dialogue`, read by `GameData::load` with the maps and the
sound) and every runtime constructor installs it, so a runtime whose message box
cannot resolve an entry is not a state a caller can build. Fork-rewritten scene bodies
require validation against the retail bytes. See [scene research](scenes/README.md),
[dialogue](scenes/SCENE_DIALOGUE.md) and [presentation](scenes/SCENE_PRESENTATION.md).

Save serialization uses the retail SRAM layout with three local slot files, and
every slot operation (the title's slot list, CONTINUE, ERASE DATA and the camp's
STATE > SAVE) runs inside the session's `SaveStore`. Runs whose mods can change
game state isolate saves under `saves/mods/<profile>/` with a `mod_profile.json`
sidecar without altering `.sram` bytes; the kit's save plan decides which
([saves.rs](../rust/psiv-data/src/mods/saves.rs), [modding](MODDING.md)). See [save format](camp/SAVE_FORMAT.md),
[field state](field/FIELD_STATE.md) and [party ORDER](camp/PARTY_ORDER.md).

## RNG design

The field LCG and battle mixer use one shared 32-bit seed. Preserve the original
integer operations, draw ordering and frame scheduling. The battle mixer
replaces the hardware VDP H/V counter read with a deterministic surrogate;
see [the implementation](../rust/psiv-core/src/battle/rng.rs).

This preserves the transcribed battle formulas while changing the hardware
random stream. Battle comparison must account for that difference instead of
claiming identical per-frame battle rolls. Field replay and battle formula
checks have distinct oracle fixtures.

## Fidelity and original bugs

The retail cartridge is the behavioral reference. Preserve intentional quirks;
deliberate fixes to demonstrable original bugs need explicit source evidence
and a discrepancy record in [docs/source-notes/README.md](source-notes/README.md). Existing
fixes do not authorize arbitrary balance changes or guessed ability effects.

Presentation uses extracted art and decoded layouts. The current desktop
viewport is 1280×800; selected comparisons use the original 320×224 surface.
Viewport, camera, timing and matched game state are part of a visual result.
See [camera](field/CAMERA.md), [color pipeline](field/COLOR_PIPELINE.md),
[battle UI](battle/BATTLE_COMMAND_UI.md) and [sound integration](sound/SOUND_INTEGRATION.md).

## Verification

The original-game oracle is a headless Genesis Plus GX libretro host in
[oracle/](../oracle/README.md). It is implemented and used for development;
it is not a runtime dependency. Native verification binaries in `bevy/`
(`psiv-bevy-capture`, `psiv-bevy-tape`, `psiv-bevy-preview`) and
`rust/psiv-native-verify/` provide separate input, presentation, and
SAVE/CONTINUE checks.

Use [DEVELOPMENT.md](DEVELOPMENT.md) for commands; what each kind of evidence
establishes is owned by [AGENTS.md](../AGENTS.md#verify-the-claim-you-intend-to-make).

### Paired cartridge diagnostics

[`psiv-oracle`](../rust/psiv-oracle/) compares two fresh emulator boots with
the same cartridge and initial save. The adapters and local media stay
outside the game workspace. The public tests use two synthetic devices.
Run them with `cargo test --manifest-path rust/Cargo.toml -p psiv-oracle`.

1. Call `record` with a fresh reference and a normal video-frame tape.
   VInt reads the pads and increments `Main_Frame_Count` under the same
   gate (`ps4.asm:615`, `ps4.asm:623`). At each advance of the big-endian
   word at `$FFFFEF1C`, retain that frame's eight held levels, video frame
   number and hashes of work RAM immediately before and after the frame.
   The last observation before the increment includes intervening lag.
2. Call `compare` with the recording and two fresh devices. Each device
   holds each consumed input until its own counter advances once. A step
   limit bounds the wait. Optional fixture writes use one-based game
   steps and run once before the first attempt, even during lag. The
   reference must reproduce its original frame numbers and both hashes.
3. Arm both trace filters for HV reads only. `UpdateRNGSeed2` uses the
   beam position (`ps4.asm:86097`). A read on either device, including
   during lag, ends coverage before that step. The stop names the step
   and its two video boundaries. Keep using Genesis Plus GX for battle
   timing and the existing fixtures.

The report counts **all** work-RAM differences at each boundary. Diagnostic
columns distinguish the stack range `$4712..$4FF0` (exclusive end, from
the end of `Vehicle_Stats` to `System_Stack`), the sound driver pages
`$5000..$5300` and changes to the collision bit alone in `VDP_Status_Reg`
(`$EF23`, mask `$20`). See `ps4.constants.asm:2070`,
`ps4.constants.asm:2339`, `ps4.constants.asm:2342`, `ps4.asm:552` and
`ps4.asm:633`. These columns help locate a difference. None exempts it.

At each completed step, compare the 64 KiB of VRAM in bus order, 64 packed
nine-bit CRAM words, 40 eleven-bit VSRAM words and 8,192 packed battery
bytes. Map each output channel back to its exact position on the active
device's 15-level DAC ladder. Reject ambiguous ladders, off-ladder values
and different dimensions. A differing pixel records its coordinates,
both clocks and whether the video memories agreed. Same-device frame
receipts still compare the original RGB bytes. `Report::matches` requires
a complete schedule with every comparison equal, including the initial
save changes and transient writes.

## Map-music transition boundary

The runtime owns the map-music decision. A field load's music branch writes
`Saved_Sound_Index` and raises the `$ECED` edge (`$051812`); the load's tail
consumes it (`$051958`) with `Sound_StopAll`, a frame and the saved word
(`$05197A`). The runtime reports that as `LoadedMap::music_change` on
`MapChanged`, and the shell plays only it, so a load that raised no edge leaves
the music playing. At the restore edges (the battle return's copy at `$033E0C`,
a scene's end) the shell copies the runtime's saved word; a zero word is no
request, since the driver's queue drops every id below `$81`, and is never
replaced by the map's raw id ([#73](https://github.com/TusanHomichi/PSIV/issues/73);
`docs/sound/SOUND_INTEGRATION.md`).
