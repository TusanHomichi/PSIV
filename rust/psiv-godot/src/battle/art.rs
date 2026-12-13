//! Battle presentation art. Which background a battle draws is the runtime's
//! (`psiv_runtime::Runtime::battle_background`); this module only loads it.
//!
//! The PNGs in `runtime-pack/battle/art` are indexed renders.  Backgrounds
//! and character poses already carry the one palette they use.  Enemy bodies
//! deliberately do not: their pixels are CRAM indices and the battle slot's
//! position byte chooses CRAM line 1 or 2.  This module keeps that assembly
//! explicit instead of hiding it in a texture tint.

use std::collections::BTreeMap;

use godot::classes::{Image, ImageTexture, image::Format};
use godot::prelude::*;
use psiv_data::{
    BackgroundArtFile, CharacterArtFile, EnemyArtFile, EnemyAttackArtEntry, EnemyAttackArtFile,
    EnemyOverlayEntry, EnemyOverlayFile, EnemyPaletteFileLayout,
};

use super::enemy_overlay::{AnimationPiece, AttackAnimation, EnemyAnimation};
use crate::pack_assets::PackAssets;
use psiv_frame::battle::window_lines::WindowLines;

/// Parsed battle art, with no Godot objects retained between battles.
pub(crate) struct BattleArt {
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

/// One Fusion frame as the stage draws it: the texture, its top-left
/// relative to the piece's position, and its size.
pub(crate) struct FusionFrame {
    pub(crate) texture: Gd<ImageTexture>,
    pub(crate) origin: Vector2i,
    pub(crate) size: Vector2i,
}

#[derive(Clone)]
pub(crate) struct EnemyArt {
    /// The ROM position byte is the right-edge/half-width anchor, not the
    /// rendered body's full width. The generated art record supplies this
    /// anchor alongside the full-width metadata used during pack validation.
    pub(crate) half_width_cells: u16,
    pub(crate) height_cells: u16,
    pub(crate) png: String,
    pub(crate) palette_words: Vec<u16>,
}

#[derive(Clone)]
pub(crate) struct CharacterArt {
    pub(crate) poses: BTreeMap<u8, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EnemyPaletteLayout {
    pub(crate) first_table_index: usize,
    pub(crate) fixed_colors: BTreeMap<usize, u16>,
    pub(crate) ui_color_14: u16,
    pub(crate) index_15_by_line: BTreeMap<u8, u16>,
}

fn parse_word(text: &str) -> Result<u16, String> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    u16::from_str_radix(digits, 16).map_err(|e| format!("invalid CRAM word {text:?}: {e}"))
}

impl BattleArt {
    pub(crate) fn load(assets: &PackAssets) -> Result<BattleArt, String> {
        let enemy_file: EnemyArtFile = assets.read_json("battle/art/enemies.json")?;
        let overlay_file: EnemyOverlayFile = assets.read_json("battle/art/enemy_overlays.json")?;
        let attack_file: EnemyAttackArtFile = assets
            .read_json("battle/art/enemy_attacks.json")
            .map_err(|error| {
                format!("{error}; rebuild runtime pack for attack priority surfaces")
            })?;
        let character_file: CharacterArtFile = assets.read_json("battle/art/characters.json")?;
        let background_file: BackgroundArtFile = assets.read_json("battle/art/backgrounds.json")?;
        let fusion =
            psiv_data::FusionArt::load_overlay(assets.overlay()).map_err(|e| e.to_string())?;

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

        let EnemyPaletteFileLayout {
            first_table_index,
            fixed_colors: fixed_color_words,
            ui_color_14,
            index_15_by_cram_line: index_15_words,
        } = enemy_file.palette_layout;
        let fixed_colors = fixed_color_words
            .iter()
            .map(|(index, word)| {
                let index = index
                    .parse::<usize>()
                    .map_err(|e| format!("invalid enemy palette index {index:?}: {e}"))?;
                Ok((index, parse_word(word)?))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()?;
        let index_15_by_line = index_15_words
            .iter()
            .map(|(line, word)| {
                let line = line
                    .parse::<u8>()
                    .map_err(|e| format!("invalid enemy CRAM line {line:?}: {e}"))?;
                Ok((line, parse_word(word)?))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()?;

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
            enemy_palette: EnemyPaletteLayout {
                first_table_index,
                fixed_colors,
                ui_color_14: parse_word(&ui_color_14)?,
                index_15_by_line,
            },
            line_3_by_vehicle,
            fusion,
        })
    }

    /// The Fusion frames as textures, in the pack's order. The pieces' pattern
    /// word carries no line bits (`#$A000`, `ps4.asm:35726`), so they draw on
    /// CRAM line 1 in the casting slug's colours.
    pub(crate) fn fusion_frames(&self, assets: &PackAssets) -> Option<Vec<FusionFrame>> {
        let art = self.enemies.get(&self.fusion.palette_enemy_id)?;
        self.fusion
            .frames
            .iter()
            .map(|frame| {
                let image = self.enemy_image(assets, art, &frame.png, 0)?;
                Some(FusionFrame {
                    texture: ImageTexture::create_from_image(&image)?,
                    origin: Vector2i::new(frame.origin[0], frame.origin[1]),
                    size: Vector2i::new(frame.size[0], frame.size[1]),
                })
            })
            .collect()
    }

    /// The on-foot battle's lines for the window and font art: index 14 is
    /// `UI_COLOR_14` on lines 0 to 2, and index 15 the ink the menu font and
    /// the HP/TP labels take on each line, the layout's per-line words
    /// (`ps4.asm:7654`, `loc_7634`).
    pub(crate) fn window_lines(&self) -> WindowLines {
        let word = |line: u8| {
            self.enemy_palette
                .index_15_by_line
                .get(&line)
                .copied()
                .unwrap_or(0x0EEE)
        };
        WindowLines::on_foot(self.enemy_palette.ui_color_14, [word(0), word(1), word(2)])
    }

    /// CRAM line 3 with `Vehicle_Index` `vehicle`, indices 1-15.
    pub(crate) fn vehicle_line_3(&self, vehicle: u16) -> Option<[u16; 15]> {
        self.line_3_by_vehicle.get(&vehicle).copied()
    }

    /// Every `Vehicle_Index` with a line 3 of its own: each but on foot (0).
    pub(crate) fn vehicle_indices(&self) -> impl Iterator<Item = u16> + '_ {
        self.line_3_by_vehicle
            .keys()
            .copied()
            .filter(|&vehicle| vehicle != 0)
    }

    pub(crate) fn background_path_by_index(&self, index: u8) -> Option<&str> {
        self.backgrounds.get(&index).map(String::as_str)
    }
    /// The enemy records with art.
    pub(crate) fn enemy_count(&self) -> usize {
        self.enemies.len()
    }

    pub(crate) fn enemy_size(&self, enemy_id: u16) -> Option<(u16, u16)> {
        self.enemies
            .get(&enemy_id)
            .map(|art| (art.half_width_cells, art.height_cells))
    }

    pub(crate) fn enemy_texture(
        &self,
        assets: &PackAssets,
        enemy_id: u16,
        position: u8,
    ) -> Option<Gd<ImageTexture>> {
        let art = self.enemies.get(&enemy_id)?;
        let image = self.enemy_image(assets, art, &art.png, position)?;
        ImageTexture::create_from_image(&image)
    }

    pub(crate) fn enemy_animation(
        &self,
        assets: &PackAssets,
        enemy_id: u16,
        position: u8,
        initial_phase_ticks: usize,
    ) -> Option<EnemyAnimation> {
        let art = self.enemies.get(&enemy_id)?;
        let base = self.enemy_image(assets, art, &art.png, position)?;
        let mut pieces = Vec::new();
        if let Some(overlay) = self.enemy_overlays.get(&enemy_id) {
            for piece in &overlay.pieces {
                if !piece.enabled || piece.placements.is_empty() {
                    continue;
                }
                let Some(initial_path) = piece.initial_png.as_ref() else {
                    godot_error!("battle enemy {enemy_id} overlay piece has no initial frame");
                    return None;
                };
                if piece.frames.len() != piece.durations.len() || piece.frames.is_empty() {
                    godot_error!(
                        "battle enemy {enemy_id} overlay piece has {} frames and {} durations",
                        piece.frames.len(),
                        piece.durations.len()
                    );
                    return None;
                }
                let initial = self.enemy_image(assets, art, initial_path, position)?;
                let frames = piece
                    .frames
                    .iter()
                    .map(|frame| self.enemy_image(assets, art, &frame.png, position))
                    .collect::<Option<Vec<_>>>()?;
                pieces.push(AnimationPiece {
                    initial,
                    frames,
                    durations: piece.durations.clone(),
                    placements: piece.placements.clone(),
                });
            }
        }
        let attack = self.enemy_attack_animation(assets, art, enemy_id, position)?;
        EnemyAnimation::new(base, pieces, attack, initial_phase_ticks)
    }

    fn enemy_attack_animation(
        &self,
        assets: &PackAssets,
        art: &EnemyArt,
        enemy_id: u16,
        position: u8,
    ) -> Option<Option<AttackAnimation>> {
        let Some(entry) = self.enemy_attacks.get(&enemy_id) else {
            return Some(None);
        };
        if entry.status != "exact" || entry.frames.is_empty() {
            return Some(None);
        }
        let Some(origin) = entry.origin_pixels else {
            godot_error!("battle enemy {enemy_id} attack art has no canvas origin");
            return None;
        };
        let mut textures = Vec::with_capacity(entry.frames.len());
        let mut high_textures = Vec::with_capacity(entry.frames.len());
        for (expected_index, frame) in entry.frames.iter().enumerate() {
            if frame.index != expected_index || frame.duration == 0 {
                godot_error!("battle enemy {enemy_id} attack frame index/timing is malformed");
                return None;
            }
            let image = self.enemy_image_with_palette(
                assets,
                art,
                &frame.low_priority_png,
                position,
                Some(entry),
            )?;
            textures.push(ImageTexture::create_from_image(&image)?);
            let high = self.enemy_image_with_palette(
                assets,
                art,
                &frame.high_priority_png,
                position,
                Some(entry),
            )?;
            high_textures.push(ImageTexture::create_from_image(&high)?);
        }
        let runtime = &entry.movement.runtime;
        let initial = if entry.movement.status == "exact" {
            runtime.initial_offset_pixels
        } else {
            [0, 0]
        };
        Some(Some(AttackAnimation {
            frames: textures,
            high_frames: high_textures,
            origin_pixels: Vector2i::new(origin[0], origin[1]),
            initial_offset_pixels: Vector2i::new(initial[0], initial[1]),
            step_pixels: Vector2i::new(runtime.step_pixels[0], runtime.step_pixels[1]),
            limit_offset_pixels: runtime
                .limit_offset_pixels
                .map(|limit| Vector2i::new(limit[0], limit[1])),
        }))
    }

    fn enemy_image(
        &self,
        assets: &PackAssets,
        art: &EnemyArt,
        relative_path: &str,
        position: u8,
    ) -> Option<Gd<Image>> {
        self.enemy_image_with_palette(assets, art, relative_path, position, None)
    }

    fn enemy_image_with_palette(
        &self,
        assets: &PackAssets,
        art: &EnemyArt,
        relative_path: &str,
        position: u8,
        attack: Option<&EnemyAttackArtEntry>,
    ) -> Option<Gd<Image>> {
        let line = attack
            .and_then(|attack| attack.palette_line)
            .unwrap_or_else(|| enemy_cram_line(position));
        let mut palette = assemble_enemy_palette(&art.palette_words, line, &self.enemy_palette)?;
        if let Some(attack) = attack {
            for (&index, &word) in &attack.palette_overrides {
                *palette.get_mut(index)? = word;
            }
        }
        let source_palette = assemble_enemy_palette(&art.palette_words, 1, &self.enemy_palette)?;
        let mut image = assets.load_image(relative_path)?;
        image.convert(Format::RGBA8);

        let (width, height) = (image.get_width(), image.get_height());
        let mut data = image.get_data();
        let unresolved = recolor_enemy_rgba(data.as_mut_slice(), &source_palette, &palette);
        image.set_data(width, height, false, Format::RGBA8, &data);
        if unresolved {
            godot_error!(
                "battle art: {relative_path} contains a pixel outside its declared CRAM palette"
            );
        }
        Some(image)
    }

    pub(crate) fn character_texture(
        &self,
        assets: &PackAssets,
        character_id: u8,
        pose: u8,
    ) -> Option<Gd<ImageTexture>> {
        // Runtime character ids are zero-based; the art extractor's ids are
        // one-based because they index the retail fighter blocks.
        let art = self.characters.get(&character_id.checked_add(1)?)?;
        assets.load_texture(art.poses.get(&pose)?)
    }
}

/// Bit 7 set selects the `$40` palette-table offset, CRAM line 2. Clear is
/// the `$20` offset, CRAM line 1 (`Palette_Table_Buffer` is line 0 at `$00`).
pub(crate) const fn enemy_cram_line(position: u8) -> u8 {
    if position & 0x80 != 0 { 2 } else { 1 }
}

/// Assembles the sixteen CRAM words the enemy body sees for one slot.
pub(crate) fn assemble_enemy_palette(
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
        *colors.get_mut(layout.first_table_index + offset)? = word;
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
        let rgba = psiv_frame::battle::tile_rgba(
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
        let Some(pack) = crate::test_support::runtime_pack() else {
            return;
        };
        let art = BattleArt::load(&PackAssets::base_dir(&pack)).expect("retail battle art loads");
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
    fn igglanova_boss_uses_pack_positions_palette_and_event_background() {
        let Some(pack) = crate::test_support::runtime_pack() else {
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

        let art = BattleArt::load(&PackAssets::base_dir(&pack)).expect("retail battle art loads");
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
