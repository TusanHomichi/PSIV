# Modding PSIV

[Project overview](../README.md) · [Documentation index](README.md) ·
[Player's guide](PLAYING.md)

PSIV's game data is not compiled in (its rules and event scripts are). The game
reads the data at start-up from a **data pack**, a directory of JSON tables, PNG
images and sound data that `psiv-pack` builds from your US retail ROM.

You can mod PSIV without touching the base pack by dropping **shareable mod
folders** into your `mods/` directory — or by editing a copy of `runtime-pack/`
and running `psiv-pack mod diff` to turn your edits into a compact delta mod
folder.

> **Looking to build a brand-new story or campaign?** Today's mod system covers
> data tables, dialogue edits/additions/deletions, map patches,
> NPCs/chests/warps, formations, custom scene scripts (`scenes/*.script` /
> `.json`), mod-namespaced persistent save state (`slot_N.mod_state.json`),
> declarative rules and sandboxed WASM providers (`rules/*.json`),
> presentation-only UI themes, audio cues, and WGSL shaders (`themes/*.json`,
> `audio_cues/*.json`, `shaders/*.wgsl`), custom BGM/SFX audio
> (`assets/audio/{bgm,sfx}/`), total conversions (`"kind": "total_conversion"` +
> custom `entry_map`/`entry_spawn`/`suppress_retail_triggers`), mod
> requirements and load-order rules, and custom art
> ([roadmap](https://github.com/TusanHomichi/PSIV/issues/814)).

## Quick start: shareable mod folders

A mod is a folder carrying **only your edits and original assets**, never base
pack files:

```text
mods/
  my-mod/
    mod.json                      # descriptor: id, version, kind, requirements
    patches/
      battle/enemies.json         # sparse ID-keyed JSON patches
      dialogue/trees.json         # dialogue edits (replace/lines, $add/$delete)
    scenes/
      opening.script              # optional custom event scenes (.script / .json)
    assets/
      maps/010_Piata.png          # optional replacement PNG art
      audio/bgm/Title.ogg         # optional replacement BGM/SFX (.ogg / .wav)
```

### Where the game looks for mods

1. **`PSIV_MODS`** (if set):
   - Set `PSIV_MODS=none` (or `0`) to run the unmodified base pack with all mods
     disabled.
   - Set `PSIV_MODS=/path/to/mod-a:/path/to/mod-b` (use `;` on Windows) to load
     explicit mod folders in that exact order (a mod's requirements must come
     before it).
2. Otherwise, the install's `mods/` directory (independent of `PSIV_RUNTIME_PACK`,
   so pointing `PSIV_RUNTIME_PACK` at an alternate or read-only base pack still
   uses your writable `mods/` folder):
   - **Installed release build:** `<user data folder>/mods/` (see
     [where your pack and saves live](PLAYING.md#where-your-pack-and-saves-live)).
   - **Source checkout:** `mods/` at the repository root.

The load order of `mods/` and which mods are on live in `settings.json`
(`mods.entries`, first loads first; a later mod overrides an earlier one), kept
by the **Mods** screen. A mod newly dropped into `mods/` joins the end of the
order enabled, except a total conversion, which starts disabled so it never
replaces your game unasked. The order is checked against every mod's
`requires`, `load_after` and `load_before`; when it breaks one, the game starts
no mods and offers the order that fixes it
([When an edit does not fit](#when-an-edit-does-not-fit)). A mod whose folder
or `mod.json` cannot be read, or a link in `mods/` whose target is gone, is
skipped and named in the game log (under `PSIV_MODS` it is refused
instead), and the **Mods** screen keeps the saved list until every mod can be
read. This also applies if the game cannot read `mods/` itself or its
link points to a missing folder. An absent `mods/` counts as an empty folder.

If a broken copy still declares a known ID, it keeps that ID's saved
setting. The screen identifies it by folder and shows its own error even
when a working copy shares the ID. Only a valid copy can load.

Mods resolve in memory over the base pack, without a staging mirror and without ever
modifying `runtime-pack/` or `saves/`. Rebuilding the base pack from your ROM never touches `mods/`.

> **Automatic save isolation:** Mods that can change the game never touch your
> vanilla `saves/slot_1..3.sram`. When an active mod patches a table, adds a
> scene or map, sets `entry_map` or `suppress_retail_triggers`, or defines
> executable rules, or when the game runs on a root other than the retail pack
> (such as the zero-ROM sandbox, which saves in `saves/mods/sandbox/`, or a
> total conversion), and `PSIV_SAVE_DIR` is not set, the game saves into
> `saves/mods/<profile>/`. `<profile>` is derived from those mods' IDs in load
> order (not their version numbers, so updating a mod keeps your progress).
> On a retail base root, mods that only touch presentation (art, audio, themes,
> audio cues, or shaders) cannot change game state, so they share your vanilla
> saves. A small `mod_profile.json` sidecar is written beside the
> modded slots without altering `.sram` bytes — so you can still copy a vanilla
> `slot_1.sram` into a mod's save folder to test a mod mid-campaign, or set
> `PSIV_SAVE_DIR` to point anywhere you want. When active mods differ from the
> save folder's `mod_profile.json` (added, removed, reordered, or version
> changed), the title screen surfaces an in-game notice. When an older release
> kept saves for your mods in another folder, the title screen says so once and
> leaves a `SAVES_MOVED.txt` note there naming the new folder; those saves are
> never moved or deleted.
>
> **In-game Mods indicator and manager:** Whenever one or more mods are active
> (or discovered under `mods/`), the title screen displays active mods and a
> **Mods** button (`M`) to inspect load order, view **`[TOTAL CONVERSION]`** and
> **`Requires:`** badges and each mod's problems, toggle mods on/off, reorder
> load priority (`Up`/`Dn`), and **Apply Suggested Order** when the current one
> breaks a mod's rules. **Apply & Reload** checks the new list exactly as the
> next start will before it writes `settings.json`, and writes nothing if that
> check fails. The list is read-only when `PSIV_MODS` specifies explicit paths.
> Vanilla runs with no mods installed keep the retail title screen unchanged.

## Modding with an AI assistant

If you point an AI assistant or coding agent at this repo (or at an installed
release folder) to create a mod:

1. **Never distribute or commit base pack files.** Create a mod folder with
   `psiv-pack mod init` (ships inside every release archive beside the game
   binary, or run via `cargo run --release --manifest-path rust/Cargo.toml -p psiv-pack -- mod ...`).
2. **Use the published JSON Schemas** under [`docs/schemas/`](schemas/)
   ([`mod.schema.json`](schemas/mod.schema.json) and `docs/schemas/patches/`) —
   generated directly from `psiv-data`'s Rust types — so editors and coding
   agents can validate `mod.json` and every `psiv-data` table patch directly without reading
   Rust source.
3. **Patch tables by stable ID under `patches/`** (see the table key reference
   below) and place original replacement art/audio under `assets/`.
4. **Validate before launching** with `psiv-pack mod check <base-pack> <mod-dir>`.
   It runs the exact same fail-closed schema checks the game runs on startup and
   names the mod, file, and field if anything does not fit.
5. **Drop the validated mod folder into `mods/`** (or test directly with
   `PSIV_MODS=/path/to/mod`).

## `mod.json` manifest

```json mod.json
{
  "schema_version": 1,
  "id": "hard-mode",
  "name": "Hard Mode",
  "version": "1.0.0",
  "kind": "overlay",
  "authors": ["Your Name"],
  "description": "Raises early enemy HP and tweaks Hahn's BioPlant greeting",
  "requires": {"base-fixes": "*"},
  "load_after": ["base-fixes"],
  "game": {"psiv": {}}
}
```

- `schema_version`: `1`, the version of `mod.json` itself.
- `id`: 1–64 lowercase ASCII letters, digits, `.`, `-` or `_`, starting with a
  letter or digit (excluding reserved Windows device names such as `con` or
  `nul`). The game reserves `psiv` and `sandbox` on both installations.
  If an older mod ID starts with `-` or `_`, give the mod a new ID and
  check its position and switch in **Mods**. Settings upgrades skip those
  IDs and keep the original file as a backup on the first save.
- `version`: a semantic version (`1.0.0`, `2.0.0-beta.1`).
- `kind`: `overlay` for a mod that patches the game; `total_conversion` for a
  complete pack that replaces the game's data (it carries whole tables at
  their pack paths rather than `patches/`, and starts disabled when first
  found).
- `requires`: mods that must be enabled and load earlier, each with a
  version range (`"*"` for any, `">=1.2.0"`, `"^1.0"`).
- `load_after` / `load_before`: mods this one must follow or precede when
  both are enabled, without requiring them.
- `conflicts`: mods (and version ranges) this one cannot run with.
- `capabilities`: optional list of host capabilities requested by rule-mutating
  or WASM features (`sim.battle`, `sim.world`, `sim.state`, `sim.script`,
  `wasm_battle`). Pure data/scene/asset mods and read-only `observe` hooks
  require no capabilities.
- `game.psiv.entry_map` and `game.psiv.entry_spawn`: optional starting map ID
  (`u16`) and spawn/entrance index (`u16`, defaults to `0` when omitted;
  requires `entry_map`) to open New Game directly onto that map instead of
  the retail opening event (`event 0`).
- `game.psiv.suppress_retail_triggers`: optional campaign-mode boolean
  (`false` by default) that suppresses compiled retail field triggers across
  all maps so standalone campaigns run only their own `custom_triggers` and
  scenes. Individual maps can also set `"suppress_retail_triggers": true` in
  `patches/maps/<map>.json`.
- Published JSON Schema: [`docs/schemas/mod.schema.json`](schemas/mod.schema.json)
  (with strict `additionalProperties: false` matching the runtime loader).

A mod carries no load position or on/off switch of its own: the **Mods**
screen keeps both in `settings.json`. A `mod.json` written for an earlier
release (`format_version`, `pack_format_version`, `order`, `enabled`,
`dependencies`, `replaces_base`, a single `author`) is refused with the
change each old field needs.

### Pack format and compatibility

The base pack carries its own `mod.json` (`kind` `base`, or `sandbox` for the
zero-ROM starter pack) and declares the pack format it was built in
(`manifest.json` `format_version`, now `5`). A base pack an older PSIV built is
refused at startup, before any mod loads, and the setup screen rebuilds it from
your ROM. Mods declare no pack format: every patch is checked against the pack
this build reads, field by field, so a mod keeps loading across releases as
long as the fields it edits still exist, and a field that was renamed or
removed fails closed naming the mod, the file and the place.

## CLI tools (`psiv-pack mod`)

Every release archive includes the `psiv-pack` executable alongside the game
(`psiv-pack`, `psiv-pack.exe`, or `PSIV.app/Contents/MacOS/psiv-pack`). In a
source checkout, replace `psiv-pack` with
`cargo run --release --manifest-path rust/Cargo.toml -p psiv-pack --`.

| Command | What it does |
| --- | --- |
| `psiv-pack mod init <out-dir> --id <id> [--name <name>] [--version <ver>] [--author <author>]... [--description <desc>] [--requires <id>]... [--load-after <id>]... [--total-conversion] [--entry-map <u16>] [--entry-spawn <u16>] [--suppress-retail-triggers] [--template <empty\|example\|story>]` | Scaffolds a mod folder (`mod.json`, `patches/`, `assets/`, `scenes/`). `--template story` generates a complete multi-scene symbolic story mod using a custom dialogue tree and mod-namespaced save state that passes `mod check` and `mod test` out of the box. `--requires` adds `"<id>": "*"` to `requires`; edit the range by hand to pin a version. |
| `psiv-pack mod check <base-pack> <mod-dir>... [--strict]` | Layers one or more mods over `<base-pack>` in the order given, runs full schema and `scenes/*.script`/`.json` compilation validation (including pack cross-references), and reports shareability notes/warnings (without failing original hand-drawn assets or private local mods; `--strict` fails on a warning). |
| `psiv-pack mod test <base-pack> <mod-dir>... [--strict]` | Runs `mod check` plus a headless `psiv-runtime` smoke test: boots New Game, exercises every mod scene and map `custom_triggers` target, and verifies an atomic `SAVE -> CONTINUE -> ERASE` round-trip in an isolated temporary save directory (checking both untouched retail `.sram` bytes and `slot_N.mod_state.json`). |
| `psiv-pack mod inspect --root <base-pack> [--pack <mod-dir> [--pack <mod-dir>]... \| --mods-dir <dir>] [--json]` | Inspects either explicit repeatable `--pack` overlays or a `--mods-dir` directory (mutually exclusive) over `<base-pack>` through the unified `kit-ui` catalog report: load order, save scope, stack fingerprint, compiled WASM providers, active shader overrides, theme token count, audio cues, and warnings. |
| `psiv-pack mod validate --root <base-pack> [--pack <mod-dir> [--pack <mod-dir>]... \| --mods-dir <dir>] [--strict] [--json]` | Runs bounded discovery, mount, rules, WASM ABI/fuel, static WGSL interface, and scene validation with optional `--json` diagnostics (`--strict` promotes warnings to errors). Use `psiv-bevy mods validate` (same selection flags) to additionally run full Naga WGSL shader validation. |
| `psiv-pack mod scaffold <out-dir> --id <id> [--name <name>] [--kind <overlay\|total_conversion>] [--base <id>] [--schemas <rel-path>] [--json]` | Generates a starter mod directory using the shared `kit-ui` scaffold layout; pass `--schemas <rel-path>` to also emit editor JSON Schema mappings. |
| `psiv-pack mod map-export <base-pack> <map-id-or-stem> <out.tmj>` | Exports a map from `<base-pack>` to a Tiled `.tmj` document for visual editing. |
| `psiv-pack mod map-import <base-pack> <in.tmj> <mod-dir>` | Imports an edited Tiled `.tmj` map back into sparse map patches inside `<mod-dir>`. |
| `psiv-pack mod diff <base-pack> <edited-pack> <out-dir> [--id <id>] [--name <name>] [--version <ver>] [--allow-derived]` | Diffs an edited pack copy against `<base-pack>` into sparse JSON patches and brand-new assets; refuses whole unkeyed base arrays and modified base-path binary assets unless `--allow-derived` is passed. |
| `psiv-pack mod schema <out-dir> [--check]` | Generates Draft 2020-12 JSON Schema files from `psiv-data` into `<out-dir>` (or with `--check`, verifies `<out-dir>` is byte-for-byte in sync with `psiv-data`). |

## What each file holds and its patch key

The game reads pack data through `psiv-data` (`rust/psiv-data/src/`), and the
Rust types there are the single owning schema: a field's name, type and range
are what the loader accepts, and the published Draft 2020-12 JSON Schemas under
[`docs/schemas/`](schemas/) are generated directly from those types (enforced
in sync by unit tests and `psiv-pack mod schema docs/schemas --check`). Under
`patches/<file>`:

- **Keyed tables** take an object keyed by each record's key
  (`{"10": {"hp": 99}}`) that edits only the fields you name. Unknown fields
  are refused (`additionalProperties: false`), and editing a key the table
  does not have fails closed, so a typo never creates a broken record. A
  record you write in full replaces it with `{"$replace": {...}}`; an optional
  field is removed with `{"$unset": true}`; a list that is not a keyed table is
  written whole.
- **New records (`"$add"`)** go in an object keyed by the new record's key,
  inside the table's patch: `{"formations": {"$add": {"504": {...}}}}`. The
  record leaves out its key field (the object key supplies it) and must carry
  every other required field. These tables accept additions:
  - `battle/enemies.json` `enemies`, `battle/enemy_animations.json`
    `animations`, `battle/equipment.json` `items`, `battle/formations.json`
    `formations` and `boss_formations`;
  - `dialogue/trees.json` `trees` and `trees.*.entries` (a new entry may be
    written as `{"lines": [...]}`), `dialogue/portraits.json` `portraits`;
  - `maps/<id>_<symbol>.json` `npcs`, `treasure_chests`, `warps`,
    `interaction_areas`, `custom_triggers`;
  - `shops.json` `inventories`, `inns`, `counters`; `sprites/*.json` `sheets`;
    `presentation/panels.json` `panels`.

  Counts the game derives from a table (`count`, `formation_count`,
  `entry_count`, ...) are kept in step for you; a patch never writes them.
- **Deleting records (`"$delete"`)**: a list of keys on the table's patch
  (`{"formations": {"$delete": [504]}}`) removes those records in the same
  tables. Positional tables (`trees.*.entries`, `npcs`, `treasure_chests`,
  `warps`) add records only at the next position and delete only from the end,
  so surviving records keep their indices.
- **2D tile/cell grids** (`collision.rows`, `vehicle_battle.rows`,
  `layout_variants.*.collision.rows`, `layout_variants.*.vehicle_battle.rows`,
  and `battle/formations.json` `position_grids.*.cells`) accept a sparse cell
  patch `{"cells": [[row, col, value], ...]}`, validating bounds, value ranges
  and duplicate targets fail-closed.
- **Two mods writing the same field or replacing the same asset** must say
  which wins: the later one `requires` or `load_after`s the earlier (or the
  earlier one `load_before`s it). Without that, the game refuses the pair,
  naming both mods and the place, rather than letting the load order pick
  silently; it refuses a mod that deletes a record an unrelated mod edits the
  same way.

| To change | Pack file | Keyed arrays / sparse grids | Published JSON Schema |
| --- | --- | --- | --- |
| Mod manifest | `mod.json` | — | [`mod.schema.json`](schemas/mod.schema.json) |
| Dialogue and text windows | `dialogue/trees.json`, `dialogue/portraits.json`, `dialogue/window.json` | `trees` → `tree`, `entries` → `id`, `talk_options.entries` → `flag`, `system_messages.messages` → `id`, `portraits` → `id`, `windows` / `menu_windows` → `index` | [`trees.schema.json`](schemas/patches/dialogue/trees.schema.json) |
| Enemies: HP, stats, resistances, AI, rewards | `battle/enemies.json`, `battle/enemy_animations.json` | `enemies` → `id`, `animations` → `enemy_id` | [`enemies.schema.json`](schemas/patches/battle/enemies.schema.json) |
| Battle formations and map encounters | `battle/formations.json` | `formations` → `id`, `boss_formations` → `event_battle_index`, `inline_formations` → `label`, `*.enemies` → `slot`, `encounter_groups.groups` → `group`, `map_bindings` → `map_id`, `position_grids` → `name` (`cells` sparse grid) | [`formations.schema.json`](schemas/patches/battle/formations.schema.json) |
| Items and equipment | `battle/equipment.json` | `items` → `id`, `types` → `name` | [`equipment.schema.json`](schemas/patches/battle/equipment.schema.json) |
| Party members | `battle/characters.json` | `characters` → `character_id` | [`characters.schema.json`](schemas/patches/battle/characters.schema.json) |
| Techniques, skills, enemy skills, combos | `battle/abilities.json` | `techniques`, `skills`, `enemy_skills`, `item_effects`, `combos` → `id` | [`abilities.schema.json`](schemas/patches/battle/abilities.schema.json) |
| Level-up tables | `battle/levels.json` | `characters` → `character_id`, `levels` → `level` | [`levels.schema.json`](schemas/patches/battle/levels.schema.json) |
| Shops and inns | `shops.json` | `inventories` → `index`, `inns` → `index`, `counters` → `id`, `portraits` → `png` | [`shops.schema.json`](schemas/patches/shops.schema.json) |
| Maps: collision, warps, NPCs, treasures, updates | `maps/<id>_<symbol>.json` (art: `.png`, `_over.png`) | `npcs`, `warps`, `treasure_chests`, `interaction_areas`, `map_updates`, `patch_tiles.tiles` → `index`; `layout_variants` → `png`; `overworld_patches` → `event_flag`; `collision.rows` & `vehicle_battle.rows` sparse cell grids | [`map.schema.json`](schemas/patches/map.schema.json) |
| Travel, title, ship menu, panels | `travel.json`, `title/sound_test.json`, `title/palette_cycle.json`, `ship_menu/ship_menu.json`, `presentation/panels.json` | `towns` → `town_flag`, `dungeons` → `index`, `world_maps` → `name`, `tracks` → `index`, `frames` → frame number, `windows` / `place_windows` → `id`, `panels` → `id` | [`travel.schema.json`](schemas/patches/travel.schema.json), [`sound_test.schema.json`](schemas/patches/title/sound_test.schema.json), [`palette_cycle.schema.json`](schemas/patches/title/palette_cycle.schema.json), [`ship_menu.schema.json`](schemas/patches/ship_menu/ship_menu.schema.json), [`panels.schema.json`](schemas/patches/presentation/panels.schema.json) |
| New-game starting state | `game_start.json` | sparse field edits | [`game_start.schema.json`](schemas/patches/game_start.schema.json) |
| Sprites, battle art & sound | `sprites/`, `battle/art/`, `sound/` | `sheets` → `id`, `backgrounds` / `frames` → `index`, `tiles` → `vram_tile`, music/sfx `records` → `id` (`tracks` → `track_id`, `voices` → `index`), plus original assets in `assets/` | [`sprite.schema.json`](schemas/patches/sprite.schema.json), [`sound/`](schemas/patches/sound/) |
| Declarative rules, hooks, scripts & WASM providers | `rules/*.json` | `formulas`, `rule_tables`, `hooks`, `providers`, `wasm_providers`, `scripts` → string slot/key maps | [`rules.schema.json`](schemas/patches/rules.schema.json) |
| Presentation-only UI themes & audio cues | `themes/*.json`, `audio_cues/*.json` | `colors`, `spacing`, `borders`, `fonts`, `cues` → string token/cue maps (preserve underlying save scope) | [`themes.schema.json`](schemas/patches/themes.schema.json), [`audio_cues.schema.json`](schemas/patches/audio_cues.schema.json) |

## Example 1: change an enemy's stats

The first random battle of the game, in the Academy basement, is two Zoran
Bults (enemy `10`, formation `$8A`) with 25 HP each. Scaffold a mod folder with
`psiv-pack mod init` and create `patches/battle/enemies.json` inside it:

```json patches/battle/enemies.json
{
  "enemies": {
    "10": {
      "hp": 99
    }
  }
}
```

Validate the mod against your base pack and launch the game (example paths below
use Linux's `~/.local/share/PSIV`; substitute your platform's
[user data folder](PLAYING.md#where-your-pack-and-saves-live) on Windows or
macOS):

```bash
./psiv-pack mod init ~/.local/share/PSIV/mods/tough-zoran --id tough-zoran --name "Tough Zoran"
# ... write ~/.local/share/PSIV/mods/tough-zoran/patches/battle/enemies.json ...
./psiv-pack mod check ~/.local/share/PSIV/runtime-pack ~/.local/share/PSIV/mods/tough-zoran
./psiv
```

Any enabled mod inside your `mods/` folder loads automatically on launch, or you
can test a single folder anywhere on disk with
`PSIV_MODS=/path/to/tough-zoran ./psiv`. Leave `PSIV_SAVE_DIR` unset so
automatic per-mod save isolation keeps your vanilla saves untouched.

## Example 2: change a line of dialogue

Hahn's first line when he finds the professor in the BioPlant is tree `34`,
entry `0` in `dialogue/trees.json`. Dialogue patches support two shorthands
that update `segments`, `pages`, and `text` in lockstep automatically:

- **`"replace": [["old", "new"], ...]`** — replaces matching text while keeping
  every portrait, newline, and control code intact:

```json patches/dialogue/trees.json
{
  "trees": {
    "34": {
      "entries": {
        "0": {
          "replace": [
            ["Thank goodness you're safe!", "Glad to see you in one piece!"]
          ]
        }
      }
    }
  }
}
```

- **`"lines": ["Line 1", "Line 2"]`** (or nested pages `[["Page 1 L1", "L2"], ["Page 2"]]`) —
  replaces the entry's text cleanly (keeping any leading portrait unless
  `"keep_portrait": false`).

The same shorthands edit the party's "nothing here" lines
(`system_messages.messages`, keyed by character slot). `"replace"` and
`"lines"` cannot both edit the same entry, and an empty
search string in `"replace"` or an empty page (`[]`) in `"lines"` fails closed.
Dialogue is checked for lines that fit the window (at most 32 characters, two
lines a window) and characters present in `dialogue/font.json`.

## Example 3: edit a map's collision grid

To change individual 16×16 collision cells in `maps/010_Piata.json` without
embedding the retail 64×64 grid, write a sparse cell patch in
`patches/maps/010_Piata.json`:

```json patches/maps/010_Piata.json
{
  "collision": {
    "rows": {
      "cells": [
        [1, 1, 8]
      ]
    }
  }
}
```

Each entry is `[row, col, value]`, where `row` is `y` (`0..height_cells`), `col` is `x` (`0..width_cells`), and
`value` is a 4-bit retail collision code (`0` normal walkable, `1` map change,
`2` recovery, `8` solid wall, `9` water, `10` sand, `11` ice, `12` shop).
Out-of-bounds coordinates, invalid codes (`> 15`), duplicate `(row, col)`
targets, and unknown fields are rejected fail-closed.

## Example 4: add new records (`"$add"`)

To add a record to a table that accepts additions (listed under
[What each file holds](#what-each-file-holds-and-its-patch-key)), put it under
`"$add"` in the table's patch, keyed by its new key. For example,
`patches/battle/formations.json` can add formation `504` (two Zoran Bults)
without copying the retail formation list or writing `formation_count`:

```json patches/battle/formations.json
{
  "formations": {
    "$add": {
      "504": {
        "ambush_chance": 0,
        "run_chance": 0,
        "can_run": true,
        "drop_rate": 0,
        "drop_item": null,
        "count": 2,
        "count_matches_entries": true,
        "enemies": [
          { "slot": 1, "enemy_id": 10, "position": 14 },
          { "slot": 2, "enemy_id": 10, "position": 26 }
        ]
      }
    }
  }
}
```

The new record is written whole, as the pack stores it (its `enemies` list
carries each `slot`). Additive rules across mods and `psiv-pack mod diff`:

- **Fail-closed edits vs. additions:** editing a nonexistent ID (e.g.
  `{"504": {"run_chance": 8}}`) still fails closed; only `"$add"` creates a new
  record, and every added record must satisfy the full schema and all
  cross-references (existing enemy/item/dialogue/sprite/map IDs and in-bounds
  map coordinates).
- **Deterministic multi-mod ordering and conflicts:** added records follow the
  base records in mod load order. Positional tables (`trees.*.entries`, `npcs`,
  `treasure_chests`, `warps`) take only the next position. A later mod may edit
  a record an earlier mod added with the normal `"<id>": {...}` syntax, while
  adding an ID that already exists in the base pack or that another active mod
  added fails closed naming the mod, file, and conflicting ID.
- **Automatic counts & diff round-trip:** `formation_count` and dialogue
  `entry_count` follow the records, and `psiv-pack mod diff` exports added
  records whole under `"$add"`, so exported mods stay shareable and
  composable.

## Custom scenes (`scenes/*.script` and `scenes/*.json`)

Mods can add or override event scenes by placing human-readable `.script` files
(or serialized `DataSceneProgram` JSON files) under `scenes/`. Each `.script`
starts with `scene <event_id>` (plus optional `name` and `target_map`), supports
labels (`@done:`), `if flag(<bank>:<id>) { ... }` blocks, and event ops:

```script
scene 0x0010
name "Sandbox Opening"
target_map 16

if flag(event:0x10) {
  goto @done
}
dialogue entry:0 standard
set_flag event:0x10
@done:
end
```

`psiv-pack mod check` compiles all `.script` scenes, checks jump labels, and
verifies referenced `target_map` IDs against the overlaid pack.

### Mod-namespaced persistent save state (`slot_N.mod_state.json`)

Story mods can persist unlimited named boolean flags and signed 64-bit integer
counters keyed by `<mod_id>:<name>` without colliding across mods or touching
retail `.sram` bytes:

- **Scene script ops:** `set_mod_flag <mod_id>:<name> [true|false]`,
  `clear_mod_flag <mod_id>:<name>`, `set_mod_var <mod_id>:<name> <i64>`,
  `add_mod_var <mod_id>:<name> <i64>` (saturating), and conditions
  `if [not] mod_flag(<mod_id>:<name>) { ... }` /
  `if [not] mod_var(<mod_id>:<name> <==|!=|<|<=|>|>= > <i64>) { ... }` (plus
  explicit `branch_mod_flag` / `branch_mod_var`).
- **Map `custom_triggers`:** supports `require_mod_flag`, `forbid_mod_flag`,
  and `set_mod_flag` (`once: true` persists across saves when `set_mod_flag`
  is set).
- **Atomic per-slot sidecar:** when any mod flag is set or counter is nonzero,
  `SAVE` writes `slot_N.mod_state.json` atomically beside `slot_N.sram`
  ([`docs/schemas/mod_state.schema.json`](schemas/mod_state.schema.json));
  `CONTINUE` validates and restores it fail-closed; `ERASE` (or saving empty
  mod state) removes it. Vanilla and untouched saves write no sidecar and keep
  `.sram` bytes unchanged.

## Custom audio (`assets/audio/bgm/` and `assets/audio/sfx/`)

Place original `.ogg` or `.wav` tracks under `assets/audio/bgm/` or
`assets/audio/sfx/`, named either by the retail track symbol (e.g. `Title.ogg`,
`Motavia_Town.wav`) or hex ID (`0x81.ogg`, `0xA0.wav`). Higher-priority active
mods override earlier mods regardless of `.ogg`/`.wav` extension, and the
player can switch between **Mod Then Chip** and **Chip Only** in the `F1` Audio
tab.

## Declarative rules, hooks, and WASM providers (`rules/*.json`)

Mods can customize battle math, victory rewards, event hooks, and cooperative
scripts without recompiling Rust by placing strictly typed documents under
`patches/rules/*.json` (or `rules/*.json` in a sandbox/total-conversion root),
validated against [`rules.schema.json`](schemas/patches/rules.schema.json).
Base retail packs cannot ship executable rules, and unmodified runs bypass rule
hooks with zero retail math or RNG drift.

- **Capabilities (`mod.json` `capabilities`):** required per operation —
  read-only hooks that emit no commands and do not override or cancel run
  without declared capabilities; battle `formulas`, `rule_tables`, declarative
  battle `providers`, and battle-overriding/cancelling hooks require
  `sim.battle`; field/meseta commands require `sim.world`; writing own
  `<mod_id>:` mod flags/variables requires `sim.state`; cooperative `scripts`
  (and script spawn/signal commands) require `sim.script`; sandboxed
  `wasm_providers` require **both** `sim.battle` and `wasm_battle`.
- **`formulas` & `rule_tables` (`kit-expr`):** typed integer and Boolean
  expressions for `battle.physical_damage`, `battle.tech_damage`,
  `battle.healing`, `battle.hit_chance`, `battle.escape_chance` (returns
  `Bool`), `battle.victory_exp`, and `battle.victory_meseta`, plus prioritized
  rule tables (`battle.damage_modifiers`, `battle.reward_bonus`).
- **`hooks`, `providers`, & `scripts` (`kit-runtime` / `kit-script`):** 5-phase
  hooks (`observe`, `before`, `replace`, `after`, `register`) on
  `battle.start`, `battle.damage`, `battle.victory`, `field.map_enter`, and
  `field.tick` (`replace` is accepted only on `battle.damage`; `register` runs
  at session initialization/reset); replaceable declarative providers
  (`battle.damage`, `battle.rewards`, `battle.ai`); and bounded cooperative mod
  scripts.
- **`wasm_providers` (`kit-wasm`):** sandboxed `.wasm` modules owned by the
  pack (up to 2 MiB) bound to `battle.damage` or `battle.rewards` with exported
  ABI `(i32, i32, i32, i32) -> i32`, deterministic per-call fuel limits
  (`1..=200_000`, default `50_000`), and mount-time ABI verification via
  `psiv-pack mod validate` / `psiv-bevy mods validate`.

## Presentation-only themes, audio cues, and shaders

Presentation-only overlays preserve the underlying pack's save scope — over a
retail base root with no data/rule/scene mods active, they share vanilla saves
(`saves/slot_1..3.sram`); sandbox and total-conversion roots still isolate
saves:

- **UI themes (`patches/themes/*.json`):** accepts and validates named
  `#RRGGBB` / `#RRGGBBAA` `colors`, logical-pixel `spacing` and `borders`, and
  `fonts` ([`themes.schema.json`](schemas/patches/themes.schema.json)). The
  Bevy corner HUD currently consumes six color tokens (`hud.bg`, `hud.border`,
  `hud.accent`, `hud.text`, `hud.paused.text`, `hud.paused.border`); `spacing`,
  `borders`, and `fonts` are validated at mount time and reserved for future
  HUD styling consumers.
- **Audio cues (`patches/audio_cues/*.json`):** logical cue-to-asset bindings
  across the five buses (`music`, `sfx`, `voice`, `ambient`, `ui`)
  ([`audio_cues.schema.json`](schemas/patches/audio_cues.schema.json)).
- **Custom WGSL shaders (`assets/shaders/`):** optional fragment overrides for
  `shaders/post.crt.wgsl` (`post.crt`) and `shaders/battle.overlay.wgsl`
  (`battle.overlay`), size-capped at 64 KiB, interface-checked by
  `psiv-pack mod validate` and Naga-validated by `psiv-bevy` /
  `psiv-bevy mods validate` with safe built-in fallback on shader errors.

## Replacing map and sprite art

Place replacement PNGs under `assets/` at the same pack-relative path (for
example `assets/maps/010_Piata.png`, `assets/maps/010_Piata_over.png`, or
`assets/sprites/<sheet>.png`):

- **Baked RGB/RGBA PNGs (easiest):** Ordinary RGB or RGBA PNGs work everywhere,
  including on live-palette maps such as `010_Piata.png`. When a mod replaces a
  map `.png` without also supplying its `_indices.png`, the loader drops the
  base pack's `_indices.png` redirect so the renderer draws your PNG directly.
  Baked PNGs keep their exact colors and do not shift during cartridge palette
  cycles, flashes, or fades.
- **Live-palette indexed PNGs (full CRAM effects):** To keep cartridge palette
  animations, flashes, and fades active on a modded map or sprite, save an 8-bit
  indexed PNG (PNG color type 3) whose palette indices match the cartridge's
  CRAM slots (0–31 for map lines 0–1; 0–15 for a sprite sheet's CRAM line). On
  maps that ship a `<name>_indices.png` file, you can either supply an indexed
  `assets/maps/<name>.png` (which is rewritten to indices at load) or supply
  `assets/maps/<name>_indices.png` explicitly (where each pixel's red channel
  holds the CRAM slot 0–31 and alpha holds transparency).
- **Choosing per picture (`palette`):** a map patch can say how each of its
  pictures draws: `{"palette": {"maps/010_Piata_over.png": "baked"}}` in
  `patches/maps/010_Piata.json` drops the live-palette redirect, and `"live"`
  adds it back. `"live"` needs an `_indices.png` at least as new as the art:
  a mod that replaces the art but not its index image is refused there, since
  the old index image would draw the old pixels.

- **Brand-new non-table JSONs under `assets/` only:** `.json` files placed
  under `assets/` cannot shadow an existing base-pack file or use a pack-table
  path (such as `battle/*.json` or `maps/*.json`; table edits belong under
  `patches/`). Only brand-new non-table `.json` files are accepted in `assets/`
  (which `psiv-pack mod diff` can also export), and other mods cannot patch
  them.

## When an edit does not fit

The loader refuses any mod that violates the schema and names **the mod, the
file, and the place** — in `psiv-pack mod check`, in the game log, and on
an in-game startup error screen. Its actions:

- **Disable `<mod>` & Retry** turns the named mod off in `settings.json` and
  starts again;
- **Apply Suggested Order & Retry**, when the load order breaks a mod's
  `requires`, `load_after` or `load_before` and another order satisfies them
  all, saves that order and starts again;
- **Retry** starts again after you fix the files;
- **Launch Unmodified** runs this session without mods, leaving
  `settings.json` as it was.

The first two are offered only for mods in `mods/`, and only while
`settings.json` can be written. For example, setting `"hp": 70000` (HP is a 16-bit
`u16`, at most 65535) fails with:

```text
mod `tough-zoran` (patches/battle/enemies.json): error: [tough-zoran] OutOfRange at `/enemies/10/hp`
```

## Edit-a-copy workflow (`psiv-pack mod diff`) and shareability

If you prefer editing a full copy of `runtime-pack/` directly, keep your base
pack clean and export your changes with `psiv-pack mod diff`:

```bash
cp -rL runtime-pack my-edited-pack
# ... edit files inside my-edited-pack ...
psiv-pack mod diff runtime-pack my-edited-pack mods/my-mod --id my-mod --name "My Mod"
psiv-pack mod check runtime-pack mods/my-mod
```

### Shareable delta mods (default, strict)

By default, `psiv-pack mod diff` fails closed so exported mods never leak
cartridge-derived base data:

- **Allowed by default:** sparse ID-keyed table edits, new records in tables
  that accept additions (exported under `"$add"`), sparse cell-level grid edits (`collision.rows`,
  `vehicle_battle.rows`, `layout_variants.*.collision.rows`,
  `position_grids.*.cells`), dialogue text edits (exported as `replace` /
  `lines` shorthands), scalar/object field edits, and **brand-new** asset files
  whose path does not exist in `runtime-pack/`.
- **Refused by default:**
  1. **Whole unkeyed base JSON arrays** (such as editing `events` or
     `map_effects`, or resizing a 2D grid) — copying the array embeds retail
     table rows into `patches/`.
  2. **Modified binary assets at existing base-pack paths** (such as editing
     `maps/010_Piata.png` or a base sound file inside `my-edited-pack`) —
     `mod diff` cannot tell whether a modified base file is original hand-drawn
     art or recolored cartridge pixels.

A **new map** in the edited copy (a `maps/<id>_<symbol>.json` the base pack
does not have) is exported whole under `patches/maps/`, as a mod writes it.
Leave out what the pack builder records about the cartridge (`id_hex`
wherever it appears, and `record_offset`) or the export is refused;
`format_version` is the pack's and is left out for you.

When an edit is refused, `psiv-pack mod diff` exits with an error naming the
offending file and field without touching the output folder.

### Private local edits and original replacement art (`--allow-derived`)

Pass `--allow-derived` to `psiv-pack mod diff` only when:

- you are exporting a **private-only local mod** (for example, edits to unkeyed
  base arrays or touched-up base sprites) that you will **not** redistribute; or
- you are explicitly attesting that every replaced binary asset at a base path
  is **your own original work** containing no cartridge pixels or audio.

If you draw original replacement PNGs or audio directly (as in
[Replacing map and sprite art](#replacing-map-and-sprite-art)), place them
straight into `mods/<your-mod>/assets/`. `psiv-pack mod check` accepts those
mods and prints an advisory note reminding you to share only original work (and
warns if any file in `assets/` is byte-for-byte identical to the base pack).

Only share mods containing **sparse deltas and original assets** in
[Discussions, "Show and tell"](https://github.com/TusanHomichi/PSIV/discussions/categories/show-and-tell).
Never distribute base pack files or edits derived from cartridge art, audio, or
whole retail tables.

## Testing in a source checkout

In a repository checkout (see [build, run and verify](DEVELOPMENT.md)), you can
run `psiv-pack` through Cargo and launch the desktop client against a checkout-local
pack with explicit mod overlays and `--dev` hot reload (`F5` reload, `F6` auto-reload):

```bash
cargo run --release --manifest-path rust/Cargo.toml -p psiv-pack -- mod check runtime-pack mods/tough-zoran
PSIV_MODS="$PWD/mods/tough-zoran" \
  cargo run --manifest-path bevy/Cargo.toml --bin psiv-bevy -- --pack "$PWD/runtime-pack" --dev
```

Leaving `PSIV_SAVE_DIR` unset keeps automatic per-mod save isolation active;
set `PSIV_SAVE_DIR` to a scratch directory if you want a disposable save folder
for automated runs.

## Where the game looks for the pack

In this order:

1. the directory `PSIV_RUNTIME_PACK` names;
2. for an installed game (an exported build), `runtime-pack/` in its
   [user data folder](PLAYING.md#where-your-pack-and-saves-live);
3. for a source checkout, `runtime-pack/` at the repository root.

When that directory holds no pack the game can load, it shows a setup screen
that asks for the ROM and builds the pack there
([`pack_setup.rs`](../rust/psiv-shell/src/pack_setup.rs)).
