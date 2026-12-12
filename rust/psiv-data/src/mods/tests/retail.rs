//! The shorthands over the cartridge's own records, which carry more than
//! the synthetic pack (raw bytes, offsets, portrait operands, live-palette
//! redirects): every edit must still load as the shorthand says. Each test
//! picks its record from the pack and skips without one.

use super::super::test_fixtures::{write_mod_asset, write_mod_patch};
use super::*;
use crate::dialogue::{DialogueEntry, Segment};
use serde_json::Value;

/// The first entry that opens on a portrait: its tree, its id, the record
/// as the root has it, and its first text run.
fn portrait_entry(pack: &Path) -> (u8, u16, DialogueEntry, String) {
    let trees = read_json(&pack.join("dialogue/trees.json"));
    let found = trees["trees"].as_array().unwrap().iter().find_map(|tree| {
        let tree_id = u8::try_from(tree["tree"].as_u64()?).ok()?;
        tree["entries"].as_array()?.iter().find_map(|entry| {
            let segments = entry["segments"].as_array()?;
            (segments.first()?["ctrl"] == "portrait").then_some(())?;
            let run = segments.iter().find_map(|s| s["text"].as_str())?;
            let id = u16::try_from(entry["id"].as_u64()?).ok()?;
            let record: DialogueEntry = serde_json::from_value(entry.clone()).ok()?;
            Some((tree_id, id, record, run.to_owned()))
        })
    });
    found.expect("a retail entry opens on a portrait")
}

fn entry_patch(tree: u8, id: u16, edit: &Value) -> Value {
    json!({"trees": {tree.to_string(): {"entries": {id.to_string(): edit}}}})
}

#[test]
fn dialogue_shorthands_edit_a_retail_entry_and_keep_its_portrait() {
    let Some(pack) = psiv_testkit::runtime_pack("dialogue/trees.json") else {
        return;
    };
    let scratch = scratch_dir("retail-dialogue");
    let mods = scratch.join("mods");
    let (tree, id, before, run) = portrait_entry(&pack);
    let edits = [
        ("swap", json!({"replace": [[run.as_str(), "Swapped."]]})),
        (
            "rewrite",
            json!({"lines": [["First.", "Second."], ["Third."]]}),
        ),
    ];
    for (mod_id, edit) in &edits {
        let pack_dir = init_mod(&mods, mod_id, &json!({}));
        write_mod_patch(
            &pack_dir,
            "dialogue/trees.json",
            &entry_patch(tree, id, edit),
        );
        let (_, validated) = boot(&pack, &mods, &all_on(&[mod_id])).unwrap();
        let after = validated
            .game_data
            .dialogue()
            .unwrap()
            .entry(tree, id)
            .unwrap()
            .clone();
        assert_eq!(
            after.segments[0], before.segments[0],
            "{mod_id}: the portrait stays"
        );
        let runs: Vec<&str> = after
            .segments
            .iter()
            .filter_map(|s| match s {
                Segment::Text(text) => Some(text.as_str()),
                Segment::Control(_) => None,
            })
            .collect();
        match *mod_id {
            "swap" => {
                assert_eq!(runs[0], run.replacen(run.as_str(), "Swapped.", 1));
                assert_eq!(after.segments.len(), before.segments.len());
            }
            _ => {
                assert_eq!(runs, ["First.", "Second.", "Third."]);
                assert_eq!(after.text, "First.\nSecond.\nThird.");
                assert_eq!(after.pages.len(), 2);
            }
        }
        fs::remove_dir_all(&pack_dir).unwrap();
    }
}

/// A packed map with a live-palette redirect: its pack path, its art and
/// the art's index image.
fn live_palette_map(pack: &Path) -> (String, String, String) {
    let manifest = read_json(&pack.join("manifest.json"));
    let found = manifest["maps"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|entry| {
            let json = entry["json"].as_str()?;
            let map = read_json(&pack.join(json));
            let (art, index) = map["map_update_images"]
                .as_object()?
                .iter()
                .find_map(|(art, index)| Some((art.clone(), index.as_str()?.to_owned())))?;
            Some((json.to_owned(), art, index))
        });
    found.expect("a retail map redraws on a live palette")
}

#[test]
fn the_palette_shorthand_repaints_a_retail_map_live_or_baked() {
    let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
        return;
    };
    let scratch = scratch_dir("retail-palette");
    let mods = scratch.join("mods");
    let (map_json, art, index) = live_palette_map(&pack);
    let map_id = crate::MapId(
        u16::try_from(read_json(&pack.join(&map_json))["id"].as_u64().unwrap()).unwrap(),
    );
    let art_bytes = fs::read(pack.join(&art)).unwrap();
    let index_bytes = fs::read(pack.join(&index)).unwrap();

    let live = init_mod(&mods, "live", &json!({}));
    write_mod_asset(&live, &art, &art_bytes);
    write_mod_asset(&live, &index, &index_bytes);
    write_mod_patch(
        &live,
        &map_json,
        &json!({"palette": {art.as_str(): "live"}}),
    );
    let (overlay, validated) = boot(&pack, &mods, &all_on(&["live"])).unwrap();
    let record = validated.game_data.map(map_id).unwrap();
    assert_eq!(record.map_update_images.get(&art), Some(&index));
    assert!(!overlay.map_redirect_is_stale(&art, &index));
    fs::remove_dir_all(&live).unwrap();

    let baked = init_mod(&mods, "baked", &json!({}));
    write_mod_asset(&baked, &art, &art_bytes);
    write_mod_patch(
        &baked,
        &map_json,
        &json!({"palette": {art.as_str(): "baked"}}),
    );
    let (_, validated) = boot(&pack, &mods, &all_on(&["baked"])).unwrap();
    let record = validated.game_data.map(map_id).unwrap();
    assert!(!record.map_update_images.contains_key(&art), "{record:?}");
}
