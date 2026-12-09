//! `battle/art/`: the port of [retired battle_art_pack](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/battle_art_pack.py) and the
//! modules it calls, which own the reasons for each file (#216, slice 6e).
//! This part writes the command-window and damage-number tiles, the Fusion
//! frames, the enemy bodies, their overlays and attack sheets, the character
//! poses and the backgrounds.

mod attacks;
mod backgrounds;
mod characters;
pub(super) mod enemies;
mod fusion;
mod overlays;
mod tiles;
mod vehicle_panels;

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::json::Json;
use crate::{PackError, gfx};

/// `ENEMY_PALETTE_TABLE`: eleven colour words per enemy, 22 bytes apart.
pub const ENEMY_PALETTE_TABLE: usize = 0x27FFA2;
pub const ENEMY_PALETTE_STRIDE: usize = 22;
pub const ENEMY_PALETTE_COLORS: usize = 11;
pub const ENEMY_PALETTE_FIRST_INDEX: usize = 3;
/// `loc_10ED4`: `move.w #$EEE,(a1)+` / `clr.w (a1)+` before the copy.
pub const ENEMY_FIXED_COLORS: [(usize, u16); 2] = [(1, 0x0EEE), (2, 0x0000)];
/// `UI_COLOR_14`: written to lines 0, 1 and 2.
pub const UI_COLOR_14: u16 = 0x0600;
pub const TRANSPARENT_INDEX: usize = 0;
pub const LINE_DEPENDENT_INDEX: usize = 15;

/// `UI_COLOR_SITES`: the colours `loc_7634` writes as instruction
/// immediates (ROM offset, CRAM line, colour index, value), checked before
/// they are believed (`characters::verify_ui_colors`).
pub const UI_COLOR_SITES: [(usize, usize, usize, u16); 3] = [
    (0x007672, 0, 15, 0x02CE),
    (0x007678, 1, 15, 0x0CC4),
    (0x00767E, 2, 15, 0x062E),
];

/// `enemy_palette_words`: the eleven words `loc_27FFA2` holds for an enemy.
pub fn enemy_palette_words(rom: &[u8], enemy_id: usize) -> Result<Vec<u16>, PackError> {
    let at = ENEMY_PALETTE_TABLE + enemy_id * ENEMY_PALETTE_STRIDE;
    let raw = rom.get(at..at + ENEMY_PALETTE_COLORS * 2).ok_or_else(|| {
        PackError(format!(
            "enemy palette 0x{enemy_id:02X} at 0x{at:06X} (+{}) runs past the end of the ROM",
            ENEMY_PALETTE_COLORS * 2
        ))
    })?;
    Ok(raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_be_bytes(*pair))
        .collect())
}

/// `enemy_palette`: the sixteen colours an enemy's CRAM line holds, with the
/// transparent index and the line-dependent one left black.
pub fn enemy_palette(rom: &[u8], enemy_id: usize) -> Result<Vec<[u8; 3]>, PackError> {
    let mut words = [0u16; 16];
    for (index, value) in ENEMY_FIXED_COLORS {
        words[index] = value;
    }
    for (i, word) in enemy_palette_words(rom, enemy_id)?.into_iter().enumerate() {
        words[ENEMY_PALETTE_FIRST_INDEX + i] = word;
    }
    words[14] = UI_COLOR_14;
    let mut colors = gfx::palette_words_rgb(&words);
    colors[TRANSPARENT_INDEX] = [0, 0, 0];
    colors[LINE_DEPENDENT_INDEX] = [0, 0, 0];
    Ok(colors)
}

pub use crate::gfx::compose;

/// Create `relative_dir` under `root` once before parallel workers write files into it.
pub(super) fn ensure_dir(root: &Path, relative_dir: &str) -> Result<(), PackError> {
    let path = root.join(relative_dir);
    std::fs::create_dir_all(&path)
        .map_err(|e| PackError(format!("cannot create {}: {e}", path.display())))
}

/// Map `work` over `items` across up to `workers` threads, returning outputs in
/// exact input order. The first failure stops unclaimed items from starting.
pub(super) fn par_map<T, R, F>(items: &[T], workers: usize, work: F) -> Result<Vec<R>, PackError>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> Result<R, PackError> + Sync,
{
    let workers = workers.clamp(1, items.len().max(1));
    if workers <= 1 || items.len() <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let failure: Mutex<Option<PackError>> = Mutex::new(None);
    let results: Mutex<Vec<(usize, R)>> = Mutex::new(Vec::with_capacity(items.len()));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(index) else {
                        break;
                    };
                    match work(item) {
                        Ok(out) => results
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push((index, out)),
                        Err(error) => {
                            stop.store(true, Ordering::Relaxed);
                            failure
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .get_or_insert(error);
                        }
                    }
                }
            });
        }
    });
    if let Some(error) = failure.into_inner().unwrap_or_else(PoisonError::into_inner) {
        return Err(error);
    }
    let mut results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    results.sort_by_key(|(index, _)| *index);
    Ok(results.into_iter().map(|(_, value)| value).collect())
}

/// Serialize, validate against the runtime schema `T`, and write a JSON file.
fn write_checked<T: serde::de::DeserializeOwned>(
    root: &Path,
    relative: &str,
    value: &mut Json,
) -> Result<String, PackError> {
    if value.get("format_version").is_none() {
        value.insert("format_version", crate::PACK_FORMAT_VERSION);
    }
    let bytes = crate::json::pack_bytes(value);
    serde_json::from_slice::<T>(&bytes)
        .map_err(|error| PackError(format!("{relative} does not read back: {error}")))?;
    crate::write_file(root, relative, &bytes)?;
    Ok(crate::rom::sha256(&bytes))
}

/// `ENEMY_CRAM_LINES` (from retired `psiv_tools.battle_art`): the lines an enemy body
/// draws with.
const ENEMY_CRAM_LINES: [u8; 2] = [1, 2];

/// One `files` entry: the index, its digest and count, and its PNGs.
fn file_entry(
    root: &Path,
    name: &str,
    sha: String,
    count: Json,
    pngs: Option<&str>,
) -> Result<Json, PackError> {
    let entry = Json::object()
        .with("file", name)
        .with("sha256", sha)
        .with("count", count);
    Ok(match pngs {
        Some(directory) => {
            let (files, bytes) = crate::png_census(root, directory)?;
            entry
                .with("png_directory", directory)
                .with("png_count", files)
                .with("png_bytes", bytes)
        }
        None => entry.with("png_count", 0u8),
    })
}

/// `battle/art/command_ui.json`, `battle/art/damage_digits.json`,
/// `battle/art/fusion.json`, `battle/art/enemies.json`,
/// `battle/art/characters.json`, `battle/art/backgrounds.json`,
/// `battle/art/enemy_overlays.json` and `battle/art/enemy_attacks.json`
/// (drawn from `enemy_animations`, the file this pack writes beside it), each
/// index with its PNGs.
pub fn build(
    rom: &[u8],
    decodes: &crate::decode::Decodes,
    rom_sha256: &str,
    root: &Path,
    enemy_animations: &Json,
) -> Result<Json, PackError> {
    let workers = crate::default_workers();
    let enemy_workers = (workers / 4).max(1);
    let overlay_workers = (workers / 3).max(1);
    let attack_workers = (workers / 2).max(1);
    let (
        (command_ui, command_ui_sha),
        (digits, digits_sha),
        (fusion, fusion_sha),
        (enemies, enemies_sha),
        (characters, characters_sha),
        (backgrounds, backgrounds_sha),
        (overlays, overlays_sha),
        (attacks, attacks_sha),
    ) = std::thread::scope(|scope| -> Result<_, PackError> {
        let command_ui = scope.spawn(|| -> Result<_, PackError> {
            let mut value = tiles::command_ui(rom, decodes)?;
            let sha = write_checked::<psiv_data::CommandUiArt>(
                root,
                "battle/art/command_ui.json",
                &mut value,
            )?;
            Ok((value, sha))
        });
        let digits = scope.spawn(|| -> Result<_, PackError> {
            let mut value = tiles::damage_digits(decodes)?;
            let sha = write_checked::<psiv_data::DamageDigitArt>(
                root,
                "battle/art/damage_digits.json",
                &mut value,
            )?;
            Ok((value, sha))
        });
        let fusion = scope.spawn(|| -> Result<_, PackError> {
            let mut value = fusion::write(rom, decodes, root)?;
            let sha =
                write_checked::<psiv_data::FusionArt>(root, "battle/art/fusion.json", &mut value)?;
            Ok((value, sha))
        });
        let characters = scope.spawn(|| -> Result<_, PackError> {
            let mut value = characters::write(rom, root)?;
            let sha = write_checked::<psiv_data::CharacterArtFile>(
                root,
                "battle/art/characters.json",
                &mut value,
            )?;
            Ok((value, sha))
        });
        let backgrounds = scope.spawn(|| -> Result<_, PackError> {
            let mut value = backgrounds::write(rom, decodes, root)?;
            let sha = write_checked::<psiv_data::BackgroundArtFile>(
                root,
                "battle/art/backgrounds.json",
                &mut value,
            )?;
            Ok((value, sha))
        });
        let enemies = scope.spawn(|| -> Result<_, PackError> {
            let mut value = enemies::write(rom, decodes, root, enemy_workers)?;
            let sha = write_checked::<psiv_data::EnemyArtFile>(
                root,
                "battle/art/enemies.json",
                &mut value,
            )?;
            Ok((value, sha))
        });
        let overlays = scope.spawn(|| -> Result<_, PackError> {
            let mut value = overlays::write(rom, decodes, rom_sha256, root, overlay_workers)?;
            let sha = write_checked::<psiv_data::EnemyOverlayFile>(
                root,
                "battle/art/enemy_overlays.json",
                &mut value,
            )?;
            Ok((value, sha))
        });
        let attacks = (|| -> Result<_, PackError> {
            let mut value = attacks::write(rom, decodes, root, enemy_animations, attack_workers)?;
            let sha = write_checked::<psiv_data::EnemyAttackArtFile>(
                root,
                "battle/art/enemy_attacks.json",
                &mut value,
            )?;
            Ok((value, sha))
        })();

        let join =
            |name: &str,
             handle: std::thread::ScopedJoinHandle<'_, Result<(Json, String), PackError>>|
             -> Result<(Json, String), PackError> {
                handle
                    .join()
                    .map_err(|_| PackError(format!("battle art emitter {name} panicked")))?
            };
        Ok((
            join("command_ui", command_ui)?,
            join("damage_digits", digits)?,
            join("fusion", fusion)?,
            join("enemies", enemies)?,
            join("characters", characters)?,
            join("backgrounds", backgrounds)?,
            join("enemy_overlays", overlays)?,
            attacks?,
        ))
    })?;

    let files = Json::object()
        .with(
            "enemies",
            file_entry(
                root,
                "battle/art/enemies.json",
                enemies_sha,
                enemies.at(&["count"])?.clone(),
                Some("battle/art/enemies"),
            )?,
        )
        .with(
            "characters",
            file_entry(
                root,
                "battle/art/characters.json",
                characters_sha,
                characters.at(&["count"])?.clone(),
                Some("battle/art/characters"),
            )?,
        )
        .with(
            "backgrounds",
            file_entry(
                root,
                "battle/art/backgrounds.json",
                backgrounds_sha,
                backgrounds.at(&["count"])?.clone(),
                Some("battle/art/backgrounds"),
            )?,
        )
        .with(
            "enemy_overlays",
            file_entry(
                root,
                "battle/art/enemy_overlays.json",
                overlays_sha,
                overlays.at(&["piece_count"])?.clone(),
                Some("battle/art/enemy_overlays"),
            )?,
        )
        .with(
            "command_ui",
            file_entry(
                root,
                "battle/art/command_ui.json",
                command_ui_sha,
                command_ui.at(&["tile_count"])?.clone(),
                None,
            )?,
        )
        .with(
            "damage_digits",
            file_entry(
                root,
                "battle/art/damage_digits.json",
                digits_sha,
                digits.at(&["tile_count"])?.clone(),
                None,
            )?,
        )
        .with(
            "fusion",
            file_entry(
                root,
                "battle/art/fusion.json",
                fusion_sha,
                fusion.at(&["count"])?.clone(),
                Some("battle/art/fusion"),
            )?,
        )
        .with(
            "enemy_attacks",
            file_entry(
                root,
                "battle/art/enemy_attacks.json",
                attacks_sha,
                attacks.at(&["count"])?.clone(),
                Some("battle/art/enemy_attacks"),
            )?,
        );
    Ok(Json::object()
        .with("directory", "battle/art")
        .with("files", files)
        .with(
            "census",
            census(
                &enemies,
                &overlays,
                &attacks,
                &characters,
                &backgrounds,
                &command_ui,
                &digits,
            )?,
        )
        .with(
            "note",
            "Body layer plus the additive animated sprite-piece overlay. The overlay census \
             records the 87 static hole cells whose decoded destinations do not fully cover a \
             body.",
        ))
}

/// `emit_battle_art`'s census, read back from the files it describes.
fn census(
    enemies: &Json,
    overlays: &Json,
    attacks: &Json,
    characters: &Json,
    backgrounds: &Json,
    command_ui: &Json,
    digits: &Json,
) -> Result<Json, PackError> {
    let bodies = enemies.at(&["enemies"])?.items()?;
    let complete = bodies
        .iter()
        .filter(|e| e.get("body_complete") == Some(&Json::Bool(true)))
        .count();
    let mut holes = 0;
    let mut formats: std::collections::BTreeMap<String, usize> = Default::default();
    for body in bodies {
        holes += body.at(&["body_holes"])?.int()?;
        let Json::Str(kind) = body.at(&["mapping", "format"])? else {
            return Err(PackError("an enemy mapping format is not text".into()));
        };
        *formats.entry(kind.clone()).or_default() += 1;
    }
    let poses = characters.at(&["characters"])?.items()?;
    let mut per_character = Json::object();
    let mut blobs = 0;
    for entry in poses {
        let Json::Str(symbol) = entry.at(&["symbol"])? else {
            return Err(PackError("a character symbol is not text".into()));
        };
        per_character.insert(symbol.clone(), entry.at(&["pose_count"])?.clone());
        blobs += entry.at(&["art"])?.items()?.len();
    }
    let listed = backgrounds.at(&["backgrounds"])?.items()?;
    let never: Vec<Json> = listed
        .iter()
        .filter(|e| e.get("selectable") != Some(&Json::Bool(true)))
        .map(|e| e.at(&["index"]).cloned())
        .collect::<Result<_, _>>()?;
    let field = backgrounds
        .at(&["selection", "field_map", "indexes"])?
        .items()?;
    let none = field
        .iter()
        .filter(|v| **v == Json::from(backgrounds::NO_BACKGROUND))
        .count();
    Ok(Json::object()
        .with("enemies", enemies.at(&["count"])?.clone())
        .with("body_complete", complete)
        .with("body_holes", bodies.len() - complete)
        .with("total_body_holes", holes)
        .with(
            "enemy_overlay_pieces",
            overlays.at(&["piece_count"])?.clone(),
        )
        .with(
            "enemy_overlay_enabled_pieces",
            overlays.at(&["enabled_piece_count"])?.clone(),
        )
        .with(
            "enemy_overlay_coverage",
            overlays.at(&["coverage"])?.clone(),
        )
        .with("enemy_attack_sheets", attacks.at(&["census"])?.clone())
        .with(
            "enemy_mapping_formats",
            Json::Object(
                formats
                    .into_iter()
                    .map(|(kind, count)| (kind, Json::from(count)))
                    .collect(),
            ),
        )
        .with("enemy_cram_lines", ENEMY_CRAM_LINES.to_vec())
        .with(
            "enemy_body_color_indices",
            enemies
                .at(&["palette_layout", "body_color_indices_used"])?
                .clone(),
        )
        .with("command_ui_tiles", command_ui.at(&["tile_count"])?.clone())
        .with("damage_digit_tiles", digits.at(&["tile_count"])?.clone())
        .with("characters", characters.at(&["count"])?.clone())
        .with("poses", characters.at(&["pose_count"])?.clone())
        .with("poses_per_character", per_character)
        .with(
            "character_palette_variants",
            characters.at(&["palette", "table", "entry_count"])?.clone(),
        )
        .with("character_art_blobs", blobs)
        .with("backgrounds", backgrounds.at(&["count"])?.clone())
        .with(
            "background_art_blobs",
            backgrounds.at(&["distinct_art_blobs"])?.clone(),
        )
        .with("backgrounds_selectable", listed.len() - never.len())
        .with("backgrounds_never_selectable", Json::Array(never))
        .with("background_maps_bound", field.len() - none)
        .with("background_maps_none", none)
        .with(
            "background_event_battles",
            backgrounds
                .at(&["selection", "event_battle", "indexes"])?
                .items()?
                .len(),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_enemy_palette_fixes_its_ui_colours_and_blanks_the_line_dependent_ones() {
        let mut rom = vec![0u8; ENEMY_PALETTE_TABLE + 2 * ENEMY_PALETTE_STRIDE];
        let at = ENEMY_PALETTE_TABLE + ENEMY_PALETTE_STRIDE;
        rom[at..at + 2].copy_from_slice(&0x000Eu16.to_be_bytes());
        let colors = enemy_palette(&rom, 1).unwrap();
        assert_eq!(colors.len(), 16);
        assert_eq!(colors[0], [0, 0, 0]);
        assert_eq!(colors[15], [0, 0, 0]);
        assert_eq!(colors[1], gfx::Color::decode(0x0EEE).rgb());
        assert_eq!(colors[3], gfx::Color::decode(0x000E).rgb());
        assert_eq!(colors[14], gfx::Color::decode(0x0600).rgb());
        assert!(enemy_palette(&rom, 2).is_err());
    }

    #[test]
    fn par_map_preserves_input_order_and_surfaces_errors() {
        let items: Vec<usize> = (0..64).collect();
        for workers in [1, 2, 8] {
            let mapped = par_map(&items, workers, |&n| Ok(n * 3 + 1)).unwrap();
            assert_eq!(mapped, items.iter().map(|&n| n * 3 + 1).collect::<Vec<_>>());
            let err = par_map(&items, workers, |&n| {
                if n == 27 {
                    Err(PackError("boom".into()))
                } else {
                    Ok(n)
                }
            })
            .unwrap_err();
            assert_eq!(err.0, "boom");
        }
    }
}

#[cfg(test)]
mod emission_tests;
