# ROM extraction reference

[Project overview](../README.md) · [Documentation index](README.md)

`psiv-pack` ([`rust/psiv-pack`](../rust/psiv-pack/)) is the sole runtime
pack builder, used by both repository tools and release downloads. The Python
research tools retain independent ROM inspection, table extraction, art export,
sound extraction and census commands. Commands below run from the repository
root. Runtime extraction and installation contracts run in the Rust suite
([build, run and verify](DEVELOPMENT.md#run-checks)).

## Supported ROM

The extractor accepts only the verified US retail image with SHA-256:

`511f35cc11f88316f8b8940e28ab298bd75a4da193672a80172884d6eb913b6a`

The ROM is **not included** and should never be committed to this project.

## What it extracts now

- Mega Drive / Genesis ROM metadata and checksum
- 11 initial character records
- 160 inventory/equipment records
- 153 enemy records
- 112 enemy-skill records, with enemy AI ability IDs resolved to stable symbols
- all 937 character level-progression records through level 99
- 40 techniques
- 54 skills
- 15 combo-effect records
- 3 vehicle records
- 504 battle formations plus 27 boss formations, Kosinski-decompressed from the retail blobs
- 68 encounter formation-index groups (32 candidate formations each)
- 49 shop inventories plus the shop-location table binding each shop to a map position (inns hold a separate index space)
- 68 Nemesis-compressed art blobs (10,434 tiles): all 36 dialogue portraits, 20 battle backgrounds, fonts, title art — decoded and verifiable, with a `python -m psiv_tools art` command rendering them to PNG sheets locally
- Mega Drive CRAM palettes: the init/title palettes plus the 31-entry battle-background palette table, with the original 3-bit levels preserved next to widened RGB
- 10 localized name tables decoded straight from the cartridge (153 enemies, 112 enemy skills, 160 items twice in two fonts, 40 techniques, 54 skills, 54 places, 14 combos, 11 characters, 8 professions), attached to their records as `display_name` alongside the disassembly `symbol`
- all 43 Kosinski-compressed dialogue trees: 2,736 entries with control codes fully identified and preserved (zero unknown bytes across the corpus)
- all 417 map records (361 real, 56 null): tilesets, sprites, dimensions, warps, NPC objects, treasure chests, tile animations, dialogue-tree binding, interaction areas, events, palettes, and per-map flags, walked with the loader's own grammar
- per-map encounter binding: the 416-byte map→group table plus the two Kosinski position grids for the overworlds, cross-validated against the 68 encounter groups
- map layouts and collision: 32×32-pixel chunks, per-plane layouts, and the 4-bit-per-cell collision grid, proven by rendering Piata/PiataItemShop/IslandCave and cross-checking warp doorways against collision type 1
- 35 Enigma-compressed plane mappings (35,436 cells): 20 battle backgrounds, the title screen, the Sega logo and the four title portraits, composed against their art and palettes into finished PNGs by `python -m psiv_tools planes`
- a runtime pack (`psiv-pack`, gitignored output): all 361 maps — every interior plus both overworld planets — as lean per-map JSON + composed PNG + a priority-overlay PNG for the Rust runtime — collision grids, warp trigger rects transcribed from the 15 `XYRangeJmpTbl` routines (retail uses 9), NPCs, treasure, and a census of what the data actually contains vs what the code permits
- field sprites (pack format 1): all 11 party sheets and 183 deduplicated NPC sheets with animation sequences transcribed from the cartridge's own `SprMapsPtrs_*`/`FieldObj_Animate` tables — per-frame tick durations, H-flip mirrors, per-object CRAM-line palettes proven from the `$13(a4)` byte, and the 91 invisible trigger objects classified with reasons instead of drawn
- exact ROM offsets and raw bytes for every extracted record
- signature checks tying the implementation to known bytes in this exact retail build
- an exact-mirror check for the duplicated 20,614-byte character level-table block

The item and enemy `symbol` fields are stable identifiers transcribed from the public disassembly constants. Records also carry `display_name`, decoded from the cartridge's localized name tables; symbols remain alongside them because they disambiguate duplicate display names.

## Run it

From the project directory, with Python 3.10+:

```bash
python -m psiv_tools inspect "/path/to/Phantasy Star IV (USA).md"
python -m psiv_tools extract "/path/to/Phantasy Star IV (USA).md" generated
```

`extract` writes only the JSON tables; [`regenerate`](#research-outputs)
writes every research output at once:

```text
generated/
├── metadata.json                (the ROM's identity and hashes)
├── layout_validation.json
├── tables.json
├── characters.json
├── items.json
├── enemies.json
├── enemy_skills.json
├── progression.json
├── techniques.json
├── skills.json
├── combos.json
├── vehicles.json
├── formations.json
├── formation_indexes.json
├── shops.json
├── graphics.json
├── names.json
├── dialogue.json
├── maps.json
├── encounters.json
├── planes.json
├── gfx/                         (art sheets, PNG)
├── planes/                      (composed plane screens, PNG)
└── battle_art/                  (enemies/ and characters/, PNG)
```

## Research outputs

The research outputs come from four producers: `extract` (the JSON tables),
`art` (`gfx/`), `planes` (`planes/`) and `battle-art` (`battle_art/`). One
command runs all of them, in that order, into one directory:

```bash
python3 -m psiv_tools regenerate "/path/to/Phantasy Star IV (USA).md" generated
```

It prints each step's duration. The directory is a research aid, written on
request and ignored by Git: no runtime, oracle or test code reads it, and a
worktree neither builds nor links it (`tools/local_inputs.py`). The oracle
tools and the tests read the runtime pack `psiv-pack` writes instead: the
battle tables under `battle/` (formations, encounter groups and map bindings,
enemies, abilities, characters, levels), the map registry `manifest.json`, and
the dialogue trees `dialogue/trees.json`.

## Proven retail-layout tables

| Table | ROM offset | Record size | Count |
|---|---:|---:|---:|
| Enemy data | `0x2816BC` | 48 | 153 |
| Enemy skills | `0x28336C` | 8 | 112 |
| Character level pointer table | `0x004074` | 6 | 11 |
| Primary character level records | `0x2856B0` | 22 | 937 total |
| Combos | `0x285424` | 8 | 15 |
| Vehicles | `0x2855E2` | 26 | 3 |
| Initial character stats | `0x2A8ACA` | 66 | 11 |
| Inventory/equipment | `0x2A8E28` | 22 | 160 |
| Techniques | `0x2A9BE8` | 8 | 40 |
| Skills | `0x2A9D28` | 8 | 54 |
| Shop inventories | `0x0681A4` | variable, `$FF`-terminated | 49 |
| Shop locations | `0x068394` | 8 | 68 entries incl. 18 inns |
| Map pointer table (`FieldMapPtrs`) | `0x100000` | 4 | 417 |
| Map→encounter-group table | `0x008050` | 1 | 416 (sic — see the source notes) |

The 937 level records are split across 11 per-character tables. Their start addresses and starting levels are read from the pointer table at `0x004074`; the extractor does not hard-code each individual table address.

### Kosinski-compressed blobs

These are variable-length compressed streams, not fixed-size record tables. Ranges are end-exclusive.

| Blob | ROM range | Compressed | Decompressed | Records |
|---|---|---:|---:|---:|
| `Battle_FormationIndexes` | `0x2836EC..0x283E67` | 1,915 | 4,352 | 68 groups |
| `Battle_FormationData1` | `0x283E6C..0x2842AE` | 1,090 | 1,708 | 128 |
| `Battle_FormationData2` | `0x2842BC..0x284713` | 1,111 | 1,716 | 128 |
| `Battle_FormationData3` | `0x28471C..0x284B7E` | 1,122 | 1,678 | 128 |
| `Battle_FormationData4` | `0x284B8C..0x284F7C` | 1,008 | 1,540 | 120 |
| `Battle_BossFormationData` | `0x284F7C..0x285012` | 150 | 300 | 27 |
| `DialogueTree1..43` | `0x1DF600..0x1FE655` | 43 blobs | — | 2,736 entries |

### Weird-but-useful duplicated level data

The primary level-table block occupies `0x2856B0..0x28A735` (20,614 bytes). The ROM contains a byte-for-byte identical mirror beginning at `0x2A3A42`, ending at `0x2A8AC7`, immediately before the initial character data. The extractor verifies this equality and reports it in `progression.json`.

## Graphics

`rust/psiv-pack/src/decode/nemesis.rs` transcribes the game's own `NemDecomp` routine, the same way Kosinski decompression was transcribed. Its three load-bearing quirks are documented in `docs/source-notes/formats.md`; the short version is that output length comes from the header alone, the routine reads one lookahead byte it may never use (so consumed length is exact-or-plus-one), and XOR mode accumulates over the whole blob.

Located art: 12 named singletons (fonts, title/Sega art, window tiles), all 36 dialogue portraits via the pointer table at `0x06A4B0`, and 20 distinct battle backgrounds via the 32-entry table at `0x006ED4` — 68 blobs, 10,434 tiles. Battle backgrounds carry an internal length oracle: each art blob's Enigma plane mapping is stored immediately after it, so the compressed length is derivable from the cartridge alone. Portraits are 36 row-major tiles (48×48). Battle palettes are proven to occupy CRAM line 0 indices 1–13 with index 0 forced black.

`psiv-pack` emits only metadata (offsets, sizes, tile counts, sha256s, palette values) into committed JSON — decoded pixels go into the local generated pack's PNGs.

Art composes through `rust/psiv-pack/src/decode/enigma.rs` (transcribed from the game's own `EniDecomp`, which implements a reduced Enigma — V/H flips only) and `rust/psiv-pack/src/gfx.rs` (`compose`), which pair art + mapping + palette into finished screens. Art without a proven palette still renders against a grayscale index ramp rather than a guessed line.

## Map layouts and collision

Reproduce the layout and collision checks with the local US retail ROM in place
(see [local prerequisites](DEVELOPMENT.md#prepare-the-local-pack)):

```bash
cargo test --manifest-path rust/Cargo.toml -p psiv-pack --lib maps::layouts::
```

The former hand-selected layout PNG directory is retired; these checks render
in memory and need no saved map images. Existing local images are not inputs.

Per-map `MapUpdateJmpTbl` lists now ship as ordered `map_updates` programs,
with extracted CRAM tables/sine inputs, a 64-word palette shadow and additive
index-image sidecars. `manifest.map_updates` accounts for all 64 entries and
361 real maps; three entries explicitly name missing runtime buffers.
Original map images and all pre-existing map fields remain unchanged.
See [the census and frame contract](field/MAP_UPDATES.md) for retail citations,
supported classes, negative controls and full-pack comparison evidence.

Field maps are built from 32×32-pixel chunks: 16 Mega Drive pattern-name words each, Kosinski-compressed and loaded back to back into `Chunk_Table`. Each plane's layout is one byte per chunk, also Kosinski, and the map record says which plane the collision reader uses. Bit 14 of a chunk word — the bit that would be the high palette-select bit — is a collision flag the game masks off before the VDP sees it (so field tiles can only use CRAM lines 0–1), and the four flags of a 2×2-tile cell spell out a 4-bit collision type per 16 pixels (0 normal, 1 map change, 2 recovery, 8 solid, 9 water, $A sand, $B ice, $C shop; 8–C block). Proven on Piata, PiataItemShop and IslandCave; `rust/psiv-pack/src/maps/layouts/retail_tests.rs` checks the composed town pixels against a pinned digest, all six doorways against collision type 1, and the shop-location table's counter position against a shop cell. The two overworlds use a paged format: uncompressed 1,024-byte pages of chunk ids streamed through a rolling 4KB window as the camera moves, 128×128 chunks per plane, wrapping at 4,096 px on both axes — the planet is a globe. Nine page-copy hooks rewrite layout cells from event flags (spaceports appearing, the Bio Plant sealing); the pack emits those as `layout_patches`. Priority tiles (bit 15, which survives the collision-bit mask) draw above sprites on hardware; every map with priority tiles gets a transparent overlay PNG so the renderer reproduces that ordering.

Live scene writes use the same `patch_tiles` atlas as load-time effects;
`map_effects.scene_patch_chunks` in the manifest records each map's extracted
scene chunk ids. The [live-layout census](scenes/LIVE_LAYOUT_WRITES.md) owns
their runtime semantics and the [crash helper's retail decode](scenes/43_CrashLanding.md#live-layout-write-retail-correction-67)
records why its `$50..$5F` tiles belong to Raja Temple, not Dezolis.

## Battle formations

Formation records are variable length and concatenated with no index. The game finds record N by counting `$FF` terminators from the start of the decompressed block, and formation ids are global across the four blocks: block 1 holds `0x000..0x07F`, block 2 `0x080..0x0FF`, block 3 `0x100..0x17F`, block 4 `0x180..0x1F7`. Boss formations are a separate id space keyed by event battle index.

The decompressor is transcribed branch-for-branch from `KosDecomp` in the public disassembly rather than from a general description of the format, and it reports how many compressed bytes it consumed so every blob's length can be checked against the ROM map.

Two things worth knowing about the source data:

- The disassembly's inline range annotation for `Battle_FormationData4` stops at `0x284C3D`, which is only the end of its first annotated chunk. The stream actually runs to `0x284F7C`, where `Battle_BossFormationData` begins. The extractor verifies this by requiring the decompressor to consume exactly the documented range.
- Formation `0x177` (block 3 record `$77`) declares four enemies in byte 4 but lists three enemy/position pairs. The disassembly's uncompressed source carries the same bytes, so this is the ROM's own inconsistency. Records expose both the declared `enemy_count` and an `enemy_count_matches_entries` flag rather than silently trusting one of them.

## Credits pack contract

`presentation/credits.json` is the versioned input for `EndingCreditsAssets`
and the three credits stages. `psiv-data::EndingCreditsAssets::load` requires
it, checks its version and enclosing ROM identity, and rejects absent or
incompatible records with a pack rebuild message. Rebuild with the
[full pack command](DEVELOPMENT.md#prepare-the-local-pack); local-input cache
keys already include both Rust crates, so extractor changes produce a new pack.

The contract keeps packed 4bpp art (32 bytes per tile), complete VDP pattern
names (tile index, H/V flip, palette and priority), source addresses and
compressed byte consumption, VRAM/RAM destinations, initial palette uploads,
both command tables including `$FF` and their alignment byte, and every
referenced header/name ordinal including empty `$FF` records. Text stays in
its original charset: credit tile glyphs for headers and RunText2 glyphs for
names. The fade table holds eight rows of five CRAM words, destined for buffer
word 50. `$07A274` and `$07A2A0` remain in the existing scene palette contract.

The retail loader at `$079DD2..$079E50` passes additive tile bases in `d0`
to `EniDecomp` (`$041A90`), which saves that value in `a3` and adds it to
pattern names. `$0100` and `$2200` are not output lengths. All five streams
decode to 16×28 cells (448 words), with `$1DF3E0` decoded into two RAM
locations. The [ending scene](scenes/89_Ending.md#credits-renderer-079d0c)
records the addresses and stage bindings. Extraction proves the data contract;
it does not establish native drawing or visual parity.

Focused checks, through the [documented locks](DEVELOPMENT.md#heavy-run-lock):

```bash
python3 tools/heavy_lock.py run --class build -- cargo test --manifest-path rust/Cargo.toml -p psiv-pack --lib presentation::credits
python3 tools/heavy_lock.py run --class build -- cargo test --manifest-path rust/Cargo.toml -p psiv-data --lib
```

Retail tests require the verified ROM at the repository root. The independent
text encoding comparison additionally reads the local disassembly; it reports
a skip when that reference is absent. The independent bit interpreter compares
every Enigma pattern name, including attributes, against a separate MSB-first
reading. Synthetic negative controls reject missing records, malformed
terminators, wrong dimensions, destinations, palette words and unavailable tile
references without requiring any private input.

## Data-model choices

- All records preserve `rom_offset` and `raw_hex` provenance.
- Equipment stat bonuses are decoded as signed 8-bit values. This matters: Shadow Blade encodes negative Mental/Agility/Dexterity modifiers.
- Item effect bytes whose semantics are not uniformly safe across every item class remain conservatively named as parameters instead of being over-interpreted.
- Enemy ability IDs are preserved *and* resolved to enemy-skill symbols; raw numeric IDs remain alongside them.
- Item/enemy symbols come from the disassembly constants, while actual localized game text remains a separate extraction problem.
- Enemy ids are 0-based (`EnemyID_Helex = 0`) while item ids are 1-based (`ItemID_Dagger = 1`). Both conventions come from `ps4.constants.asm` and both are asserted in the tests; formation records use both, so the difference is load-bearing.
- Decompressed records carry their containing blob's ROM range and a SHA-256 of its compressed bytes, since a decompressed record has no ROM offset of its own.

## Tests

With the ROM fixture at the repository root (gitignored):

```bash
PYTHONPATH=. python -m unittest discover -s tests -v
```

The current suite covers ROM identity/checksum, known-layout signatures, dataset counts, representative character/ability/item/enemy records, signed equipment bonuses, level-table pointers, level 2 data, the full level-table mirror, and exact table boundaries.

The Kosinski decoder tests need no ROM: they run against hand-built streams covering literal runs, inline matches, full matches, extended counts, the extra-byte 0/1 distinction, the end marker, and the description-field reload boundary. The formation tests additionally round-trip every decompressed blob against the uncompressed `dc.b` sources in `reference/ps4disasm/battles/`, which is the acceptance criterion for the decoder.

`reference/` is a local, gitignored clone of the public disassembly. The two oracle-backed tests skip with an explicit message when it is missing; restore it with:

```bash
git clone --depth 1 https://github.com/alechenninger/ps4disasm reference/ps4disasm
```

## Why Python first?

The extractor stays in Python so it remains executable and testable as the
research bench. The native runtime consumes its output through the Rust/Godot
workspace below; porting fixed-width big-endian readers and structs into that
runtime is intentionally boring once the formats are proven.
