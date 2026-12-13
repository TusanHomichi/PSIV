//! Battle presentation art. Which background a battle draws is the runtime's
//! (`psiv_runtime::Runtime::battle_background`); this module only loads it.
//!
//! The PNGs in `runtime-pack/battle/art` are indexed renders.  Backgrounds
//! and character poses already carry the one palette they use.  Enemy bodies
//! deliberately do not: their pixels are CRAM indices and the battle slot's
//! position byte chooses CRAM line 1 or 2.  This module keeps that assembly
//! explicit instead of hiding it in a texture tint.

use std::collections::BTreeMap;

use super::attack::AttackSheets;
use super::enemy::EnemyBody;
use crate::surface::Sheet;
use psiv_data::PackOverlay;
use psiv_data::{
    BackgroundArtFile, CharacterArtFile, EnemyArtFile, EnemyAttackArtEntry, EnemyAttackArtFile,
    EnemyOverlayEntry, EnemyOverlayFile,
};

use super::palette::{EnemyPaletteLayout, parse_word};
use super::window_lines::WindowLines;

/// Parsed battle art, with no Godot objects retained between battles.
pub struct BattleArt {
    enemies: BTreeMap<u16, EnemyArt>,
    characters: BTreeMap<u8, CharacterArt>,
    backgrounds: BTreeMap<u8, String>,
    enemy_overlays: BTreeMap<u16, EnemyOverlayEntry>,
    enemy_attacks: BTreeMap<u16, EnemyAttackArtEntry>,
    enemy_palette: EnemyPaletteLayout,
    /// CRAM line 3 by `Vehicle_Index`, indices 1-15: `loc_76A4`'s entries,
    /// which `loc_7634` copies 30 bytes apart (`characters.json`'s
    /// `palette.variants`).
    line_3_by_vehicle: BTreeMap<u16, [u16; 15]>,
    /// The Zol slugs' Fusion frames, which `psiv_data::FusionArt` owns.
    fusion: psiv_data::FusionArt,
}

/// Keep the engine's own image decoder for formats supplied by mods.
/// Software comparisons require indexed art and a complete palette.
pub trait Pictures {
    fn sheet(&self, path: &str) -> Result<Sheet, String>;

    /// Software comparisons require complete art. The interactive client
    /// reports a broken asset and can retain the rest of the scene.
    fn invalid_art(&self, error: String) -> Result<(), String> {
        Err(error)
    }

    fn unknown_colour(&self, path: &str) -> Result<(), String> {
        Err(format!(
            "battle art: {path} contains a pixel outside its declared CRAM palette"
        ))
    }
}

impl Pictures for PackOverlay {
    fn sheet(&self, path: &str) -> Result<Sheet, String> {
        Sheet::read_indexed(self, path).map_err(|error| error.to_string())
    }
}

/// One Fusion frame relative to the slug's position.
pub struct FusionFrame {
    pub picture: Sheet,
    pub origin: [i32; 2],
    pub size: [i32; 2],
}

struct EnemyArt {
    /// The ROM position byte is the right-edge/half-width anchor, not the
    /// rendered body's full width. The generated art record supplies this
    /// anchor alongside the full-width metadata used during pack validation.
    half_width_cells: u16,
    height_cells: u16,
    png: String,
    palette_words: Vec<u16>,
}

struct CharacterArt {
    poses: BTreeMap<u8, String>,
}

impl BattleArt {
    /// Resolve records through the same mounted pack as the pictures.
    pub fn load(assets: &PackOverlay) -> Result<BattleArt, String> {
        let enemy_file: EnemyArtFile = assets
            .read_json_data("battle/art/enemies.json")
            .map_err(|error| error.to_string())?;
        let overlay_file: EnemyOverlayFile = assets
            .read_json_data("battle/art/enemy_overlays.json")
            .map_err(|error| error.to_string())?;
        let attack_file: EnemyAttackArtFile = assets
            .read_json_data("battle/art/enemy_attacks.json")
            .map_err(|error| {
                format!("{error}; rebuild runtime pack for attack priority surfaces")
            })?;
        let character_file: CharacterArtFile = assets
            .read_json_data("battle/art/characters.json")
            .map_err(|error| error.to_string())?;
        let background_file: BackgroundArtFile = assets
            .read_json_data("battle/art/backgrounds.json")
            .map_err(|error| error.to_string())?;
        let fusion = psiv_data::FusionArt::load_overlay(assets).map_err(|e| e.to_string())?;

        let enemies = enemy_file
            .enemies
            .into_iter()
            .map(|entry| {
                if entry.width_cells != entry.half_width_cells.saturating_mul(2) {
                    return Err(format!(
                        "enemy {} width {} is not twice half-width {}",
                        entry.id, entry.width_cells, entry.half_width_cells
                    ));
                }
                let palette_words = entry
                    .palette_words
                    .iter()
                    .map(String::as_str)
                    .map(parse_word)
                    .collect::<Result<Vec<_>, _>>()?;
                if palette_words.len() != 11 {
                    return Err(format!(
                        "enemy {} has {} palette words, expected 11",
                        entry.id,
                        palette_words.len()
                    ));
                }
                Ok((
                    entry.id,
                    EnemyArt {
                        half_width_cells: entry.half_width_cells,
                        height_cells: entry.height_cells,
                        png: entry.png,
                        palette_words,
                    },
                ))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()?;

        let line_3_by_vehicle = character_file
            .palette
            .variants
            .iter()
            .map(|variant| {
                let words = variant
                    .words
                    .iter()
                    .map(String::as_str)
                    .map(parse_word)
                    .collect::<Result<Vec<_>, _>>()?;
                let words: [u16; 15] = words.try_into().map_err(|words: Vec<u16>| {
                    format!(
                        "character palette variant {} has {} words, expected 15",
                        variant.vehicle_index,
                        words.len()
                    )
                })?;
                Ok((variant.vehicle_index, words))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()?;
        let characters = character_file
            .characters
            .into_iter()
            .map(|entry| {
                let poses = entry
                    .poses
                    .into_iter()
                    .map(|pose| (pose.pose, pose.png))
                    .collect();
                (entry.id, CharacterArt { poses })
            })
            .collect();

        let enemy_overlays = overlay_file
            .enemies
            .into_iter()
            .map(|entry| (entry.id, entry))
            .collect();
        let enemy_attacks = attack_file
            .enemies
            .into_iter()
            .map(|entry| (entry.id, entry))
            .collect();

        Ok(BattleArt {
            enemies,
            characters,
            backgrounds: background_file
                .backgrounds
                .into_iter()
                .map(|entry| (entry.index, entry.png))
                .collect(),
            enemy_overlays,
            enemy_attacks,
            enemy_palette: enemy_file.palette_layout.try_into()?,
            line_3_by_vehicle,
            fusion,
        })
    }

    /// The Fusion frames as pictures, in the pack's order. The pieces' pattern
    /// word carries no line bits (`#$A000`, `ps4.asm:35726`), so they draw on
    /// CRAM line 1 in the casting slug's colours.
    pub fn fusion_frames(&self, assets: &impl Pictures) -> Result<Vec<FusionFrame>, String> {
        let art = self.record(self.fusion.palette_enemy_id)?;
        self.fusion
            .frames
            .iter()
            .map(|frame| {
                Ok(FusionFrame {
                    picture: self.paint(assets, art, &frame.png, 0, None)?,
                    origin: frame.origin,
                    size: frame.size,
                })
            })
            .collect()
    }
    pub fn window_lines(&self) -> WindowLines {
        self.enemy_palette.window_lines()
    }

    /// CRAM line 3 with `Vehicle_Index` `vehicle`, indices 1-15.
    pub fn vehicle_line_3(&self, vehicle: u16) -> Option<[u16; 15]> {
        self.line_3_by_vehicle.get(&vehicle).copied()
    }

    /// Every `Vehicle_Index` with a line 3 of its own: each but on foot (0).
    pub fn vehicle_indices(&self) -> impl Iterator<Item = u16> + '_ {
        self.line_3_by_vehicle
            .keys()
            .copied()
            .filter(|&vehicle| vehicle != 0)
    }

    pub fn background_path_by_index(&self, index: u8) -> Option<&str> {
        self.backgrounds.get(&index).map(String::as_str)
    }

    /// The background selected by the runtime. No provisional picture
    /// can certify the selected stage.
    pub fn background(&self, assets: &impl Pictures, index: Option<u8>) -> Result<Sheet, String> {
        let index = index.ok_or("battle has no selected background")?;
        let path = self
            .background_path_by_index(index)
            .ok_or_else(|| format!("unknown battle background {index}"))?;
        let sheet = assets.sheet(path)?;
        if sheet.bounds() != super::geometry::BACKGROUND {
            assets.invalid_art(format!(
                "battle background {index} has bounds {}, expected {}",
                sheet.bounds(),
                super::geometry::BACKGROUND
            ))?;
        }
        Ok(sheet)
    }
    /// The enemy records with art.
    pub fn enemy_count(&self) -> usize {
        self.enemies.len()
    }

    pub fn enemy_size(&self, enemy_id: u16) -> Option<(u16, u16)> {
        self.enemies
            .get(&enemy_id)
            .map(|art| (art.half_width_cells, art.height_cells))
    }

    /// Zero-based party id to the pack's one-based fighter block.
    #[must_use]
    pub fn character_path(&self, character_id: u8, pose: u8) -> Option<&str> {
        let art = self.characters.get(&character_id.checked_add(1)?)?;
        art.poses.get(&pose).map(String::as_str)
    }

    fn record(&self, id: u16) -> Result<&EnemyArt, String> {
        self.enemies
            .get(&id)
            .ok_or_else(|| format!("no battle art for enemy {id}"))
    }

    /// The static body without any dynamic pattern replacements.
    pub fn enemy_base(
        &self,
        assets: &impl Pictures,
        id: u16,
        position: u8,
    ) -> Result<Sheet, String> {
        let art = self.record(id)?;
        self.paint(assets, art, &art.png, position, None)
    }

    /// A separate mutable body for every animated slot, including equal
    /// enemies. Only a static body can be shared by two slots.
    pub fn enemy_body(
        &self,
        assets: &impl Pictures,
        id: u16,
        position: u8,
        phase: usize,
    ) -> Result<EnemyBody, String> {
        let art = self.record(id)?;
        let base = self.enemy_base(assets, id, position)?;
        let mut body = EnemyBody::still(base);
        if let Err(error) = body.install_overlays(self.enemy_overlays.get(&id), phase, |path| {
            self.paint(assets, art, path, position, None)
        }) {
            assets.invalid_art(format!("enemy {id}: {error}"))?;
        }
        Ok(body)
    }

    pub(super) fn placed_enemy(
        &self,
        assets: &impl Pictures,
        id: u16,
        position: u8,
        phase: usize,
    ) -> Result<([i32; 2], EnemyBody), String> {
        let (w, h) = self
            .enemy_size(id)
            .ok_or_else(|| format!("no size for enemy {id}"))?;
        let (x, y) = super::geometry::enemy_sprite_origin(position, w, h);
        Ok(([x, y], self.enemy_body(assets, id, position, phase)?))
    }

    pub fn enemy_attack(
        &self,
        assets: &impl Pictures,
        id: u16,
        position: u8,
    ) -> Result<Option<AttackSheets<Sheet>>, String> {
        let Some(entry) = self.enemy_attacks.get(&id) else {
            return Ok(None);
        };
        let art = self.record(id)?;
        AttackSheets::load(entry, |path| {
            self.paint(assets, art, path, position, Some(entry))
        })
        .map_err(|error| format!("enemy {id}: {error}"))
    }

    fn paint(
        &self,
        assets: &impl Pictures,
        art: &EnemyArt,
        path: &str,
        position: u8,
        attack: Option<&EnemyAttackArtEntry>,
    ) -> Result<Sheet, String> {
        let line = attack
            .and_then(|spec| spec.palette_line)
            .unwrap_or_else(|| enemy_cram_line(position));
        let palette = |line| {
            assemble_enemy_palette(&art.palette_words, line, &self.enemy_palette)
                .ok_or_else(|| format!("{path}: invalid enemy palette on line {line}"))
        };
        let mut target = palette(line)?;
        if let Some(attack) = attack {
            for (&index, &word) in &attack.palette_overrides {
                *target.get_mut(index).ok_or_else(|| {
                    format!("{path}: palette override index {index} out of range")
                })? = word;
            }
        }
        let source = palette(1)?;
        let mut sheet = assets.sheet(path)?;
        if recolor_enemy_rgba(sheet.rgba_mut(), &source, &target) {
            assets.unknown_colour(path)?;
        }
        Ok(sheet)
    }

    #[cfg(test)]
    pub(super) fn test_fixture(
        enemy_overlays: BTreeMap<u16, EnemyOverlayEntry>,
        line_3_by_vehicle: BTreeMap<u16, [u16; 15]>,
    ) -> Self {
        let enemy_palette = EnemyPaletteLayout {
            first_table_index: 3,
            fixed_colors: BTreeMap::from([(1, 0x0EEE), (2, 0x0000)]),
            ui_color_14: 0x0600,
            index_15_by_line: BTreeMap::from([(0, 0x02CE), (1, 0x0CC4), (2, 0x062E)]),
        };
        let enemy = EnemyArt {
            half_width_cells: 1,
            height_cells: 1,
            png: "enemy_base".into(),
            palette_words: vec![
                0x000E, 0x00E0, 0x0E00, 0x00EE, 0x0EE0, 0x0E0E, 0x0444, 0x0888, 0x0AAA, 0x0222,
                0x0666,
            ],
        };
        let character = CharacterArt {
            poses: BTreeMap::from([(0, "party_idle".into())]),
        };
        Self {
            enemies: BTreeMap::from([(10, enemy)]),
            characters: BTreeMap::from([(1, character)]),
            backgrounds: BTreeMap::from([(0, "bg0".into()), (1, "bg1".into())]),
            enemy_overlays,
            enemy_attacks: BTreeMap::new(),
            enemy_palette,
            line_3_by_vehicle,
            fusion: psiv_data::FusionArt {
                format_version: 1,
                palette_enemy_id: 10,
                frames: Vec::new(),
            },
        }
    }
}

/// Bit 7 set selects the `$40` palette-table offset, CRAM line 2. Clear is
/// the `$20` offset, CRAM line 1 (`Palette_Table_Buffer` is line 0 at `$00`).
pub const fn enemy_cram_line(position: u8) -> u8 {
    if position & 0x80 != 0 { 2 } else { 1 }
}

/// Assembles the sixteen CRAM words the enemy body sees for one slot.
fn assemble_enemy_palette(
    palette_words: &[u16],
    line: u8,
    layout: &EnemyPaletteLayout,
) -> Option<[u16; 16]> {
    if !matches!(line, 1 | 2) || palette_words.len() != 11 {
        return None;
    }
    let mut colors = [0u16; 16];
    for (&index, &word) in &layout.fixed_colors {
        *colors.get_mut(index)? = word;
    }
    for (offset, word) in palette_words.iter().copied().enumerate() {
        *colors.get_mut(layout.first_table_index.checked_add(offset)?)? = word;
    }
    colors[14] = layout.ui_color_14;
    colors[15] = *layout.index_15_by_line.get(&line)?;
    Some(colors)
}

/// Remaps non-transparent RGBA8 pixels from `source_palette` indices 1..16 to
/// `target_palette`, preserving each pixel's alpha channel. Returns `true` if
/// any non-transparent pixel did not match any colour in `source_palette[1..16]`.
fn recolor_enemy_rgba(
    rgba: &mut [u8],
    source_palette: &[u16; 16],
    target_palette: &[u16; 16],
) -> bool {
    let source_rgb: [[u8; 3]; 16] =
        std::array::from_fn(|index| psiv_data::color::cram_rgb(source_palette[index]));
    let target_rgb: [[u8; 3]; 16] =
        std::array::from_fn(|index| psiv_data::color::cram_rgb(target_palette[index]));
    let mut unresolved = false;
    let (pixels, _) = rgba.as_chunks_mut::<4>();
    for pixel in pixels {
        if pixel[3] == 0 {
            continue;
        }
        let rgb = [pixel[0], pixel[1], pixel[2]];
        let Some(index) = (1..16).find(|&i| source_rgb[i] == rgb) else {
            unresolved = true;
            continue;
        };
        let [r, g, b] = target_rgb[index];
        pixel[0] = r;
        pixel[1] = g;
        pixel[2] = b;
    }
    unresolved
}

#[cfg(test)]
mod tests {
    use super::*;
    use psiv_data::BattleFiles;

    #[test]
    fn enemy_palette_places_fixed_table_and_line_dependent_words() {
        let layout = EnemyPaletteLayout {
            first_table_index: 3,
            fixed_colors: BTreeMap::from([(1, 0x0EEE), (2, 0)]),
            ui_color_14: 0x0600,
            index_15_by_line: BTreeMap::from([(1, 0x0CC4), (2, 0x062E)]),
        };
        let words: Vec<u16> = (0..11).map(|word| word + 0x100).collect();
        let line = assemble_enemy_palette(&words, 2, &layout).expect("valid palette");
        assert_eq!(line[0], 0);
        assert_eq!(line[1], 0x0EEE);
        assert_eq!(line[2], 0);
        assert_eq!(&line[3..14], words.as_slice());
        assert_eq!(line[14], 0x0600);
        assert_eq!(line[15], 0x062E);
    }

    #[test]
    fn enemy_position_bit_selects_the_two_retail_cram_lines() {
        assert_eq!(enemy_cram_line(14), 1);
        assert_eq!(enemy_cram_line(0x80 | 14), 2);
    }

    #[test]
    fn recolor_enemy_rgba_remaps_palette_preserves_alpha_and_reports_unresolved() {
        let mut source = [0u16; 16];
        source[1] = 0x0EEE;
        source[2] = 0x0000;
        source[15] = 0x0CC4;
        let mut target = source;
        target[15] = 0x062E;

        let c1 = psiv_data::color::cram_rgb(source[1]);
        let c15_src = psiv_data::color::cram_rgb(source[15]);
        let c15_dst = psiv_data::color::cram_rgb(target[15]);

        let mut rgba = vec![
            0, 0, 0, 0, // transparent: untouched
            c1[0], c1[1], c1[2], 255, // unchanged slot 1
            c15_src[0], c15_src[1], c15_src[2], 128, // remapped slot 15, alpha preserved
        ];
        assert!(!recolor_enemy_rgba(&mut rgba, &source, &target));
        assert_eq!(
            rgba,
            vec![
                0, 0, 0, 0, //
                c1[0], c1[1], c1[2], 255, //
                c15_dst[0], c15_dst[1], c15_dst[2], 128,
            ]
        );

        // An opaque off-palette pixel is preserved and flagged unresolved.
        let mut with_unknown = vec![12, 34, 56, 255, c15_src[0], c15_src[1], c15_src[2], 255];
        assert!(recolor_enemy_rgba(&mut with_unknown, &source, &target));
        assert_eq!(
            with_unknown,
            vec![12, 34, 56, 255, c15_dst[0], c15_dst[1], c15_dst[2], 255]
        );
    }

    #[test]
    fn cram_color_uses_the_gpgx_rgb565_ramps() {
        let mut rows = [[0; 8]; 8];
        rows[0][0] = 1;
        rows[0][1] = 2;
        let words = [0x0AAA, 0x0620];
        let rgba = crate::battle::tile_rgba(
            &rows,
            |index| {
                words
                    .get(index - 1)
                    .copied()
                    .map(psiv_data::color::cram_rgb)
            },
            false,
            false,
        )
        .unwrap();
        assert_eq!(
            &rgba[..12],
            &[172, 170, 172, 255, 0, 32, 98, 255, 0, 0, 0, 0]
        );
    }

    #[test]
    fn retail_battle_art_pack_has_the_declared_shape() {
        let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
            return;
        };
        let art = BattleArt::load(&PackOverlay::base(&pack)).expect("retail battle art loads");
        assert_eq!(art.enemies.len(), 153);
        assert_eq!(
            art.characters
                .values()
                .map(|character| character.poses.len())
                .sum::<usize>(),
            43
        );
        assert_eq!(art.backgrounds.len(), 32);
    }

    #[test]
    fn both_cram_lines_load_every_replacement_and_priority_pair() {
        let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
            return;
        };
        let overlay = PackOverlay::base(&pack);
        let art = BattleArt::load(&overlay).unwrap();
        let mut animated = 0;
        let mut exact = 0;
        for &id in art.enemies.keys() {
            for position in [0, 0x80] {
                let base = art.enemy_base(&overlay, id, position).unwrap();
                let mut body = art.enemy_body(&overlay, id, position, 0).unwrap();
                let attack = art.enemy_attack(&overlay, id, position).unwrap();
                assert_eq!(base.bounds(), body.picture().bounds());
                if body.animated() {
                    animated += 1;
                    body.advance();
                } else {
                    assert_eq!(&base, body.picture());
                }
                if attack.is_some() {
                    exact += 1;
                }
            }
        }
        assert!(animated > 0);
        assert_eq!(exact, 2 * 121);
        assert!(!art.fusion_frames(&overlay).unwrap().is_empty());
    }

    #[test]
    fn igglanova_boss_uses_pack_positions_palette_and_event_background() {
        let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
            return;
        };
        let files = BattleFiles::load(&pack).expect("retail battle pack loads");
        let formation = files
            .formations
            .boss_formations
            .iter()
            .find(|formation| formation.event_battle_index == Some(0))
            .expect("Igglanova event battle exists");

        assert_eq!(formation.run_chance, 0xFE);
        assert_eq!(
            formation
                .enemies
                .iter()
                .map(|enemy| (enemy.enemy_id, enemy.position))
                .collect::<Vec<_>>(),
            vec![(9, 137), (12, 20), (9, 159)]
        );

        let art = BattleArt::load(&PackOverlay::base(&pack)).expect("retail battle art loads");
        for enemy_id in [9, 12] {
            let entry = art.enemies.get(&enemy_id).expect("boss enemy art exists");
            assert_eq!(entry.palette_words.len(), 11);
            assert!(!entry.png.is_empty());
        }
        assert_eq!(enemy_cram_line(20), 1);
        assert_eq!(enemy_cram_line(137), 2);
        assert_eq!(enemy_cram_line(159), 2);
        let tables = psiv_data::BattleBackgrounds::load(&pack)
            .expect("retail background tables load")
            .expect("the retail pack has them");
        let index = tables.select(Some(0), 0x17, None, false, false);
        assert_eq!(
            index.and_then(|index| art.background_path_by_index(index)),
            Some("battle/art/backgrounds/13_AcademyBasement.png")
        );
    }
}
