//! `battle/`: the port of [retired battle_pack](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/battle_pack.py), which owns the reasons
//! for each file's shape (#216, slice 6). This slice writes the enemies, the
//! formations, the level tables, the abilities, the characters with their
//! STATUS portraits, the equipment, the enemy animations and the first of the
//! battle art; the rest of `battle/art/` follows.

mod abilities;
pub mod animations;
mod art;
mod characters;
mod combos;
mod enemies;
mod equipment;
mod formations;
#[cfg(test)]
mod image_tests;
mod levels;
mod names;
mod rules;
mod status_portraits;
#[cfg(test)]
mod tests;

use std::path::Path;

use crate::json::Json;
use crate::{PackError, Rom};

/// `_range`: `{"min": .., "max": ..}`, null for no values.
fn range(values: impl Iterator<Item = u64> + Clone) -> Json {
    Json::object()
        .with("min", values.clone().min())
        .with("max", values.max())
}

fn manifest_entry(path: &str, sha256: String) -> Json {
    Json::object().with("file", path).with("sha256", sha256)
}

/// `battle/enemies.json`, `battle/formations.json`, `battle/levels.json`,
/// `battle/abilities.json`, `battle/characters.json` with
/// `battle/status_portraits/`, `battle/equipment.json` and
/// `battle/enemy_animations.json`, and [`art`]'s part of `battle/art/`.
pub fn build(rom: &Rom, root: &Path) -> Result<Json, PackError> {
    let data = rom.bytes();
    let decodes = rom.decodes();
    let display = names::display_names(rom)?;
    let enemy_names = display.get("enemies").cloned().unwrap_or_default();

    let enemies = enemies::build(data, &enemy_names)?;
    let enemies_sha = crate::write_typed(root, "battle/enemies.json", &enemies)?;

    let enemy_animations = animations::build(data, &enemy_names)?;
    let animations_sha =
        crate::write_json(root, "battle/enemy_animations.json", &enemy_animations)?;

    let abilities = abilities::build(data, &display)?;
    let abilities_sha = crate::write_typed(root, "battle/abilities.json", &abilities)?;

    let formations = formations::build(data, decodes)?;
    let formations_sha = crate::write_typed(root, "battle/formations.json", &formations)?;

    let levels = levels::build(data)?;
    let levels_sha = crate::write_typed(root, "battle/levels.json", &levels)?;

    let rules = rules::read_rules(data)?;
    let types = rules::type_rules(&rules)?;
    let items = equipment::read_items(data)?;
    let empty = names::Display::new();
    let table = |key: &str| display.get(key).unwrap_or(&empty);
    let equipment = equipment::build(&items, &rules, &types, table("items"))?;
    let equipment_sha = crate::write_typed(root, "battle/equipment.json", &equipment)?;

    let init = rules::read_char_init(data)?;
    let seated = status_portraits::write(data, decodes, root)?
        .into_iter()
        .enumerate()
        .map(|(id, portrait)| Ok((status_portraits::age(data, id)?, portrait)))
        .collect::<Result<Vec<_>, PackError>>()?;
    let portrait_count = seated.len();
    let names = characters::Names {
        characters: table("characters"),
        professions: table("professions"),
        techniques: table("techniques"),
        skills: table("skills"),
        items: table("items"),
    };
    let characters = characters::build(data, &init, &rules, &types, &items, &names, &seated)?;
    let characters_sha = crate::write_typed(root, "battle/characters.json", &characters)?;

    let art = art::build(data, decodes, rom.sha256(), root, &enemy_animations)?;

    let mut routines = Json::object();
    for name in ["equip", "attack", "derived_stats", "elements"] {
        routines.insert(name, equipment.rules.at(&[name, "routine"])?.clone());
    }
    let derived = equipment
        .rules
        .at(&["derived_stats", "passes"])?
        .items()?
        .iter()
        .map(|pass| pass.at(&["stat"]).cloned())
        .collect::<Result<Vec<_>, _>>()?;

    let files = Json::object()
        .with(
            "enemies",
            manifest_entry("battle/enemies.json", enemies_sha).with("count", enemies.count),
        )
        .with(
            "formations",
            manifest_entry("battle/formations.json", formations_sha)
                .with("count", formations.formation_count)
                .with("boss_count", formations.boss_formation_count)
                .with(
                    "encounter_groups",
                    formations.encounter_groups.inner.group_count,
                )
                .with("inline_count", formations.inline_formations.len()),
        )
        .with(
            "levels",
            manifest_entry("battle/levels.json", levels_sha)
                .with("characters", levels.character_count)
                .with("records", levels.total_records),
        )
        .with(
            "abilities",
            manifest_entry("battle/abilities.json", abilities_sha)
                .with("techniques", abilities.counts.techniques)
                .with("skills", abilities.counts.skills)
                .with("enemy_skills", abilities.counts.enemy_skills)
                .with("item_effects", abilities.counts.item_effects)
                .with("combos", abilities.counts.combos),
        )
        .with(
            "characters",
            manifest_entry("battle/characters.json", characters_sha)
                .with("count", characters.count)
                .with("portrait_png_count", portrait_count),
        )
        .with(
            "equipment",
            manifest_entry("battle/equipment.json", equipment_sha)
                .with("count", equipment.count)
                .with("equippable", equipment.equippable_count),
        )
        .with(
            "enemy_animations",
            manifest_entry("battle/enemy_animations.json", animations_sha)
                .with("count", enemy_animations.at(&["count"])?.clone())
                .with(
                    "exact_sfx",
                    enemy_animations.at(&["census", "exact_sfx"])?.clone(),
                )
                .with(
                    "generic_sfx",
                    enemy_animations.at(&["census", "generic_sfx"])?.clone(),
                ),
        );

    let census = Json::object()
        .with("enemies", enemies.census)
        .with("formations", formations.census)
        .with("levels", levels.census)
        .with("abilities", abilities.census)
        .with("characters", characters.census)
        .with("equipment", equipment.census)
        .with(
            "enemy_animations",
            enemy_animations.at(&["census"])?.clone(),
        );

    let fragment = Json::object()
        .with("directory", "battle")
        .with("files", files)
        .with("ability_effects", abilities.effects.to_json())
        .with(
            "equipment_rules",
            Json::object()
                .with("routines", routines)
                .with(
                    "max_equippable_type",
                    equipment
                        .rules
                        .at(&["equip", "max_equippable_type"])?
                        .clone(),
                )
                .with(
                    "weapon_types",
                    equipment.rules.at(&["attack", "weapon_types"])?.clone(),
                )
                .with(
                    "multi_target_types",
                    equipment
                        .rules
                        .at(&["attack", "multi_target_types"])?
                        .clone(),
                )
                .with("derived_stats", Json::Array(derived)),
        )
        .with("census", census)
        .with("art", art);
    Ok(Json::object().with("battle", fragment))
}
