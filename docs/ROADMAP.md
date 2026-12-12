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
  2026-10-15, replacing "Linux and the Steam Deck"), on the latest stable
  Godot with one pinned engine version. The project has no Windows or Mac
  hardware, so testers on those platforms can run the built-in `--self-check`
  CLI smoke check (`-- --self-check`) and report its verdict.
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
  ([#133](https://github.com/TusanHomichi/PSIV/issues/133)).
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

- **Built-in `--self-check` CLI smoke mode** (shipped) & reference comparison
  follow-up ([#134](https://github.com/TusanHomichi/PSIV/issues/134)):
  `-- --self-check` verifies pack load (with `packs/sandbox` fallback), a
  deterministic 60-frame simulation digest, settings round-trip, save-directory
  writability, and audio init (`0`/`1` exit code); comparing player builds
  against full reference checkpoints remains tracked under `#134`.
- **Mod support (shipped through [`v1.1.0`](https://github.com/TusanHomichi/PSIV/releases/tag/v1.1.0), [#118](https://github.com/TusanHomichi/PSIV/issues/118), plus engine upgrades):**
  shareable mod overlay folders resolved in memory (`PackOverlay`), automatic
  modded save isolation, settings-backed in-game Mods manager (`settings.json`
  toggles and load-order overrides, `[TOTAL CONVERSION]` and `Requires:` badges)
  and error screens, published JSON Schemas (`docs/schemas/`), `psiv-pack mod`
  (`init`/`check`/`diff`/`schema`), sparse map cell patches, `"$add"` and
  `"$delete"` record edits, `requires` / `load_after` / `load_before`, total
  conversions + `entry_map` / `entry_spawn`, public `.script` / `.json` mod scenes (`scenes/*.script`), and
  external `.ogg`/`.wav` mod audio (`assets/audio/{bgm,sfx}/`)
  ([modding guide](MODDING.md)).
- **Player options & zero-ROM sandbox:**
  `F1` four-tab **Options** overlay (`Graphics` aspect/scaling/CRT shaders/window/frame pacing,
  `Audio` master/FM/PSG/BGM/SFX balance/mute/mono/`ModThenChip`, `Gameplay` Turbo `2x–4x` &
  Battle RNG mode, `Controls` live key/pad remapping and glyph families) backed by
  [`docs/schemas/settings.schema.json`](schemas/settings.schema.json), and the MIT
  zero-ROM starter pack (`psiv-pack sandbox` / `packs/sandbox/`, **Play Sandbox (No ROM)**).
- **Story & campaign modding roadmap** ([#814](https://github.com/TusanHomichi/PSIV/issues/814)):
  public label-based `.script` mod scenes ([#815](https://github.com/TusanHomichi/PSIV/issues/815))
  and external custom audio/total-conversion entry overrides have landed;
  remaining incremental milestones are data-driven map triggers, dialogue hooks,
  and new dialogue trees/portraits ([#816](https://github.com/TusanHomichi/PSIV/issues/816)),
  public manga cutscene panels and additive sprites/battle art ([#817](https://github.com/TusanHomichi/PSIV/issues/817)),
  brand-new maps, additive RPG tables, and campaign mode ([#818](https://github.com/TusanHomichi/PSIV/issues/818)),
  and mod-namespaced save state, symbolic references, roster expansion, and story
  test tooling ([#819](https://github.com/TusanHomichi/PSIV/issues/819)).
- Presentation fidelity: whole-scene staging, ability animations, audio timing
  ([`presentation` issues](https://github.com/TusanHomichi/PSIV/issues?q=is%3Aissue+is%3Aopen+label%3Apresentation)).
- **Selectable battle RNG modes** ([#6](https://github.com/TusanHomichi/PSIV/issues/6)):
  `RetailFeel` (cartridge LCG default), `Fair` (`FairRng`), and `Seeded(u32)` (`SeededRng`),
  live-switchable from **Options (`F1`) → Gameplay**.
- Everything else labeled
  [`post-release`](https://github.com/TusanHomichi/PSIV/issues?q=is%3Aissue+is%3Aopen+label%3Apost-release).

## What "done" means

A gameplay item closes when the mechanic has a cartridge-backed rule, a
regression test, and a native input check where one applies. A presentation
item closes on a comparison against the matching original frame or region.
The [workflow](AGENT_WORKFLOW.md) owns how work is planned, verified and
handed off.
