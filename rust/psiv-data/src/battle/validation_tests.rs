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
fn character_level_and_ability_ids_listed_twice_are_refused() {
    let Some((dir, good)) = real() else { return };
    good.validate(&dir).unwrap();

    let mut files = good.clone();
    files.characters.characters[1].character_id = 0;
    refused(&files, &dir, "characters.json");

    let mut files = good.clone();
    files.levels.characters[1].character_id = 0;
    refused(&files, &dir, "levels.json");

    for kind in 0..5 {
        let mut files = good.clone();
        let abilities = &mut files.abilities;
        match kind {
            0 => abilities.techniques[1].id = abilities.techniques[0].id,
            1 => abilities.skills[1].id = abilities.skills[0].id,
            2 => abilities.enemy_skills[1].id = abilities.enemy_skills[0].id,
            3 => abilities.item_effects[1].id = abilities.item_effects[0].id,
            _ => abilities.combos[1].id = abilities.combos[0].id,
        }
        refused(&files, &dir, "abilities.json");
    }
}
