//! Where a run's saves go: the vanilla folder for the game's own root and
//! art-only overlays, a profile keyed by pack ids for anything that can
//! change game state, and the sidecar that remembers what wrote a profile.

use super::super::test_fixtures::{write_mod_asset, write_mod_patch};
use super::*;
use kit_pack::saves::{PROFILES_DIR, SaveScope, profile_slug};

/// Where saves go with exactly `on` enabled among the packs in `mods`.
fn placement(base: &Path, mods: &Path, on: &[&str], saves: &Path) -> SavePlacement {
    let mut ids: Vec<String> = fs::read_dir(mods)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    ids.sort();
    let flags: Vec<(&str, bool)> = ids
        .iter()
        .map(|id| (id.as_str(), on.contains(&id.as_str())))
        .collect();
    let (overlay, _) = boot(base, mods, &entries(&flags)).unwrap();
    SavePlacement::of(&overlay, saves)
}

#[test]
fn art_only_packs_keep_vanilla_saves_and_data_packs_get_a_profile() {
    let (scratch, base, mods) = synthetic("saves-scope");
    let saves = scratch.join("saves");
    let art = init_mod(&mods, "art", &json!({}));
    write_mod_asset(&art, "maps/010_Piata.png", b"art");
    let data = init_mod(&mods, "data", &json!({}));
    write_mod_patch(
        &data,
        "battle/enemies.json",
        &json!({"enemies": {"10": {"hp": 1}}}),
    );
    init_mod(
        &mods,
        "start",
        &json!({"game": {"psiv": {"entry_map": 0x011}}}),
    );

    let vanilla = placement(&base, &mods, &[], &saves);
    assert_eq!(
        (vanilla.dir.as_path(), &vanilla.profile),
        (saves.as_path(), &None)
    );
    let art_only = placement(&base, &mods, &["art"], &saves);
    assert_eq!(art_only.plan.scope, SaveScope::Vanilla);
    assert_eq!(art_only.dir, saves);

    let modded = placement(&base, &mods, &["art", "data"], &saves);
    let SaveScope::Profile { .. } = &modded.plan.scope else {
        panic!("{:?}", modded.plan);
    };
    assert!(modded.dir.starts_with(saves.join(PROFILES_DIR)));
    let profile = modded.profile.expect("a sidecar for the profile");
    let recorded: Vec<&str> = profile.mods.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        recorded,
        ["data"],
        "only save-affecting packs key the profile"
    );

    // A new entry point changes where saves begin, even with no data.
    let started = placement(&base, &mods, &["start"], &saves);
    assert_ne!(started.dir, saves);
    assert_ne!(started.dir, modded.dir);
}

#[test]
fn a_profile_is_keyed_by_ids_so_updating_a_mod_keeps_its_saves() {
    let (scratch, base, mods) = synthetic("saves-version");
    let saves = scratch.join("saves");
    let data = init_mod(&mods, "data", &json!({}));
    write_mod_patch(
        &data,
        "battle/enemies.json",
        &json!({"enemies": {"10": {"hp": 1}}}),
    );
    let first = placement(&base, &mods, &["data"], &saves);
    let old = first.profile.clone().unwrap();
    old.write_to_dir(&first.dir).unwrap();

    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(data.join(MOD_MANIFEST_FILE)).unwrap()).unwrap();
    manifest["version"] = json!("1.1.0");
    write_json(&data, MOD_MANIFEST_FILE, &manifest);
    let updated = placement(&base, &mods, &["data"], &saves);
    assert_eq!(updated.dir, first.dir);
    let recorded = ModProfile::read_from_dir(&updated.dir).unwrap().unwrap();
    let diff = updated.profile.unwrap().diff_against(&recorded);
    assert_eq!(
        diff.version_changes,
        [("data".to_owned(), "1.0.0".to_owned(), "1.1.0".to_owned())]
    );
    assert!(diff.added.is_empty() && diff.removed.is_empty() && !diff.order_changed);
}

#[test]
fn profile_folders_keep_the_names_earlier_releases_gave_them() {
    // Literals from the pre-kit `mod_save_profile_slug`: a changed slug
    // would strand every modded save in a folder nothing reads.
    let id = |s: &str| kit_pack::PackId::new(s).unwrap();
    let (hard, music) = (id("hard-mode"), id("new-music"));
    assert_eq!(profile_slug(&[]), None);
    assert_eq!(profile_slug(&[&hard]).as_deref(), Some("hard-mode"));
    assert_eq!(
        profile_slug(&[&hard, &music]).as_deref(),
        Some("hard-mode+new-music")
    );
    let (long_a, long_b) = (
        id("very-long-rebalance-overhaul-mod"),
        id("another-lengthy-dialogue-rewrite"),
    );
    assert_eq!(
        profile_slug(&[&long_a, &long_b]).as_deref(),
        Some("very-long-rebala~2mods~cf15e28a42707da3")
    );
}

#[test]
fn the_sandbox_root_plays_in_its_own_profile() {
    let scratch = scratch_dir("saves-sandbox");
    let saves = scratch.join("saves");
    let empty = scratch.join("mods");
    fs::create_dir_all(&empty).unwrap();
    let sandbox = psiv_testkit::sandbox_pack();
    let placed = placement(&sandbox, &empty, &[], &saves);
    assert!(
        placed.dir.starts_with(saves.join(PROFILES_DIR)),
        "{placed:?}"
    );
}

#[test]
fn the_sidecar_round_trips_and_refuses_another_format_or_unknown_fields() {
    let dir = scratch_dir("saves-sidecar");
    let profile = ModProfile {
        format_version: MOD_PROFILE_FORMAT_VERSION,
        mods: vec![ModProfileEntry {
            id: "data".into(),
            name: "Data".into(),
            version: "1.0.0".into(),
        }],
    };
    assert_eq!(ModProfile::read_from_dir(&dir).unwrap(), None);
    profile.write_to_dir(&dir).unwrap();
    assert_eq!(
        ModProfile::read_from_dir(&dir).unwrap(),
        Some(profile.clone())
    );

    let mut other = serde_json::to_value(&profile).unwrap();
    other["format_version"] = json!(MOD_PROFILE_FORMAT_VERSION + 1);
    write_json(&dir, MOD_PROFILE_FILE, &other);
    let err = ModProfile::read_from_dir(&dir).unwrap_err();
    assert!(err.detail.contains("is not supported"), "{err}");

    let mut extra = serde_json::to_value(&profile).unwrap();
    extra["mods"][0]["author"] = json!("me");
    write_json(&dir, MOD_PROFILE_FILE, &extra);
    let err = ModProfile::read_from_dir(&dir).unwrap_err();
    assert!(err.detail.contains("author"), "{err}");
}

#[test]
fn an_older_releases_folder_for_art_only_mods_is_reported_once() {
    let (scratch, base, mods) = synthetic("saves-legacy");
    let saves = scratch.join("saves");
    let art = init_mod(&mods, "art", &json!({}));
    write_mod_asset(&art, "maps/010_Piata.png", b"art");
    let settings = entries(&[("art", true)]);
    let (overlay, _) = boot(&base, &mods, &settings).unwrap();
    let placed = SavePlacement::of(&overlay, &saves);
    assert_eq!(LegacyProfile::find(&overlay, &placed, &saves), None);

    let id = kit_pack::PackId::new("art").unwrap();
    let old = saves.join(PROFILES_DIR).join(profile_slug(&[&id]).unwrap());
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("slot1.sram"), b"save").unwrap();
    let legacy = LegacyProfile::find(&overlay, &placed, &saves).expect("an old folder with saves");
    assert_eq!((&legacy.dir, &legacy.now), (&old, &placed.dir));
    legacy.acknowledge().unwrap();
    assert_eq!(LegacyProfile::find(&overlay, &placed, &saves), None);
    let note = fs::read_to_string(old.join(LEGACY_NOTE_FILE)).unwrap();
    assert!(note.contains(&placed.dir.display().to_string()), "{note}");
    assert!(old.join("slot1.sram").is_file(), "never moved or deleted");
}
