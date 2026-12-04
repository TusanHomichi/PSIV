//! Flag-gated map construction. `MapDataManager` entries run at load time;
//! overworld page-loader hooks are a distinct source path folded into the
//! native full-map build. Retail can replay those hooks on page streaming,
//! which this full-map representation does not yet model mid-map.
//!
//! [`evaluate`] is pure: record + flag state in, an [`EffectOutcome`] out.
//! The runtime applies the outcome while constructing the [`FieldMap`], so
//! a patched map is patched from its first tick and unpatched state never
//! exists to leak.

use std::collections::BTreeMap;

use psiv_core::{Flag, GameState};
use psiv_data::{EffectGate, MapRecord};

/// What a map's effect list does to this build, given the current flags.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct EffectOutcome {
    /// Volatile state loaded with the map, advanced only by RunMapUpdates.
    pub(crate) updates: crate::MapUpdateView,
    /// The palette buffers, loaded with the map ([`crate::cram`]).
    pub(crate) cram: crate::cram::Cram,
    /// Record object indices to despawn (build with `active = false`).
    pub despawns: Vec<usize>,
    /// Record object indices whose object id changes, with the new id.
    /// The engine applies the id; the renderer's sprite for the slot is a
    /// known gap until sprites are looked up by live id (logged, filed).
    pub rewrites: Vec<(usize, u16)>,
    /// Position words by record object index, X then Y, each only when a path
    /// wrote it: `MapDataMan_RanchOwner` puts the ranch owner where his scene
    /// left him.
    pub positions: BTreeMap<usize, (Option<u16>, Option<u16>)>,
    /// Dialogue-id overrides by record object index. The renderer must
    /// consult these before the record's own `dialogue_id`.
    pub dialogue_overrides: BTreeMap<usize, u16>,
    /// NPC sheets recoloured by active map-load palette copies.
    pub sprite_overrides: BTreeMap<usize, String>,
    /// Which layout variant replaces the base layout, as an index into
    /// `record.layout_variants` — from an active `layout_replace` whose
    /// source matches the variant's changed plane.
    pub variant: Option<usize>,
    /// Per-cell collision patches from active, collision-authoritative
    /// `layout_write`s or overworld page hooks, applied to the grid:
    /// `(x, y, collision_type)`.
    pub cell_patches: Vec<(u32, u32, u8)>,
    /// Raw collision-plane chunk replacements from active layout writes or
    /// overworld page hooks:
    /// `(chunk_x, chunk_y, chunk_id)`. Vehicle battle background selection
    /// reads this identity before collision decoding.
    pub chunk_patches: Vec<(u32, u32, u16)>,
    /// Patch tiles the renderer blits over the baked map PNG for active
    /// `layout_write`s and overworld page hooks: `(chunk_x, chunk_y,
    /// atlas_index)`. Emitted for picture-only writes too.
    pub patch_blits: Vec<(u32, u32, u32)>,
    /// Active `layout_write`s the pack has not yet resolved into cells —
    /// gameplay-affecting and *unapplied*. Must be surfaced, never silent.
    pub unresolved_layout_writes: usize,
    /// Entries the decoder could not decode. The map may be incompletely
    /// patched; surfaced for the log.
    pub undecoded_entries: usize,
    /// Writes skipped because their object index is past this map's object
    /// count — the census's defensive-code cases, skipped by design.
    pub out_of_range_objects: usize,
    /// Gates on banks this consumer does not recognise. A non-empty list is
    /// a schema drift and the map build should fail.
    pub unknown_banks: Vec<String>,
    /// Flags cleared by active `flag_clear` writes during the walk — the
    /// destination-load clears tape 18 measured (the Xanafalgue respawn's
    /// mechanism). Applied in walk order so later gates see them.
    pub flags_cleared: Vec<Flag>,
}

impl EffectOutcome {
    /// The palette and `$FFFFECF3`, the map-update counter the Le Roof
    /// colour cycle steps too ([`crate::cram`]).
    pub(crate) fn cram_and_cycle_index(&mut self) -> (&mut crate::cram::Cram, &mut u8) {
        (&mut self.cram, &mut self.updates.counters[1])
    }
}

fn gate_holds(gate: &EffectGate, game: &GameState, unknown: &mut Vec<String>) -> bool {
    let flag = match gate.bank.as_str() {
        "event_flags" => Flag::event(gate.flag),
        // The $F140 door: the corrected flag model identifies it as the
        // TEMP bank (docs/source-notes/disassembly-discrepancies.md, FLAG MODEL FINAL). The pack's historical
        // label was "chest_flags" (the clone's fiction); the renamed
        // emission says "temp_flags". Both accepted so either side can
        // deploy first; mapping either to Flag::chest would read $F120 —
        // the silent-wrong-bank class apply_map_load was caught with.
        "chest_flags" | "temp_flags" => Flag::temp(gate.flag),
        other => {
            unknown.push(other.to_owned());
            return false;
        }
    };
    match gate.required.as_str() {
        "set" => game.is_set(flag),
        "clear" => game.is_clear(flag),
        other => {
            unknown.push(format!("required={other}"));
            false
        }
    }
}

/// A pack ROM source, `"0x1C8F7A"`, as a number.
pub(crate) fn parse_rom_source(text: &str) -> Option<u32> {
    let hex = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))?;
    u32::from_str_radix(hex, 16).ok()
}

/// What a `KosDecomp` of the layout at ROM `source` into a map's layout plane
/// installs: `Ok(Some(index))` for the variant one of whose changed planes was
/// decoded from `source`; `Ok(None)` when `source` is a variant plane identical
/// to the map's own layout. Every retail replacement pair decompresses both
/// planes and one of them is the base blob (`MapDataMan_GaruberkTowerPart2`'s
/// FG `$1C8F7A`, `ps4.asm:109349-109352`), which reproduces the base and changes
/// nothing; refusing it, as this walk did, made every such map unbuildable once
/// its flag was set. `Err` when no variant names the source.
pub(crate) fn layout_replace_variant(record: &MapRecord, source: u32) -> Result<Option<usize>, ()> {
    let from = |plane: &psiv_data::VariantPlane| {
        plane.source.as_deref().and_then(parse_rom_source) == Some(source)
    };
    if let Some(index) = record
        .layout_variants
        .iter()
        .position(|v| v.planes.iter().any(|p| !p.identical_to_base && from(p)))
    {
        return Ok(Some(index));
    }
    if record
        .layout_variants
        .iter()
        .any(|v| v.planes.iter().any(|p| p.identical_to_base && from(p)))
    {
        return Ok(None);
    }
    Err(())
}

/// One shared mutation path for `Chunk_Table` 16-word chunk-definition copies
/// (`#676`): updates every affected `(chunk_x, chunk_y)` cell's collision and
/// patch-atlas blit while preserving `Map_Layout` chunk bytes.
///
/// A chunk the copy writes drops every earlier patch of it, and of two writes
/// to one chunk the later wins, so the patches are filtered once against the
/// copy's chunks and only each chunk's last tile is pushed.
pub(crate) fn apply_chunk_def_copy(out: &mut EffectOutcome, copy: &psiv_data::ChunkDefCopy) {
    let last: BTreeMap<(u32, u32), usize> = copy
        .tiles
        .iter()
        .enumerate()
        .map(|(index, tile)| ((tile.chunk_x, tile.chunk_y), index))
        .collect();
    out.cell_patches
        .retain(|&(cx, cy, _)| !last.contains_key(&(cx / 2, cy / 2)));
    out.patch_blits
        .retain(|&(cx, cy, _)| !last.contains_key(&(cx, cy)));
    for (index, tile) in copy.tiles.iter().enumerate() {
        if last[&(tile.chunk_x, tile.chunk_y)] != index {
            continue;
        }
        for (index, collision) in tile.collision.iter().copied().enumerate() {
            out.cell_patches.push((
                tile.chunk_x * 2 + index as u32 % 2,
                tile.chunk_y * 2 + index as u32 / 2,
                collision,
            ));
        }
        out.patch_blits
            .push((tile.chunk_x, tile.chunk_y, tile.patch_tile));
    }
}

/// Evaluates a record's effect list, walking entries in list order exactly
/// as `MapDataManager` does — which means `flag_clear` writes MUTATE the
/// state mid-walk, so a later entry's gates see the cleared flag. This is
/// why the parameter is `&mut`: the cartridge's dispatcher is stateful and a
/// pure model would evaluate later gates against pre-clear state.
#[must_use]
pub fn evaluate(record: &MapRecord, game: &mut GameState) -> EffectOutcome {
    let mut out = EffectOutcome {
        updates: crate::MapUpdateView::loaded(record),
        cram: crate::cram::Cram::loaded(record),
        ..EffectOutcome::default()
    };
    let object_count = record.npcs.len();

    // The overworld page-copy hook precedes MapDataManager in the cartridge's
    // map load. In particular, a later flag_clear must not undo a page patch.
    if let Some(patches) = &record.overworld_patches {
        for patch in patches {
            if !game.is_set(Flag::event(patch.event_flag)) {
                continue;
            }
            for tile in &patch.tiles {
                for (index, collision) in tile.collision.iter().copied().enumerate() {
                    out.cell_patches.push((
                        tile.chunk_x * 2 + index as u32 % 2,
                        tile.chunk_y * 2 + index as u32 / 2,
                        collision,
                    ));
                }
                out.chunk_patches
                    .push((tile.chunk_x, tile.chunk_y, tile.collision_chunk_id));
                out.patch_blits
                    .push((tile.chunk_x, tile.chunk_y, tile.patch_tile));
            }
        }
    }

    // `MapDataMan_Dezolis` (`loc_525AC`, `$0525AC`) runs the Eclipse Torch
    // chunk-definition copy after the overworld page hooks when `$9C` is set.
    for copy in &record.chunk_def_copies {
        if copy
            .event_flag
            .is_some_and(|flag| game.is_set(Flag::event(flag)))
        {
            apply_chunk_def_copy(&mut out, copy);
        }
    }

    'entries: for entry in &record.map_effects {
        if !entry.decoded {
            out.undecoded_entries += 1;
            continue;
        }
        for path in &entry.paths {
            let holds = path.unconditional
                || path
                    .gates
                    .iter()
                    .all(|g| gate_holds(g, game, &mut out.unknown_banks));
            if !holds {
                continue;
            }
            for palette in &path.deferred_effects {
                // The copy reaches the palette in dispatcher order, so a later
                // entry's copy to the same line wins; the NPC sheets it
                // repaints draw from these words. Pack validation rejects a
                // copy that does not fit.
                if let Some((start, words)) = palette.copy() {
                    out.cram.map_load_copy(start, &words);
                }
                for replacement in &palette.affects.npc_sheets {
                    out.sprite_overrides
                        .insert(replacement.npc_index, replacement.to.clone());
                }
            }
            for write in &path.writes {
                match write.kind.as_str() {
                    "object_despawn" => match write.object_index {
                        Some(i) if (i as usize) < object_count => {
                            out.despawns.push(i as usize);
                        }
                        _ => out.out_of_range_objects += 1,
                    },
                    "object_rewrite" => {
                        if let (Some(i), Some(id)) = (write.object_index, write.object_id) {
                            if (i as usize) < object_count {
                                out.rewrites.push((i as usize, id));
                            } else {
                                out.out_of_range_objects += 1;
                            }
                        }
                    }
                    kind @ ("object_x" | "object_y") => {
                        if let (Some(i), Some(pixels)) = (write.object_index, write.pixels) {
                            if (i as usize) < object_count {
                                let at = out.positions.entry(i as usize).or_default();
                                if kind == "object_x" {
                                    at.0 = Some(pixels);
                                } else {
                                    at.1 = Some(pixels);
                                }
                            } else {
                                out.out_of_range_objects += 1;
                            }
                        }
                    }
                    "object_dialogue" => {
                        if let (Some(i), Some(id)) = (write.object_index, write.dialogue_id) {
                            if (i as usize) < object_count {
                                out.dialogue_overrides.insert(i as usize, id);
                            } else {
                                out.out_of_range_objects += 1;
                            }
                        }
                    }
                    "layout_write" => {
                        if write.cells.is_empty() {
                            out.unresolved_layout_writes += 1;
                        } else {
                            // Cells reach the grid only when this write's
                            // plane is the one collision reads on this map;
                            // a picture-only write still blits its tile.
                            if write.collision_authoritative != Some(false) {
                                for cell in &write.cells {
                                    out.cell_patches.push((cell.x, cell.y, cell.collision));
                                }
                                if let (Some(chunk_id), Some(cell_x), Some(cell_y)) =
                                    (write.chunk_id, write.cell_x, write.cell_y)
                                {
                                    out.chunk_patches.push((cell_x / 2, cell_y / 2, chunk_id));
                                }
                            }
                            if let (Some(tile), Some(cx), Some(cy)) = (
                                write.patch_tile,
                                write.cell_x.map(|x| x / 2),
                                write.cell_y.map(|y| y / 2),
                            ) {
                                out.patch_blits.push((cx, cy, tile));
                            }
                        }
                    }
                    "flag_clear" => match (write.bank.as_deref(), write.flag) {
                        (Some(bank @ ("chest_flags" | "temp_flags")), Some(id)) => {
                            let _ = bank;
                            let flag = Flag::temp(id);
                            if game.is_set(flag) {
                                let _ = game.clear(flag);
                                out.flags_cleared.push(flag);
                            }
                        }
                        (Some("event_flags"), Some(id)) => {
                            let flag = Flag::event(id);
                            if game.is_set(flag) {
                                let _ = game.clear(flag);
                                out.flags_cleared.push(flag);
                            }
                        }
                        other => out.unknown_banks.push(format!("flag_clear {other:?}")),
                    },
                    "layout_replace" => {
                        match write
                            .source
                            .as_deref()
                            .and_then(parse_rom_source)
                            .ok_or(())
                            .and_then(|source| layout_replace_variant(record, source))
                        {
                            Ok(Some(index)) => out.variant = Some(index),
                            Ok(None) => {}
                            Err(()) => out.unknown_banks.push(format!(
                                "layout_replace source {:?} has no variant",
                                write.source
                            )),
                        }
                    }
                    other => out.unknown_banks.push(format!("write kind {other}")),
                }
            }
            if path.aborts_remaining_entries {
                // Dormant in retail, carried per the extraction contract.
                break 'entries;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_data::{EffectPath, EffectWrite, MapEffect, PaletteAffectedSprites, PaletteEffect};

    #[test]
    fn rescued_zema_and_petrified_birth_valley_select_their_actual_palette_sheets() {
        let pack = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack"));
        if !pack.join("manifest.json").is_file() {
            eprintln!("runtime pack not present; skipping");
            return;
        }
        let data = psiv_data::GameData::load(pack).expect("pack loads");
        let zema = data.map(psiv_data::MapId(0x24)).unwrap();
        let valley = data.map(psiv_data::MapId(0x2c)).unwrap();
        let mut game = GameState::new();
        assert!(evaluate(zema, &mut game).sprite_overrides.is_empty());
        let before = evaluate(valley, &mut game);
        assert_eq!(before.sprite_overrides.len(), 5);
        assert_eq!(before.sprite_overrides[&0], "NPCType8_715d7d50");
        game.set(Flag::event(0x33)).unwrap();
        let restored = evaluate(zema, &mut game);
        assert_eq!(restored.sprite_overrides.len(), 7);
        assert_eq!(restored.sprite_overrides[&0], "NPCType2_cb8a59c5");
        assert_eq!(restored.sprite_overrides[&3], "NPCType1_0e29dfdf");
        for sheet in restored.sprite_overrides.values() {
            assert!(data.sheet(sheet).is_some());
        }
        assert!(evaluate(valley, &mut game).sprite_overrides.is_empty());
        game.clear(Flag::event(0x33)).unwrap();
        assert!(evaluate(zema, &mut game).sprite_overrides.is_empty());
        assert_eq!(
            evaluate(valley, &mut game).sprite_overrides,
            before.sprite_overrides
        );
    }

    /// The copy each path's sheets were baked with, as `(first slot, words)`.
    fn pack_copy(record: &MapRecord) -> (usize, Vec<u16>) {
        let copies: Vec<_> = record
            .map_effects
            .iter()
            .flat_map(|effect| &effect.paths)
            .flat_map(|path| &path.deferred_effects)
            .map(|palette| palette.copy().expect("validated"))
            .collect();
        assert_eq!(copies.len(), 1);
        copies[0].clone()
    }

    /// Rescued Zema and petrified Birth Valley draw their alternate sheets
    /// from the live CRAM, so the map-entry copy those sheets were baked with
    /// must be in it: both buffers, the gated line only, the rest the map's.
    #[test]
    fn map_entry_palette_copies_reach_both_buffers_under_their_gates() {
        if !std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../runtime-pack/manifest.json"
        ))
        .is_file()
        {
            eprintln!("pack absent; skipping");
            return;
        }
        let pack = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack"));
        let data = psiv_data::GameData::load(pack).expect("pack loads");
        let zema = data.map(psiv_data::MapId(0x24)).unwrap();
        let valley = data.map(psiv_data::MapId(0x2c)).unwrap();
        let mut game = GameState::new();
        let check = |record: &MapRecord, game: &mut GameState, copied: bool| {
            let shadow = record.map_update_palette.clone().expect("64-word shadow");
            let (start, words) = pack_copy(record);
            // The copy changes the line, or this test could not tell.
            assert_ne!(shadow[start..start + 16], words[..]);
            let mut expected = shadow;
            if copied {
                expected[start..start + 16].copy_from_slice(&words);
            }
            let out = evaluate(record, game);
            assert!(out.cram.view().live);
            assert_eq!(out.cram.view().words[..], expected[..]);
            assert_eq!(out.cram.saved()[..], expected[..]);
        };
        check(zema, &mut game, false);
        check(valley, &mut game, true);
        game.set(Flag::event(0x33)).unwrap();
        check(zema, &mut game, true);
        check(valley, &mut game, false);
    }

    fn copy_path(flag: u16, required: &str, line: usize, word: u16) -> EffectPath {
        let mut effect = gated_effect(flag, required, Vec::new());
        let mut path = effect.paths.remove(0);
        path.deferred_effects.push(PaletteEffect {
            resolved_as: "palette_write".into(),
            cram_line: line,
            words_hex: (0..16u16)
                .map(|i| format!("0x{:04X}", word.wrapping_add(i)))
                .collect(),
            affects: PaletteAffectedSprites {
                npc_sheets: Vec::new(),
            },
        });
        path
    }

    fn copies(entries: Vec<Vec<EffectPath>>) -> MapRecord {
        let effects = entries
            .into_iter()
            .enumerate()
            .map(|(entry, paths)| MapEffect {
                entry: entry as u16,
                decoded: true,
                kinds: Vec::new(),
                paths,
                reason: None,
            })
            .collect();
        let mut record = record_with(effects, 0);
        record.map_update_palette = Some((0..64).map(|slot| 0x0100 + slot).collect());
        record
    }

    /// Copies land in dispatcher order (a later entry's copy to the same line
    /// wins), only on paths whose gates hold, and only on their own line.
    #[test]
    fn map_entry_copies_follow_dispatcher_order_and_gates() {
        if !std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../runtime-pack/manifest.json"
        ))
        .is_file()
        {
            eprintln!("pack absent; skipping");
            return;
        }
        let base: Vec<u16> = (0..64).map(|slot| 0x0100 + slot).collect();
        let line = |start: u16| (0..16).map(|i| start + i).collect::<Vec<u16>>();
        let mut game = GameState::new();
        game.set(Flag::event(0x40)).unwrap();
        let record = copies(vec![
            vec![copy_path(0x40, "set", 3, 0x0200)],
            vec![
                copy_path(0x40, "set", 3, 0x0300),
                copy_path(0x40, "clear", 1, 0x0400),
            ],
            vec![copy_path(0x41, "set", 0, 0x0500)],
        ]);
        let out = evaluate(&record, &mut game);
        let mut expected = base.clone();
        expected[48..64].copy_from_slice(&line(0x0300));
        assert_eq!(out.cram.view().words[..], expected[..]);
        assert_eq!(out.cram.saved()[..], expected[..]);

        // The later entry's gate fails: the earlier copy stands.
        let record = copies(vec![
            vec![copy_path(0x40, "set", 3, 0x0200)],
            vec![copy_path(0x41, "set", 3, 0x0300)],
        ]);
        let out = evaluate(&record, &mut game);
        let mut expected = base.clone();
        expected[48..64].copy_from_slice(&line(0x0200));
        assert_eq!(out.cram.view().words[..], expected[..]);
        assert_eq!(out.cram.saved()[..], expected[..]);

        // No gate holds: the map's own palette.
        game.clear(Flag::event(0x40)).unwrap();
        let out = evaluate(&record, &mut game);
        assert_eq!(out.cram.view().words[..], base[..]);
        assert_eq!(out.cram.saved()[..], base[..]);
    }

    /// Only a 64-word shadow is the cartridge's palette; without one the
    /// renderer keeps the baked colours.
    #[test]
    fn only_a_sixty_four_word_shadow_is_live() {
        if !std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../runtime-pack/manifest.json"
        ))
        .is_file()
        {
            eprintln!("pack absent; skipping");
            return;
        }
        let mut record = copies(Vec::new());
        let mut game = GameState::new();
        assert!(evaluate(&record, &mut game).cram.view().live);
        record.map_update_palette = Some(vec![0x0EEE; 63]);
        let short = evaluate(&record, &mut game);
        assert!(!short.cram.view().live);
        assert_eq!(short.cram.view().words, [0; 64]);
        record.map_update_palette = None;
        assert!(!evaluate(&record, &mut game).cram.view().live);
    }

    /// `MapDataMan_GaruberkTowerPart2` (`ps4.asm:109346-109358`) decompresses
    /// FG `$1C8F7A` (the map's own layout) and BG `$1C92BA` while temp flag
    /// `$14` is set. The FG write reproduces the base and must select nothing;
    /// the BG write selects the variant. A source no variant names stays loud.
    #[test]
    fn a_layout_pair_whose_one_plane_is_the_base_selects_the_variant() {
        let pack = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack"));
        if !pack.join("manifest.json").is_file() {
            eprintln!("pack absent; skipping");
            return;
        }
        let data = psiv_data::GameData::load(pack).expect("pack loads");
        let part2 = data
            .map(psiv_data::MapId(0x19A))
            .expect("GaruberkTower_Part2");
        let mut game = GameState::new();
        let closed = evaluate(part2, &mut game);
        assert_eq!((closed.variant, closed.unknown_banks.len()), (None, 0));
        game.set(Flag::temp(0x14)).unwrap();
        let open = evaluate(part2, &mut game);
        assert_eq!(open.unknown_banks, Vec::<String>::new());
        assert_eq!(open.variant, Some(0));
        assert_eq!(layout_replace_variant(part2, 0x1C_8F7A), Ok(None));
        assert_eq!(layout_replace_variant(part2, 0x1C_92BA), Ok(Some(0)));
        assert_eq!(layout_replace_variant(part2, 0x1C_0000), Err(()));
    }

    fn write(kind: &str, index: u32) -> EffectWrite {
        EffectWrite {
            kind: kind.to_owned(),
            at: None,
            object_index: Some(index),
            object_id: Some(56),
            pixels: None,
            dialogue_id: Some(89),
            cell_x: None,
            cell_y: None,
            chunk_id: None,
            plane: None,
            source: None,
            cells: Vec::new(),
            collision_authoritative: None,
            patch_tile: None,
            bank: None,
            flag: None,
        }
    }

    fn gated_effect(flag: u16, required: &str, writes: Vec<EffectWrite>) -> MapEffect {
        MapEffect {
            entry: 1,
            decoded: true,
            kinds: Vec::new(),
            paths: vec![EffectPath {
                gates: vec![EffectGate {
                    bank: "event_flags".into(),
                    flag,
                    required: required.into(),
                    symbol: None,
                }],
                unconditional: false,
                aborts_remaining_entries: false,
                deferred: Vec::new(),
                deferred_effects: Vec::new(),
                writes,
            }],
            reason: None,
        }
    }

    fn record_with(effects: Vec<MapEffect>, npcs: usize) -> MapRecord {
        let data = psiv_data::GameData::load(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../runtime-pack"
        )))
        .expect("pack loads");
        let mut record = data
            .map(psiv_data::MapId(0x013))
            .expect("fixture map")
            .clone();
        record.npcs.truncate(npcs);
        record.map_effects = effects;
        record.layout_variants = Vec::new();
        record
    }

    #[test]
    fn a_set_gate_applies_only_when_the_flag_is_set() {
        if !std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../runtime-pack/manifest.json"
        ))
        .is_file()
        {
            eprintln!("pack absent; skipping");
            return;
        }
        let record = record_with(
            vec![gated_effect(0x33, "set", vec![write("object_despawn", 2)])],
            5,
        );
        let mut game = GameState::new();
        assert_eq!(evaluate(&record, &mut game).despawns, Vec::<usize>::new());
        game.set(Flag::event(0x33)).unwrap();
        assert_eq!(evaluate(&record, &mut game).despawns, vec![2]);
    }

    #[test]
    fn out_of_range_objects_are_counted_not_applied() {
        if !std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../runtime-pack/manifest.json"
        ))
        .is_file()
        {
            eprintln!("pack absent; skipping");
            return;
        }
        let record = record_with(
            vec![gated_effect(
                0x33,
                "clear",
                vec![write("object_despawn", 40)],
            )],
            5,
        );
        let out = evaluate(&record, &mut GameState::new());
        assert!(out.despawns.is_empty());
        assert_eq!(out.out_of_range_objects, 1);
    }

    #[test]
    fn an_unknown_bank_is_loud() {
        if !std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../runtime-pack/manifest.json"
        ))
        .is_file()
        {
            eprintln!("pack absent; skipping");
            return;
        }
        let mut effect = gated_effect(1, "set", vec![write("object_despawn", 0)]);
        effect.paths[0].gates[0].bank = "town_flags".into();
        let record = record_with(vec![effect], 5);
        let out = evaluate(&record, &mut GameState::new());
        assert_eq!(out.unknown_banks, vec!["town_flags".to_string()]);
    }

    #[test]
    fn aiedos_bg_stamp_applies_on_every_load_as_collision_and_a_composite() {
        // `MapDataMan_Aiedo` (entry $83, `ps4.asm:110754`) writes chunk 6 into
        // Map_Layout_BG at chunks (22,37) and (25,37), unconditionally (#38).
        // Aiedo's collision reads BG, so both chunks are collision; the
        // picture is the cell's FG over the new BG.
        let pack = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack"));
        if !pack.join("manifest.json").is_file() {
            eprintln!("pack absent; skipping");
            return;
        }
        let data = psiv_data::GameData::load(pack).expect("current pack loads");
        let record = data.map(psiv_data::MapId(0x054)).expect("Aiedo");
        let out = evaluate(record, &mut GameState::new());
        let tiles = record
            .patch_tiles
            .as_ref()
            .expect("Aiedo has a patch atlas");
        for (x, y) in [(22, 37), (25, 37)] {
            assert!(
                out.chunk_patches.contains(&(x, y, 6)),
                "chunk ({x},{y}) reads 6"
            );
            let &(_, _, index) = out
                .patch_blits
                .iter()
                .find(|&&(bx, by, _)| (bx, by) == (x, y))
                .expect("the stamp blits a tile");
            let tile = tiles.tiles.iter().find(|t| t.index == index).unwrap();
            assert_eq!(tile.chunk_id, None, "a composite, not the bare chunk");
            assert_eq!(tile.bg_chunk_id, Some(6));
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                assert!(
                    out.cell_patches
                        .iter()
                        .any(|&(cx, cy, _)| (cx, cy) == (x * 2 + dx, y * 2 + dy)),
                    "cell ({}, {}) is patched",
                    x * 2 + dx,
                    y * 2 + dy
                );
            }
        }
        assert_eq!(out.unresolved_layout_writes, 0);
        // Every load: a game with any flags set reads the same stamp.
        let mut later = GameState::new();
        later.set(Flag::event(0x33)).unwrap();
        assert_eq!(
            evaluate(record, &mut later).chunk_patches,
            out.chunk_patches
        );
    }

    #[test]
    fn motavia_page_hook_opens_only_with_saved_flag_and_survives_map_refreshes() {
        let pack = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack"));
        if !pack.join("manifest.json").is_file() {
            eprintln!("pack absent; skipping");
            return;
        }
        let data = psiv_data::GameData::load(pack).expect("current pack loads");
        let record = data.map(psiv_data::MapId(0)).expect("Motavia");
        let crossing = psiv_core::Cell::new(84, 66);
        let mut game = GameState::new();
        let closed = evaluate(record, &mut game);
        assert!(
            !closed
                .patch_blits
                .iter()
                .any(|&(x, y, _)| (x, y) == (42, 33))
        );
        assert_eq!(
            crate::field_map_patched(record, Some(&closed))
                .unwrap()
                .collision_at(crossing),
            Some(psiv_core::CollisionType::Water)
        );

        game.set(Flag::event(0x35)).unwrap();
        let opened = evaluate(record, &mut game);
        assert!(
            opened
                .patch_blits
                .iter()
                .any(|&(x, y, _)| (x, y) == (42, 33))
        );
        assert!(opened.chunk_patches.contains(&(42, 33, 0x48)));
        assert_eq!(
            crate::field_map_patched(record, Some(&opened))
                .unwrap()
                .collision_at(crossing),
            Some(psiv_core::CollisionType::Normal)
        );
        let saved = game.snapshot();
        let mut restored = GameState::from_snapshot(&saved);
        let after_continue = evaluate(record, &mut restored);
        assert_eq!(after_continue.patch_blits, opened.patch_blits);
        assert_eq!(after_continue.cell_patches, opened.cell_patches);

        // This is an in-memory route fixture, not the connected campaign:
        // ordinary Down input exits Zema onto Motavia. Battle return then
        // rebuilds from the persistent event bank, not stale map pixels.
        let mut rt = crate::Runtime::new(
            data,
            0,
            psiv_core::Cell::new(84, 68),
            psiv_core::Direction::Up,
            psiv_core::StepFrames::default(),
        )
        .unwrap();
        rt.game.set(Flag::event(0x33)).unwrap();
        rt.game.set(Flag::event(0x34)).unwrap();
        rt.game.set(Flag::event(0x35)).unwrap();
        // RunEvent_ZemaIgglanovaDefeated (trigger $17) launches $8006 when
        // $33 is set but $37 is clear. The connected post-Rika source already
        // has $37; this in-memory fixture must retain that completed story gate.
        rt.game.set(Flag::event(0x37)).unwrap();
        // Establish the completed story flags before building Zema's cast.
        rt.change_map_from(
            psiv_core::MapId(0x24),
            psiv_core::Cell::new(31, 49),
            psiv_core::Direction::Down,
            0,
        )
        .unwrap();
        let arrived = (0..32).any(|_| {
            rt.tick(psiv_core::Input::Direction(psiv_core::Direction::Down))
                .iter()
                .any(|event| {
                    matches!(
                        event,
                        crate::RuntimeEvent::MapChanged { map, .. }
                            if map.id() == psiv_core::MapId(0)
                    )
                })
        });
        assert!(
            arrived,
            "ordinary Zema exit input should enter Motavia; map={:?}, cell={:?}, scene={}, notice={:?}, suspended={}",
            rt.map_id(),
            rt.party.leader().cell(),
            rt.scene.is_some(),
            rt.field_notice(),
            rt.field_suspended,
        );
        assert_eq!(
            rt.map.collision_at(crossing),
            Some(psiv_core::CollisionType::Normal)
        );
        assert!(
            rt.effects
                .patch_blits
                .iter()
                .any(|&(x, y, _)| (x, y) == (42, 33))
        );
        rt.refresh_field_after_battle().unwrap();
        assert_eq!(
            rt.map.collision_at(crossing),
            Some(psiv_core::CollisionType::Normal)
        );
        assert!(
            rt.effects
                .patch_blits
                .iter()
                .any(|&(x, y, _)| (x, y) == (42, 33))
        );
        rt.game.clear(Flag::event(0x35)).unwrap();
        rt.change_map_from(
            psiv_core::MapId(0),
            psiv_core::Cell::new(84, 68),
            psiv_core::Direction::Up,
            0x24,
        )
        .unwrap();
        assert_eq!(
            rt.map.collision_at(crossing),
            Some(psiv_core::CollisionType::Water)
        );
        assert!(
            !rt.effects
                .patch_blits
                .iter()
                .any(|&(x, y, _)| (x, y) == (42, 33))
        );
    }
}

#[cfg(test)]
mod door_regression {
    use super::*;
    use psiv_core::Flag;

    /// The doorway-into-the-void regression: map $012 carries a decoded
    /// flag_clear entry, and a consumer that treats the kind as schema
    /// drift refuses the whole map — the party warps into nothing. Builds
    /// the real record and asserts the walk both applies the gated clear
    /// and leaves the map buildable.
    #[test]
    fn map_012_with_its_flag_clear_entry_still_builds() {
        let pack = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack"));
        if !pack.join("manifest.json").is_file() {
            eprintln!("pack absent; skipping");
            return;
        }
        let data = psiv_data::GameData::load(pack).expect("pack loads");
        let record = data.map(psiv_data::MapId(0x012)).expect("map $012");

        // Gate: entry $18 clears temp $13 only while event $0B is clear.
        let mut game = GameState::new();
        game.set(Flag::temp(0x13)).unwrap();
        let out = evaluate(record, &mut game);
        assert!(
            out.unknown_banks.is_empty(),
            "flag_clear must be understood"
        );
        assert_eq!(out.flags_cleared, vec![Flag::temp(0x13)]);
        assert!(
            game.is_clear(Flag::temp(0x13)),
            "the Xanafalgue respawn clear"
        );
        crate::field_map_patched(record, Some(&out)).expect("the map builds");

        // With the gate unsatisfied the clear must NOT run.
        let mut game = GameState::new();
        game.set(Flag::event(0x0B)).unwrap();
        game.set(Flag::temp(0x13)).unwrap();
        let out = evaluate(record, &mut game);
        assert!(out.flags_cleared.is_empty());
        assert!(game.is_set(Flag::temp(0x13)));
        crate::field_map_patched(record, Some(&out)).expect("still builds");
    }
}
