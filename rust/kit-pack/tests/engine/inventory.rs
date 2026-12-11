//! Mod manager advisories and dependency auto-sort.

use super::{Scratch, TestManifest};
use kit_pack::{
    DiscoveredMod, MOD_MANIFEST_FILE, ModAdvisoryKind, ModError, ModInventoryEntry,
    auto_sort_mod_order, init_mod_dir, preview_mod_advisories,
};
use std::fs;
use std::path::Path;

fn make_entry(root: &Path, manifest: TestManifest) -> ModInventoryEntry<TestManifest> {
    init_mod_dir(root, &manifest).expect("init mod dir");
    ModInventoryEntry::Valid(DiscoveredMod {
        root: root.to_path_buf(),
        manifest,
    })
}

#[test]
fn preview_mod_advisories_detects_missing_out_of_order_overwrite_duplicate_and_invalid() {
    let dir = Scratch::new("mod-advisories");

    let mut mod_a = TestManifest::new("mod-a", "Mod A", "1.0.0");
    mod_a.dependencies = vec!["mod-b".to_owned(), "ghost-lib".to_owned()];
    let entry_a = make_entry(&dir.join("mod-a"), mod_a);

    let mod_b = TestManifest::new("mod-b", "Mod B", "1.0.0");
    let entry_b = make_entry(&dir.join("mod-b"), mod_b);

    // Overlapping patch and asset files between mod-a and mod-b.
    fs::write(dir.join("mod-a/patches/items.json"), b"{}\n").unwrap();
    fs::write(dir.join("mod-b/patches/items.json"), b"{}\n").unwrap();
    fs::write(dir.join("mod-a/assets/sprite.png"), b"a").unwrap();
    fs::write(dir.join("mod-b/assets/sprite.png"), b"b").unwrap();

    let dup_b = make_entry(
        &dir.join("mod-b-copy"),
        TestManifest::new("mod-b", "Mod B Copy", "1.0.1"),
    );

    let invalid = ModInventoryEntry::Invalid {
        root: dir.join("broken"),
        error: ModError::new("broken", MOD_MANIFEST_FILE, "invalid JSON"),
    };

    let advisories = preview_mod_advisories(&[entry_a, entry_b, dup_b, invalid]);

    assert!(
        advisories.iter().any(|a| {
            a.kind == ModAdvisoryKind::MissingDependency
                && a.mod_id == "mod-a"
                && a.detail.contains("ghost-lib")
        }),
        "{advisories:?}"
    );
    assert!(
        advisories.iter().any(|a| {
            a.kind == ModAdvisoryKind::OutOfOrderDependency
                && a.mod_id == "mod-a"
                && a.detail.contains("mod-b")
        }),
        "{advisories:?}"
    );
    assert!(
        advisories.iter().any(|a| {
            a.kind == ModAdvisoryKind::FileOverwrite
                && a.mod_id == "mod-b"
                && a.detail.contains("patches/items.json")
                && a.detail.contains("mod-a")
        }),
        "{advisories:?}"
    );
    assert!(
        advisories.iter().any(|a| {
            a.kind == ModAdvisoryKind::FileOverwrite
                && a.mod_id == "mod-b"
                && a.detail.contains("assets/sprite.png")
        }),
        "{advisories:?}"
    );
    assert!(
        advisories
            .iter()
            .any(|a| { a.kind == ModAdvisoryKind::DuplicateId && a.mod_id == "mod-b" }),
        "{advisories:?}"
    );
    assert!(
        advisories
            .iter()
            .any(|a| { a.kind == ModAdvisoryKind::LoadError && a.mod_id == "broken" }),
        "{advisories:?}"
    );
}

#[test]
fn auto_sort_mod_order_performs_stable_topological_sort_and_rejects_cycles() {
    let dir = Scratch::new("mod-autosort");

    let mut app = TestManifest::new("app", "App", "1.0.0");
    app.dependencies = vec!["core".to_owned(), "mid".to_owned()];
    let entry_app = make_entry(&dir.join("app"), app);

    let unrelated = make_entry(
        &dir.join("unrelated"),
        TestManifest::new("unrelated", "Unrelated", "1.0.0"),
    );

    let mut mid = TestManifest::new("mid", "Mid", "1.0.0");
    mid.dependencies = vec!["core".to_owned()];
    let entry_mid = make_entry(&dir.join("mid"), mid);

    let core = make_entry(
        &dir.join("core"),
        TestManifest::new("core", "Core", "1.0.0"),
    );

    // Input order: [app, unrelated, mid, core]
    // `unrelated` has no deps and appeared before `core`, so stability keeps
    // `unrelated` first, then `core` -> `mid` -> `app`.
    let sorted =
        auto_sort_mod_order(&[entry_app, unrelated, entry_mid, core]).expect("acyclic sort");
    assert_eq!(sorted, vec!["unrelated", "core", "mid", "app"]);

    // Cycle detection names the involved mod IDs explicitly.
    let mut cyc_a = TestManifest::new("cyc-a", "Cycle A", "1.0.0");
    cyc_a.dependencies = vec!["cyc-b".to_owned()];
    let mut cyc_b = TestManifest::new("cyc-b", "Cycle B", "1.0.0");
    cyc_b.dependencies = vec!["cyc-a".to_owned()];
    let ea = make_entry(&dir.join("cyc-a"), cyc_a);
    let eb = make_entry(&dir.join("cyc-b"), cyc_b);

    let err = auto_sort_mod_order(&[ea, eb]).expect_err("cycle must fail");
    assert!(err.contains("cyc-a") && err.contains("cyc-b"), "{err}");
}
