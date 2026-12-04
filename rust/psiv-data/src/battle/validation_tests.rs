//! `BattleFiles::validate`: boss and inline formations answer to the normal
//! formations' shape rules, and every id-keyed table is unique. Each rule is
//! proven against a broken copy of a pack that passes.

use super::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

/// The synthetic pack's battle files, which carry one of most records.
fn synthetic() -> (PathBuf, BattleFiles) {
    let dir = std::env::temp_dir().join(format!(
        "psiv-battle-validate-{}-{}",
        std::process::id(),
        NEXT_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    crate::mods::overlay_tests::write_synthetic_pack(&dir);
    let files = BattleFiles::load(&dir).expect("the synthetic battle files load");
    (dir, files)
}

/// The real pack's battle files, when the pack is present.
fn real() -> Option<(PathBuf, BattleFiles)> {
    let dir = std::env::var_os("PSIV_RUNTIME_PACK").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../runtime-pack"),
        PathBuf::from,
    );
    if !dir.join("battle/enemies.json").is_file() {
        eprintln!("skipping: no runtime pack at {}", dir.display());
        return None;
    }
    let files = BattleFiles::load(&dir).expect("the real battle files load");
    Some((dir, files))
}

fn refused(files: &BattleFiles, dir: &Path, needle: &str) {
    let error = files
        .validate(dir)
        .expect_err("the broken copy must not validate")
        .to_string();
    assert!(error.contains(needle), "expected {needle:?} in: {error}");
}

#[test]
fn boss_and_inline_formations_need_enemies_in_distinct_slots() {
    let (dir, good) = synthetic();
    let mut boss = good.formations.formations[0].clone();
    boss.id = None;
    boss.event_battle_index = Some(0);
    let inline = InlineFormation {
        label: "loc_1A2F4".into(),
        rom_offset: "0x01A2F4".into(),
        loaded_by: "Obj_Test".into(),
        formation: good.formations.formations[0].clone(),
    };
    let mut with = good.clone();
    with.formations.boss_formations.push(boss);
    with.formations.boss_formation_count = 1;
    with.formations.inline_formations.push(inline);
    with.validate(&dir)
        .expect("well-formed boss and inline formations");

    type Break = (fn(&mut Formation), &'static str);
    let breaks: [Break; 4] = [
        (|f| f.enemies.clear(), "empty enemy list"),
        (|f| f.enemies[0].slot = 5, "slot 1..=4"),
        (
            |f| {
                f.count = 2;
                f.enemies.push(f.enemies[0]);
            },
            "unique slots",
        ),
        (|f| f.count = 3, "count"),
    ];
    for (edit, needle) in breaks {
        let mut files = with.clone();
        edit(&mut files.formations.boss_formations[0]);
        refused(&files, &dir, needle);
        let mut files = with.clone();
        edit(&mut files.formations.inline_formations[0].formation);
        refused(&files, &dir, needle);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_equipment_id_listed_twice_is_refused() {
    let (dir, good) = synthetic();
    good.validate(&dir).unwrap();
    let mut files = good.clone();
    files.equipment.items.push(files.equipment.items[0].clone());
    files.equipment.count += 1;
    refused(&files, &dir, "equipment.json");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn level_and_ability_ids_listed_twice_are_refused() {
    fn record<T: serde::de::DeserializeOwned>(json: serde_json::Value) -> T {
        serde_json::from_value(json).unwrap()
    }
    let (dir, good) = synthetic();
    let mut with = good.clone();
    for id in [0, 1] {
        with.levels.characters.push(record(serde_json::json!({
            "character_id": id, "character": "A", "starting_level": 1, "levels": []
        })));
    }
    with.levels.character_count = 2;
    let ability = |id: u16, kind: &str| -> Ability {
        record(serde_json::json!({
            "id": id, "kind": kind, "effect_id": 1, "effect_out_of_range": false
        }))
    };
    let abilities = &mut with.abilities;
    for id in [1, 2] {
        abilities.techniques.push(ability(id, "techniques"));
        abilities.skills.push(ability(id, "skills"));
        abilities.enemy_skills.push(ability(id, "enemy_skills"));
        abilities.item_effects.push(ability(id, "item_effects"));
        abilities.combos.push(record(serde_json::json!({
            "id": id, "display_name": "A", "effect_id": 1, "range": 1,
            "power_or_hit_chance": 0, "resistance_stat": {"id": 7}, "element": {"id": 6},
            "participants": 2, "ordered": false, "setups": [[1, 2]]
        })));
    }
    with.validate(&dir).expect("distinct ids validate");

    let mut files = with.clone();
    files.levels.characters[1].character_id = 0;
    refused(&files, &dir, "levels.json");
    for kind in 0..5 {
        let mut files = with.clone();
        let abilities = &mut files.abilities;
        match kind {
            0 => abilities.techniques[1].id = 1,
            1 => abilities.skills[1].id = 1,
            2 => abilities.enemy_skills[1].id = 1,
            3 => abilities.item_effects[1].id = 1,
            _ => abilities.combos[1].id = 1,
        }
        refused(&files, &dir, "abilities.json");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_character_id_listed_twice_is_refused() {
    let Some((dir, good)) = real() else { return };
    good.validate(&dir).unwrap();
    let mut files = good.clone();
    files.characters.characters[1].character_id = 0;
    refused(&files, &dir, "characters.json");
}
