//! Private-input cleanup, non-owned path protection, Git trust boundary, and
//! `KEY_FORMAT = 3` byte-for-byte parity tests.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::time::{Duration, SystemTime};

use psiv_gate::local_inputs::{
    ENTRIES, Entry, EntryKey, Error, KEY_FILE, KEY_FORMAT, LinkOptions, PRUNE_AFTER_S, ROM_NAME,
    USED_FILE, ensure_entry, key_digest, link_with, prune,
};
use psiv_testkit::scratch_dir;

use super::support::{
    Builds, ScratchRepo, all_entry_names, collect_paths, dir_names, seed_prune_entries,
};

#[test]
fn private_rom_snapshot_is_cleaned_up_after_build_success_and_failure() {
    let repo = ScratchRepo::new("li-private-cleanup");
    let wt_fail = repo.worktree("fail-wt");

    // Failing build leaves no staging directory, snapshot, index, or copied ROM.
    let err = link_with(&wt_fail, &repo.options(), |_entry, _wt, source, output| {
        assert!(source.join(ROM_NAME).is_file());
        fs::create_dir_all(output)?;
        Err(Error::BuildFailed("simulated failure".to_owned()))
    })
    .unwrap_err();
    assert!(matches!(err, Error::BuildFailed(_)));
    assert!(dir_names(&repo.cache()).is_empty());
    for entry in collect_paths(&repo.cache()) {
        assert_ne!(
            entry.file_name().and_then(|n| n.to_str()),
            Some(ROM_NAME),
            "copied ROM leaked in cache after failure: {}",
            entry.display()
        );
        assert!(
            !entry.to_string_lossy().ends_with(".index"),
            "temporary git index leaked: {}",
            entry.display()
        );
    }

    // Successful build strips `source/` (and the copied ROM) before publishing.
    let wt_ok = repo.worktree("ok-wt");
    let builds = Builds::with_contents();
    link_with(&wt_ok, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();
    let entry_dir = repo.entry_of(&wt_ok, "runtime-pack");
    assert_eq!(
        all_entry_names(&entry_dir),
        vec![KEY_FILE, "runtime-pack", USED_FILE]
    );
    assert!(!entry_dir.join("source").exists());
    for entry in collect_paths(&entry_dir) {
        assert_ne!(
            entry.file_name().and_then(|n| n.to_str()),
            Some(ROM_NAME),
            "copied ROM leaked into published cache entry: {}",
            entry.display()
        );
    }
}

#[test]
fn cache_failure_does_not_delete_symlink_targets_or_existing_entries() {
    let repo = ScratchRepo::new("li-non-owned-fail");
    let outside = repo.root.join("non-owned-dir");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("precious.txt"), "keep me\n").unwrap();

    // First build a valid entry at commit 1.
    let wt1 = repo.worktree("wt1");
    let builds = Builds::with_contents();
    link_with(&wt1, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();
    let first_entry = repo.entry_of(&wt1, "runtime-pack");

    // Advance a keyed path so commit 2 stages a brand-new cache entry, drop a
    // symlink pointing outside into staging, then fail the build.
    repo.commit("rust/psiv-pack/src/lib.rs", "// 2\n");
    let wt2 = repo.worktree("wt2");
    let outside_for_build = outside.clone();
    let err = link_with(&wt2, &repo.options(), move |_entry, _wt, _src, output| {
        fs::create_dir_all(output)?;
        symlink(&outside_for_build, output.join("escape-link"))?;
        Err(Error::BuildExited { code: 1 })
    })
    .unwrap_err();
    assert!(matches!(err, Error::BuildExited { code: 1 }));

    // The non-owned symlink target and the earlier valid entry are untouched.
    assert_eq!(
        fs::read_to_string(outside.join("precious.txt")).unwrap(),
        "keep me\n"
    );
    assert!(first_entry.is_dir());
    assert_eq!(
        dir_names(&repo.cache()),
        vec![
            first_entry
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        ]
    );
}

#[test]
fn prune_does_not_delete_non_owned_dot_dirs_or_symlinks() {
    let repo = ScratchRepo::new("li-prune-non-owned");
    let now = SystemTime::now();
    let old = now - Duration::from_secs(PRUNE_AFTER_S + 60);
    seed_prune_entries(&repo.cache(), &[("generated-old", old)]);

    let outside = repo.root.join("external-target");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep.txt"), "untouched\n").unwrap();

    // Non-owned dot directories and symlinks in cache must never be deleted.
    fs::create_dir(repo.cache().join(".keep")).unwrap();
    fs::create_dir(repo.cache().join(".custom.dir")).unwrap();
    symlink(&outside, repo.cache().join("symlinked-old")).unwrap();
    symlink(&outside, repo.cache().join(".symlinked.build-99")).unwrap();

    let removed = prune(&repo.cache(), None, Some(now)).unwrap();
    assert_eq!(removed, vec!["generated-old"]);
    assert!(repo.cache().join(".keep").is_dir());
    assert!(repo.cache().join(".custom.dir").is_dir());
    assert!(fs::symlink_metadata(repo.cache().join("symlinked-old")).is_ok());
    assert!(fs::symlink_metadata(repo.cache().join(".symlinked.build-99")).is_ok());
    assert_eq!(
        fs::read_to_string(outside.join("keep.txt")).unwrap(),
        "untouched\n"
    );
}

#[test]
fn ensure_entry_rejects_traversal_entry_name_without_deleting_non_owned_paths() {
    let repo = ScratchRepo::new("li-traversal-name");
    let worktree = repo.worktree("wt");
    let victim = repo.main.join("build/victim");
    fs::create_dir_all(&victim).unwrap();
    fs::write(victim.join("data.txt"), "safe\n").unwrap();

    let bad_entry = Entry {
        name: "../victim",
        ..ENTRIES[0]
    };
    let err = ensure_entry(
        &bad_entry,
        &worktree,
        &repo.cache(),
        &repo.main.join(ROM_NAME),
        &repo.options(),
        |_e, _w, _s, _o| Ok(()),
    )
    .unwrap_err();
    assert!(matches!(err, Error::BuildFailed(_)));
    assert_eq!(
        fs::read_to_string(victim.join("data.txt")).unwrap(),
        "safe\n"
    );
}

#[test]
fn git_trust_boundary_refuses_non_repo_and_preserves_git_errors() {
    let dir = scratch_dir("li-non-git");
    let builds = Builds::new();
    let err = link_with(dir.path(), &LinkOptions::default(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap_err();
    match err {
        Error::Refused(msg) => assert!(
            msg.contains("git rev-parse --show-toplevel failed"),
            "{msg}"
        ),
        other => panic!("expected Refused outside git repo, got {other:?}"),
    }
}

#[test]
fn key_format_v3_parity_escaping_sorting_and_trailing_newline() {
    let mut trees = BTreeMap::new();
    trees.insert(
        "z/\"path\"\\\n\t\x08\x0c\r\x00\x1f".to_owned(),
        "v1".to_owned(),
    );
    trees.insert("a/\x7f/\u{00e9}/\u{1f600}".to_owned(), "v2".to_owned());

    let key = EntryKey {
        format: KEY_FORMAT,
        input: "pack\x7f\u{00e9}\u{1f600}".to_owned(),
        rom_sha256: "a".repeat(64),
        trees,
    };
    assert_eq!(key.format, 3);
    assert_eq!(
        key.to_compact_json(),
        "{\"format\": 3, \"input\": \"pack\\u007f\\u00e9\\ud83d\\ude00\", \"rom_sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\", \"trees\": {\"a/\\u007f/\\u00e9/\\ud83d\\ude00\": \"v2\", \"z/\\\"path\\\"\\\\\\n\\t\\b\\f\\r\\u0000\\u001f\": \"v1\"}}"
    );
    assert_eq!(key_digest(&key), "ed8d2e2cd8ae8b5609a4e4a8");
    assert_eq!(
        format!("{}\n", key.to_pretty_json()),
        "{\n  \"format\": 3,\n  \"input\": \"pack\\u007f\\u00e9\\ud83d\\ude00\",\n  \"rom_sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\n  \"trees\": {\n    \"a/\\u007f/\\u00e9/\\ud83d\\ude00\": \"v2\",\n    \"z/\\\"path\\\"\\\\\\n\\t\\b\\f\\r\\u0000\\u001f\": \"v1\"\n  }\n}\n"
    );
}
