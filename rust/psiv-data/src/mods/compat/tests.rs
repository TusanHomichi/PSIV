//! The live compatibility window, pinned to its numbers: pack format 3 (the
//! one that requires the mounted battle art) is current, and the mods a
//! v1.1.0 player already has, which declare pack format 2, keep loading.

use super::*;
use crate::mods::overlay_tests::write_synthetic_pack;
use crate::mods::{MOD_MANIFEST_FILE, ModManifest, PackOverlay, load_mod};
use std::path::{Path, PathBuf};

#[test]
fn pack_format_3_is_current_and_mods_for_format_2_still_load() {
    assert_eq!(
        PACK_FORMAT_COMPATIBILITY,
        VersionCompatibilityPolicy {
            min: 2,
            current: 3,
            max: 3
        }
    );
    let mut manifest = ModManifest::new("compat", "Compat", "1.0.0");
    assert_eq!(
        manifest.pack_format_version, 3,
        "`mod init` targets the current format"
    );
    for accepted in [2, 3] {
        manifest.pack_format_version = accepted;
        manifest
            .validate(Path::new(MOD_MANIFEST_FILE))
            .unwrap_or_else(|error| panic!("pack format {accepted}: {error}"));
    }
    for refused in [1, 4] {
        manifest.pack_format_version = refused;
        let error = manifest
            .validate(Path::new(MOD_MANIFEST_FILE))
            .expect_err("outside the window");
        assert!(
            error
                .detail
                .contains(&format!("pack format_version {refused}")),
            "{error}"
        );
        assert!(error.detail.contains("2..=3"), "{error}");
    }
}

#[test]
fn a_mod_v1_1_0_wrote_loads_and_validates_over_a_format_3_pack() {
    let scratch = psiv_testkit::scratch_dir("compat-v1-1-0-mod");
    let base = scratch.join("runtime-pack");
    write_synthetic_pack(&base);
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(base.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["format_version"], 3);

    // `mod.json` as v1.1.0's `psiv-pack mod init` wrote it, and a table patch.
    let root = scratch.join("mods/harder");
    std::fs::create_dir_all(root.join("patches/battle")).unwrap();
    std::fs::write(
        root.join(MOD_MANIFEST_FILE),
        r#"{"format_version": 1, "id": "harder", "name": "Harder", "version": "1.0.0",
            "pack_format_version": 2, "order": 100, "enabled": true}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("patches/battle/enemies.json"),
        r#"{"enemies": {"10": {"hp": 50}}}"#,
    )
    .unwrap();

    let loaded = load_mod(&root).expect("a pack format 2 mod.json loads");
    assert_eq!(loaded.manifest.pack_format_version, 2);
    let (overlay, validated) = PackOverlay::load_validated(&base, &[loaded])
        .expect("a pack format 2 mod validates over a format 3 pack");
    assert_eq!(overlay.active_mods().len(), 1);
    let battle = validated
        .battle_files
        .expect("the synthetic pack has battles");
    assert_eq!(battle.enemies.enemies[0].hp, 50);
}

#[test]
fn the_modding_guide_states_the_live_windows() {
    let guide = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/MODDING.md"),
    )
    .unwrap();
    let flowed = guide.split_whitespace().collect::<Vec<_>>().join(" ");
    for stated in [
        format!(
            "**`format_version`** (current `{MOD_FORMAT_VERSION}`, supported \
             `{MIN_SUPPORTED_MOD_FORMAT_VERSION}..={MAX_SUPPORTED_MOD_FORMAT_VERSION}`)"
        ),
        format!(
            "defaults to current `{PACK_FORMAT_VERSION}`, supported \
             `{MIN_SUPPORTED_PACK_FORMAT_VERSION}..={MAX_SUPPORTED_PACK_FORMAT_VERSION}`"
        ),
        format!(r#""pack_format_version": {PACK_FORMAT_VERSION},"#),
    ] {
        assert!(
            flowed.contains(&stated),
            "docs/MODDING.md must say {stated}"
        );
    }
}
