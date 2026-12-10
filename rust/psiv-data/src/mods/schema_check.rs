//! PSIV's typed pack tables for serde-driven unknown-field verification.
//!
//! Instead of maintaining hand-written field allowlists that drift from
//! `psiv-data`'s Rust types, the engine compares the paths serde ignores
//! ([`kit_pack::ignored_paths`]) in a patched table against the unmodified
//! base table. This module says which `psiv-data` type reads which pack file
//! (fed to the engine through [`super::hooks`]) and checks newly added records.

use kit_pack::ignored_paths;
use serde::Deserialize as _;
use serde_json::Value;
use std::collections::BTreeSet;

use super::tables::{MAPS_JSON, SPRITES_JSON};

/// Validates a brand-new additive map JSON (`patches/maps/<id>_<symbol>.json`)
/// against `MapRecord`, rejecting missing required fields and unknown fields.
pub(crate) fn validate_new_map_record(rel_file: &str, record: &Value) -> Result<(), String> {
    let ignored = ignored_paths::<crate::map::MapRecord>(record)
        .map_err(|err| format!("invalid additive map `{rel_file}`: {err}"))?;
    if let Some(unknown) = ignored.into_iter().next() {
        return Err(format!(
            "additive map `{rel_file}`: unknown field `{unknown}` (not in schema for `{rel_file}`)"
        ));
    }
    Ok(())
}

/// Verifies that one newly added record in an additive-capable ID-keyed table
/// satisfies its full `psiv-data` Rust `Deserialize` schema (all required fields
/// present, valid types/ranges, and zero unknown fields).
///
/// Errors explicitly name the table, record ID, and offending field.
pub(crate) fn validate_added_record(
    rel_file: &str,
    table_schema_path: &[&str],
    table_label: &str,
    key_field: &str,
    id_key: &str,
    record: &Value,
) -> Result<(), String> {
    let check_typed = |res: Result<BTreeSet<String>, String>| -> Result<(), String> {
        let ignored =
            res.map_err(|err| format!("{table_label}: added record {key_field}={id_key}: {err}"))?;
        if let Some(unknown) = ignored.into_iter().next() {
            return Err(format!(
                "{table_label}: added record {key_field}={id_key}: unknown field `{unknown}` (not in schema for `{rel_file}`)"
            ));
        }
        Ok(())
    };

    match (rel_file, table_schema_path) {
        ("battle/enemies.json", ["enemies"]) => {
            check_typed(ignored_paths::<crate::battle::Enemy>(record))
        }
        ("battle/enemy_animations.json", ["animations"]) => {
            check_typed(ignored_paths::<crate::battle::EnemyAnimation>(record))
        }
        ("battle/equipment.json", ["items"]) => {
            check_typed(ignored_paths::<crate::battle::Equipment>(record))
        }
        ("dialogue/trees.json", ["trees"]) => {
            check_typed(ignored_paths::<crate::dialogue::DialogueTree>(record))
        }
        ("dialogue/trees.json", ["trees", "*", "entries"]) => {
            check_typed(ignored_paths::<crate::dialogue::DialogueEntry>(record))
        }
        ("dialogue/portraits.json", ["portraits"]) => {
            check_typed(ignored_paths::<crate::dialogue::Portrait>(record))
        }
        ("battle/formations.json", ["formations"]) => {
            check_typed(ignored_paths::<crate::battle::Formation>(record))?;
            if record
                .get("event_battle_index")
                .is_some_and(|v| !v.is_null())
            {
                return Err(format!(
                    "{table_label}: added record {key_field}={id_key}: normal formations must not set `event_battle_index`"
                ));
            }
            Ok(())
        }
        ("battle/formations.json", ["boss_formations"]) => {
            check_typed(ignored_paths::<crate::battle::Formation>(record))?;
            if record.get("id").is_some_and(|v| !v.is_null()) {
                return Err(format!(
                    "{table_label}: added record {key_field}={id_key}: boss formations must not set `id`"
                ));
            }
            Ok(())
        }
        ("shops.json", ["inventories"]) => {
            check_typed(ignored_paths::<crate::shops::ShopInventory>(record))
        }
        ("shops.json", ["inns"]) => check_typed(ignored_paths::<crate::shops::InnRecord>(record)),
        ("shops.json", ["counters"]) => {
            check_typed(ignored_paths::<crate::shops::ShopCounter>(record))
        }
        ("presentation/panels.json", ["panels"]) => {
            check_typed(ignored_paths::<crate::presentation::PanelRecord>(record))
        }
        (file, ["sheets"]) if SPRITES_JSON.matches(file) => {
            check_typed(ignored_paths::<crate::sprites::Sheet>(record))?;
            if let Ok(sheet) = crate::sprites::Sheet::deserialize(record)
                && let Some(unknown) = sheet.research.keys().next()
            {
                return Err(format!(
                    "{table_label}: added record {key_field}={id_key}: unknown field `{unknown}` (not in schema for `{rel_file}`)"
                ));
            }
            Ok(())
        }
        (file, ["npcs"]) if MAPS_JSON.matches(file) => {
            check_typed(ignored_paths::<crate::map::Npc>(record))
        }
        (file, ["warps"]) if MAPS_JSON.matches(file) => {
            check_typed(ignored_paths::<crate::map::Warp>(record))
        }
        (file, ["treasure_chests"]) if MAPS_JSON.matches(file) => {
            check_typed(ignored_paths::<crate::map::Treasure>(record))
        }
        (file, ["interaction_areas"]) if MAPS_JSON.matches(file) => {
            check_typed(ignored_paths::<crate::map::InteractionArea>(record))
        }
        (file, ["custom_triggers"]) if MAPS_JSON.matches(file) => {
            check_typed(ignored_paths::<crate::map::DataMapTrigger>(record))
        }
        _ => Ok(()),
    }
}

/// Single-owner registry of every patchable `psiv-data` pack table.
///
/// Shared between runtime unknown-field checking ([`collect_ignored_for_file`])
/// and JSON Schema generation ([`super::schema_gen`]) so adding or renaming a
/// pack table updates both in lockstep.
macro_rules! for_each_patchable_table {
    ($cb:ident) => {
        $cb!(
            exact: [
                ("battle/enemies.json", "patches/battle/enemies.schema.json", crate::battle::EnemiesFile),
                ("battle/equipment.json", "patches/battle/equipment.schema.json", crate::battle::EquipmentFile),
                ("battle/characters.json", "patches/battle/characters.schema.json", crate::battle::CharactersFile),
                ("battle/abilities.json", "patches/battle/abilities.schema.json", crate::battle::AbilitiesFile),
                ("battle/formations.json", "patches/battle/formations.schema.json", crate::battle::FormationsFile),
                ("battle/levels.json", "patches/battle/levels.schema.json", crate::battle::LevelsFile),
                ("battle/enemy_animations.json", "patches/battle/enemy_animations.schema.json", crate::battle::EnemyAnimationsFile),
                ("battle/art/backgrounds.json", "patches/battle/art/backgrounds.schema.json", crate::battle::backgrounds::File),
                ("battle/art/characters.json", "patches/battle/art/characters.schema.json", crate::battle::CharacterArtFile),
                ("battle/art/command_ui.json", "patches/battle/art/command_ui.schema.json", crate::battle::CommandUiArt),
                ("battle/art/damage_digits.json", "patches/battle/art/damage_digits.schema.json", crate::battle::DamageDigitArt),
                ("battle/art/enemies.json", "patches/battle/art/enemies.schema.json", crate::battle::EnemyArtFile),
                ("battle/art/enemy_attacks.json", "patches/battle/art/enemy_attacks.schema.json", crate::battle::EnemyAttackArtFile),
                ("battle/art/enemy_overlays.json", "patches/battle/art/enemy_overlays.schema.json", crate::battle::EnemyOverlayFile),
                ("battle/art/fusion.json", "patches/battle/art/fusion.schema.json", crate::battle::FusionArt),
                ("dialogue/trees.json", "patches/dialogue/trees.schema.json", crate::dialogue::TreeFile),
                ("dialogue/font.json", "patches/dialogue/font.schema.json", crate::dialogue::FontFile),
                ("dialogue/portraits.json", "patches/dialogue/portraits.schema.json", crate::dialogue::PortraitFile),
                ("dialogue/window.json", "patches/dialogue/window.schema.json", crate::dialogue::WindowFile),
                ("shops.json", "patches/shops.schema.json", crate::shops::ShopData),
                ("sound/index.json", "patches/sound/index.schema.json", crate::sound::schema::IndexFile),
                ("sound/driver.json", "patches/sound/driver.schema.json", crate::sound::schema::DriverFile),
                ("sound/music.json", "patches/sound/music.schema.json", crate::sound::schema::MusicFile),
                ("sound/sfx.json", "patches/sound/sfx.schema.json", crate::sound::schema::SfxFile),
                ("game_start.json", "patches/game_start.schema.json", crate::new_game::File),
                ("guild/guild.json", "patches/guild/guild.schema.json", crate::guild::GuildJson),
                ("fifth/fifth.json", "patches/fifth/fifth.schema.json", crate::fifth::FifthJson),
                ("travel.json", "patches/travel.schema.json", crate::travel::TravelData),
                ("ship_menu/ship_menu.json", "patches/ship_menu/ship_menu.schema.json", crate::ship_menu::ShipMenuJson),
                ("title/sound_test.json", "patches/title/sound_test.schema.json", crate::sound_test::SoundTestFile),
                ("title/palette_cycle.json", "patches/title/palette_cycle.schema.json", crate::title::TitlePaletteCycleFile),
                ("presentation/panels.json", "patches/presentation/panels.schema.json", crate::presentation::File),
                ("presentation/credits.json", "patches/presentation/credits.schema.json", crate::EndingCreditsAssets),
            ],
            maps: ("maps/010_Piata.json", "patches/map.schema.json", crate::map::MapRecord),
            sprites: ("sprites/party.json", "patches/sprite.schema.json", crate::sprites::SheetFile),
        )
    };
}
pub(crate) use for_each_patchable_table;

/// Whether `rel_file` is a pack table: a path the patch schema check reads
/// with one of `psiv-data`'s record types.
pub(crate) fn is_patchable_table(rel_file: &str) -> bool {
    macro_rules! known {
        (
            exact: [ $( ($pack:literal, $schema:literal, $ty:ty) ),+ $(,)? ],
            maps: ($map_sample:literal, $map_schema:literal, $map_ty:ty),
            sprites: ($sprite_sample:literal, $sprite_schema:literal, $sprite_ty:ty),
        ) => {
            matches!(rel_file, $( $pack )|+ | "manifest.json")
                || MAPS_JSON.matches(rel_file)
                || SPRITES_JSON.matches(rel_file)
        };
    }
    for_each_patchable_table!(known)
}

pub(super) fn collect_ignored_for_file(
    rel_file: &str,
    value: &Value,
) -> Option<Result<BTreeSet<String>, String>> {
    macro_rules! dispatch {
        (
            exact: [ $( ($pack:literal, $schema:literal, $ty:ty) ),+ $(,)? ],
            maps: ($map_sample:literal, $map_schema:literal, $map_ty:ty),
            sprites: ($sprite_sample:literal, $sprite_schema:literal, $sprite_ty:ty),
        ) => {
            match rel_file {
                $( $pack => Some(ignored_paths::<$ty>(value)), )+
                "manifest.json" => Some(ignored_paths::<crate::manifest::Manifest>(value)),
                file if MAPS_JSON.matches(file) => Some(ignored_paths::<$map_ty>(value)),
                file if SPRITES_JSON.matches(file) => Some(ignored_paths::<$sprite_ty>(value)),
                _ => None,
            }
        };
    }
    for_each_patchable_table!(dispatch)
}

/// Captures keys absorbed by `#[serde(flatten)]` structs (`SheetFile`/`Sheet`
/// `research` maps and `InlineFormation`) that bypass `deserialize_ignored_any`.
pub(super) fn collect_flatten_keys(rel_file: &str, value: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if SPRITES_JSON.matches(rel_file)
        && let Ok(file) = crate::sprites::SheetFile::deserialize(value)
    {
        for key in file.research.keys() {
            out.insert(key.clone());
        }
        for (i, sheet) in file.sheets.iter().enumerate() {
            for key in sheet.research.keys() {
                out.insert(format!("sheets[{i}].{key}"));
            }
        }
        for (pi, pv) in file.palette_variants.iter().enumerate() {
            for (si, sheet) in pv.sheets.iter().enumerate() {
                for key in sheet.research.keys() {
                    out.insert(format!("palette_variants[{pi}].sheets[{si}].{key}"));
                }
            }
        }
    } else if rel_file == "battle/formations.json"
        && let Some(arr) = value.get("inline_formations").and_then(Value::as_array)
    {
        const INLINE_FORMATION_KEYS: &[&str] = &[
            "label",
            "rom_offset",
            "loaded_by",
            "id",
            "event_battle_index",
            "ambush_chance",
            "run_chance",
            "can_run",
            "drop_rate",
            "drop_item",
            "count",
            "count_matches_entries",
            "enemies",
        ];
        for (i, item) in arr.iter().enumerate() {
            if let Some(obj) = item.as_object() {
                for key in obj.keys() {
                    if !INLINE_FORMATION_KEYS.contains(&key.as_str()) {
                        out.insert(format!("inline_formations[{i}].{key}"));
                    }
                }
            }
        }
    }
    out
}
