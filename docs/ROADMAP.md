# Roadmap

[Project overview](../README.md) · [Contributing](../CONTRIBUTING.md) ·
[Documentation index](README.md)

## Goal

Ship and maintain a cartridge-faithful native Phantasy Star IV on desktop and
Steam Deck, and grow its modding architecture so players and creators can build
new side-quests, remixes, and standalone stories in the Algo universe.

## Decisions (owner, 2026-10-14)

- **The 1.0 bar:** the unmodified game is completable natively from New Game
  to the Ending. Remaining fidelity and presentation gaps ship as a list of
  known differences (the `gameplay-fidelity` and `presentation` issues) and
  are fixed in maintenance.
- **Platforms for 1.0:** Linux, the Steam Deck, Windows and macOS (owner,
  2026-10-15, replacing "Linux and the Steam Deck"), shipped on the native
  Bevy runtime. The project has no Windows or Mac
  hardware, so testers on those platforms can run the built-in `--self-check`
  CLI smoke check (`--self-check`) and report its verdict.
- **Active work is GitHub issues**, under the record policy the
  [workflow](AGENT_WORKFLOW.md#where-work-and-its-record-live) owns.

## 1.0 checklist

The open items are the
[`v1.0-blocker` issues](https://github.com/TusanHomichi/PSIV/issues?q=is%3Aissue+is%3Aopen+label%3Av1.0-blocker).

- [x] **The full campaign.** The headless route reaches the Ending, and the
  native game replays it in one continuous tape ([#116](https://github.com/TusanHomichi/PSIV/issues/116)).
- [x] **No memory leak** in long native sessions
  ([#92](https://github.com/TusanHomichi/PSIV/issues/92); the full-route RSS
  bracket ran on 2026-10-21 and passed at the tightened 8 MB/64 bounds,
  [#155](https://github.com/TusanHomichi/PSIV/issues/155)).
- [x] **No untranscribed trigger scenes.** The event census allowlists reach
  zero ([#56](https://github.com/TusanHomichi/PSIV/issues/56),
  [#71](https://github.com/TusanHomichi/PSIV/issues/71),
  [#81](https://github.com/TusanHomichi/PSIV/issues/81),
  [#83](https://github.com/TusanHomichi/PSIV/issues/83)).
- [x] **Scene palette tones**: the tone flashes and held lines scenes draw
  with ([#162](https://github.com/TusanHomichi/PSIV/issues/162)).
- [x] **Hosted CI** for the checks that need no ROM
  ([#15](https://github.com/TusanHomichi/PSIV/issues/15)).
- [x] **The latest Godot and gdext**, one pinned engine version
  ([#133](https://github.com/TusanHomichi/PSIV/issues/133)) *(1.0 runtime;
  retired after `v1.1.1` in favor of the native Bevy runtime)*.
- [x] **Windows and macOS builds**, built and started by CI on each system
  ([#117](https://github.com/TusanHomichi/PSIV/issues/117)).
- [x] **A pack builder that needs no Python**: `psiv-pack`, in Rust, ships in
  every release download and is the sole runtime pack builder ([#216](https://github.com/TusanHomichi/PSIV/issues/216)).
- [x] **A release package** for every platform ([#115](https://github.com/TusanHomichi/PSIV/issues/115)).
  Published in [`v1.0.0`](https://github.com/TusanHomichi/PSIV/releases/tag/v1.0.0)
  with checked, first-run smoke-tested, provenance-attested archives for
  Linux/Steam Deck, Windows, and macOS.
- [x] **Documentation for public readers**
  ([#132](https://github.com/TusanHomichi/PSIV/issues/132)).
- [x] **A README for players:** build the pack, run the game, controls, known
  differences ([README](../README.md)).

## After 1.0

- **Native Bevy runtime & clean-room sound (shipped on `main`, post-`v1.1.1`):**
  retired `psiv-godot` and the Nix flake in favor of the native Bevy desktop
  host (`bevy/`), engine-free software frame compositor (`psiv-frame`),
  standalone crates.io `opn2` / `sn76489` chip crates with golden retail PCM
  digest checks, native parallel CI, and cross-platform Bevy release packaging
  (`psiv-release`).
- **Built-in `--self-check` CLI smoke mode** (shipped) & reference comparison
  follow-up ([#134](https://github.com/TusanHomichi/PSIV/issues/134)):
  `--self-check` verifies pack load (with `packs/sandbox` fallback), a
  deterministic 60-frame simulation digest, settings round-trip, save-directory
  writability, and audio init (`0`/`1` exit code); comparing player builds
  against full reference checkpoints remains tracked under `#134`.
- **Shared `reborn-kit` platform & modding engine (shipped through Phases 0–4,
  [#118](https://github.com/TusanHomichi/PSIV/issues/118),
  [#885](https://github.com/TusanHomichi/PSIV/issues/885)):**
  shareable mod overlay folders resolved in memory (`PackOverlay`), automatic
  modded save isolation, settings-backed in-game Mods manager (`settings.json`
  toggles and load-order overrides, `[TOTAL CONVERSION]` and `Requires:` badges)
  and error screens, published JSON Schemas (`docs/schemas/`), unified
  `psiv-pack mod` CLI (`init`/`check`/`test`/`inspect`/`validate`/`scaffold`/`diff`/`map-export`/`map-import`/`schema`),
  sparse map cell patches, `"$add"` and `"$delete"` record edits, `requires` /
  `load_after` / `load_before` / `conflicts`, total conversions + `entry_map` /
  `entry_spawn` / `suppress_retail_triggers`, public `.script` / `.json` mod
  scenes (`scenes/*.script`), mod-namespaced persistent save state
  (`slot_N.mod_state.json`), declarative rules (`rules/*.json`: `kit-expr`
  formulas & rule tables, 5-phase hooks, declarative & sandboxed `kit-wasm`
  providers, cooperative scripts), presentation-only themes/audio cues/WGSL
  shaders (`themes/*.json`, `audio_cues/*.json`, `shaders/*.wgsl`), and
  external `.ogg`/`.wav` mod audio (`assets/audio/{bgm,sfx}/`)
  ([modding guide](MODDING.md)).
- **Player options & zero-ROM sandbox:**
  `F1` four-tab **Options** overlay (`Graphics` aspect/scaling/CRT shaders/window/frame pacing,
  `Audio` master/FM/PSG/BGM/SFX balance/mute/mono/`ModThenChip`, `Gameplay` Turbo `2x–4x` &
  Battle RNG mode, `Controls` live key/pad remapping and glyph families) backed by
  [`docs/schemas/settings.schema.json`](schemas/settings.schema.json), and the MIT
  zero-ROM starter pack (`psiv-pack sandbox` / `packs/sandbox/`, **Play Sandbox (No ROM)**).
- **Story & campaign modding roadmap** ([#814](https://github.com/TusanHomichi/PSIV/issues/814)):
  public label-based `.script`/`.json` mod scenes ([#815](https://github.com/TusanHomichi/PSIV/issues/815),
  including `panel_create`), data-driven map triggers, retail trigger
  suppression, additive dialogue trees and portraits
  ([#816](https://github.com/TusanHomichi/PSIV/issues/816)), additive panel
  records (`presentation/panels.json`), additive sprite sheets
  (`sprites/*.json`), brand-new maps (`patches/maps/`), external custom audio,
  mod-namespaced save state (`slot_N.mod_state.json`), story starter template,
  and headless `psiv-pack mod test`
  ([#819](https://github.com/TusanHomichi/PSIV/issues/819)) have landed;
  remaining milestones are high-level PNG manga-panel scene ops and additive
  battle art ([#817](https://github.com/TusanHomichi/PSIV/issues/817)),
  campaign title branding and custom ending/credits flows
  ([#818](https://github.com/TusanHomichi/PSIV/issues/818)), and optional
  >11-character custom roster expansion
  ([#819](https://github.com/TusanHomichi/PSIV/issues/819)).
- Presentation fidelity: whole-scene staging, ability animations, audio timing
  ([`presentation` issues](https://github.com/TusanHomichi/PSIV/issues?q=is%3Aissue+is%3Aopen+label%3Apresentation)).
- **Selectable battle RNG modes** ([#6](https://github.com/TusanHomichi/PSIV/issues/6)):
  `RetailFeel` (cartridge LCG default), `Fair` (`FairRng`), and `Seeded(u32)` (`SeededRng`),
  live-switchable from **Options (`F1`) → Gameplay** (oracle-derived
  distribution histogram verification remains open under `#6`).
- Everything else labeled
  [`post-release`](https://github.com/TusanHomichi/PSIV/issues?q=is%3Aissue+is%3Aopen+label%3Apost-release).

## What "done" means

A gameplay item closes when the mechanic has a cartridge-backed rule, a
regression test, and a native input check where one applies. A presentation
item closes on a comparison against the matching original frame or region.
The [workflow](AGENT_WORKFLOW.md) owns how work is planned, verified and
handed off.
