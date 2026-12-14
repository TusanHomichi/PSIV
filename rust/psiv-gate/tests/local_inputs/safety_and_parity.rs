//! Private-input cleanup, non-owned path protection, Git trust boundary, and
//! `KEY_FORMAT = 3` byte-for-byte parity tests.

use std::collections::BTreeMap;
use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use psiv_gate::local_inputs::{
    ENTRIES, Entry, EntryKey, Error, KEY_FILE, KEY_FORMAT, LinkOptions, PRUNE_AFTER_S,
    PruneOptions, ROM_NAME, USED_FILE, ensure_entry, key_digest, link_with, prune, prune_worktree,
    snapshot, snapshot_trees,
};
use psiv_testkit::scratch_dir;

use super::support::{
    Builds, FRAMES, ScratchRepo, all_entry_names, collect_paths, dir_names, git,
    seed_prune_entries, set_mtime,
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

#[test]
fn staging_cache_rom_lock_key_and_used_enforce_owner_only_permissions() {
    let repo = ScratchRepo::new("li-privacy-modes");
    let rom_path = repo.main.join(ROM_NAME);
    fs::set_permissions(&rom_path, Permissions::from_mode(0o600)).unwrap();

    // Seed an overly permissive pre-existing cache directory to confirm
    // ensure_entry tightens it to 0o700 without breaking reuse or builds.
    fs::create_dir_all(repo.cache()).unwrap();
    fs::set_permissions(repo.cache(), Permissions::from_mode(0o755)).unwrap();

    let wt = repo.worktree("wt1");
    let pack = &ENTRIES[0];
    let trees = pack.trees_at(&wt).unwrap();
    let key = pack.key(trees, &rom_path).unwrap();
    let expected_label = format!("runtime-pack-{}", key_digest(&key));
    let expected_lock = repo.cache().join(format!(".{expected_label}.lock"));
    let cache_dir = repo.cache();

    let saw_build = Arc::new(AtomicBool::new(false));
    let saw_build_cb = Arc::clone(&saw_build);
    link_with(&wt, &repo.options(), move |_entry, _wt, source, output| {
        saw_build_cb.store(true, Ordering::SeqCst);
        let staging = output.parent().unwrap();
        assert_eq!(
            fs::symlink_metadata(&cache_dir).unwrap().mode() & 0o7777,
            0o700,
            "cache directory must be 0o700 during staging"
        );
        assert_eq!(
            fs::symlink_metadata(staging).unwrap().mode() & 0o7777,
            0o700,
            "staging directory must be 0o700"
        );
        assert_eq!(
            fs::symlink_metadata(source).unwrap().mode() & 0o7777,
            0o700,
            "snapshot source directory must be 0o700"
        );
        assert_eq!(
            fs::symlink_metadata(source.join(ROM_NAME)).unwrap().mode() & 0o7777,
            0o600,
            "copied ROM in staging must be 0o600"
        );
        assert_eq!(
            fs::symlink_metadata(&expected_lock).unwrap().mode() & 0o7777,
            0o600,
            "per-entry lock file must be 0o600"
        );
        for path in collect_paths(source) {
            let meta = fs::symlink_metadata(&path).unwrap();
            if !meta.file_type().is_symlink() {
                assert_eq!(
                    meta.mode() & 0o077,
                    0,
                    "staged snapshot path {} exposed to group/other (mode {:o})",
                    path.display(),
                    meta.mode() & 0o7777
                );
            }
        }

        // Simulate a permissive builder output (0o777 dir, 0o666 file).
        fs::create_dir_all(output.join("tables"))?;
        fs::set_permissions(output, Permissions::from_mode(0o755))?;
        fs::set_permissions(output.join("tables"), Permissions::from_mode(0o755))?;
        fs::write(output.join("tables/table.json"), "{}\n")?;
        fs::set_permissions(
            output.join("tables/table.json"),
            Permissions::from_mode(0o644),
        )?;
        Ok(())
    })
    .unwrap();
    assert!(saw_build.load(Ordering::SeqCst));

    let entry_dir = repo.entry_of(&wt, "runtime-pack");
    assert_eq!(
        fs::symlink_metadata(repo.cache()).unwrap().mode() & 0o7777,
        0o700
    );
    assert_eq!(
        fs::symlink_metadata(&entry_dir).unwrap().mode() & 0o7777,
        0o700
    );
    assert_eq!(
        fs::symlink_metadata(entry_dir.join(KEY_FILE))
            .unwrap()
            .mode()
            & 0o7777,
        0o400
    );
    assert_eq!(
        fs::read_to_string(entry_dir.join(KEY_FILE)).unwrap(),
        format!("{}\n", key.to_pretty_json())
    );
    assert_eq!(
        fs::symlink_metadata(entry_dir.join(USED_FILE))
            .unwrap()
            .mode()
            & 0o7777,
        0o600
    );
    assert_eq!(
        fs::symlink_metadata(entry_dir.join("runtime-pack"))
            .unwrap()
            .mode()
            & 0o7777,
        0o500
    );
    assert_eq!(
        fs::symlink_metadata(entry_dir.join("runtime-pack/tables"))
            .unwrap()
            .mode()
            & 0o7777,
        0o500
    );
    assert_eq!(
        fs::symlink_metadata(entry_dir.join("runtime-pack/tables/table.json"))
            .unwrap()
            .mode()
            & 0o7777,
        0o400
    );

    // Negative/reuse control: reusing an older permissive entry tightens its
    // directory, key.json, and used modes back to owner-only without rebuilding.
    fs::set_permissions(&entry_dir, Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(entry_dir.join(KEY_FILE), Permissions::from_mode(0o644)).unwrap();
    fs::set_permissions(entry_dir.join(USED_FILE), Permissions::from_mode(0o644)).unwrap();
    let wt2 = repo.worktree("wt2");
    link_with(&wt2, &repo.options(), |_e, _w, _s, _o| {
        panic!("expected cache reuse, not rebuild")
    })
    .unwrap();
    assert_eq!(
        fs::symlink_metadata(&entry_dir).unwrap().mode() & 0o7777,
        0o700
    );
    assert_eq!(
        fs::symlink_metadata(entry_dir.join(KEY_FILE))
            .unwrap()
            .mode()
            & 0o7777,
        0o400
    );
    assert_eq!(
        fs::symlink_metadata(entry_dir.join(USED_FILE))
            .unwrap()
            .mode()
            & 0o7777,
        0o600
    );
}

#[test]
fn snapshot_partial_copy_failure_cleans_source_and_refuses_symlink_source() {
    let repo = ScratchRepo::new("li-snap-partial");
    let wt = repo.worktree("wt");
    let pack = &ENTRIES[0];
    let trees = pack.trees_at(&wt).unwrap();
    let copy_ids = snapshot_trees(pack, &wt, &trees).unwrap();

    // Passing a directory as `rom` fails after git checkout-index; the newly
    // created `source` directory and temporary index must be removed cleanly.
    let bad_rom_dir = repo.root.join("rom-as-dir");
    fs::create_dir(&bad_rom_dir).unwrap();
    let partial_source = repo.root.join("partial-source");
    let err = snapshot(&wt, &copy_ids, &bad_rom_dir, &partial_source).unwrap_err();
    assert!(
        matches!(err, Error::Io(_)),
        "expected Io error, got {err:?}"
    );
    assert!(
        fs::symlink_metadata(&partial_source).is_err(),
        "failed snapshot must remove partial source tree"
    );

    // Passing a symlink as `source` must be refused without touching its target.
    let outside = repo.root.join("outside-source");
    fs::create_dir(&outside).unwrap();
    let symlink_source = repo.root.join("symlink-source");
    symlink(&outside, &symlink_source).unwrap();
    let err = snapshot(&wt, &copy_ids, &repo.main.join(ROM_NAME), &symlink_source).unwrap_err();
    assert!(
        matches!(err, Error::Io(_)),
        "expected Io error, got {err:?}"
    );
    assert!(all_entry_names(&outside).is_empty());
}

#[test]
fn existing_cache_symlink_nondir_and_invalid_entries_are_refused() {
    let repo = ScratchRepo::new("li-bad-cache");
    let wt = repo.worktree("wt");
    let pack = &ENTRIES[0];
    let trees = pack.trees_at(&wt).unwrap();
    let key = pack.key(trees, &repo.main.join(ROM_NAME)).unwrap();
    let label = format!("runtime-pack-{}", key_digest(&key));

    let outside = repo.root.join("outside-target");
    fs::create_dir(&outside).unwrap();
    fs::create_dir_all(repo.cache()).unwrap();

    // 1. Symlink at cache/<label> pointing outside must be refused without
    // writing `used` outside or running the builder.
    let entry_path = repo.cache().join(&label);
    symlink(&outside, &entry_path).unwrap();
    let built = Arc::new(AtomicBool::new(false));
    let built_cb = Arc::clone(&built);
    let err = link_with(&wt, &repo.options(), move |_e, _w, _s, _o| {
        built_cb.store(true, Ordering::SeqCst);
        Ok(())
    })
    .unwrap_err();
    assert!(matches!(err, Error::BuildFailed(_)), "got {err:?}");
    assert!(!built.load(Ordering::SeqCst));
    assert!(
        fs::symlink_metadata(outside.join(USED_FILE)).is_err(),
        "symlinked cache entry must not create `used` outside cache"
    );
    fs::remove_file(&entry_path).unwrap();

    // 2. Dangling symlink at cache/<label> must be refused before building.
    symlink(repo.root.join("does-not-exist"), &entry_path).unwrap();
    let err = link_with(&wt, &repo.options(), |_e, _w, _s, _o| {
        panic!("builder must not run for dangling symlink cache entry")
    })
    .unwrap_err();
    assert!(matches!(err, Error::BuildFailed(_)), "got {err:?}");
    fs::remove_file(&entry_path).unwrap();

    // 3. Regular file at cache/<label> must be refused before building.
    fs::write(&entry_path, b"not-a-dir").unwrap();
    let err = link_with(&wt, &repo.options(), |_e, _w, _s, _o| {
        panic!("builder must not run for file cache entry")
    })
    .unwrap_err();
    assert!(matches!(err, Error::BuildFailed(_)), "got {err:?}");
    fs::remove_file(&entry_path).unwrap();

    // 4. Real directory at cache/<label> lacking key.json (unowned/incomplete)
    // must be refused before reusing or creating `used`.
    fs::create_dir(&entry_path).unwrap();
    let err = link_with(&wt, &repo.options(), |_e, _w, _s, _o| {
        panic!("builder must not run for incomplete cache dir")
    })
    .unwrap_err();
    assert!(matches!(err, Error::BuildFailed(_)), "got {err:?}");
    assert!(fs::symlink_metadata(entry_path.join(USED_FILE)).is_err());

    // 5. Real directory with symlinked key.json or symlinked used is refused.
    let fake_key = outside.join("external-key.json");
    fs::write(&fake_key, "{}\n").unwrap();
    symlink(&fake_key, entry_path.join(KEY_FILE)).unwrap();
    let err = link_with(&wt, &repo.options(), |_e, _w, _s, _o| {
        panic!("builder must not run for symlinked key.json")
    })
    .unwrap_err();
    assert!(matches!(err, Error::BuildFailed(_)), "got {err:?}");
    fs::remove_file(entry_path.join(KEY_FILE)).unwrap();

    fs::write(entry_path.join(KEY_FILE), "{}\n").unwrap();
    symlink(outside.join("ext-used"), entry_path.join(USED_FILE)).unwrap();
    let err = link_with(&wt, &repo.options(), |_e, _w, _s, _o| {
        panic!("builder must not run for symlinked used")
    })
    .unwrap_err();
    assert!(matches!(err, Error::BuildFailed(_)), "got {err:?}");
    assert!(fs::symlink_metadata(outside.join("ext-used")).is_err());
    fs::remove_dir_all(&entry_path).unwrap();

    // 6. Symlinked cache root (`build/inputs -> outside`) is refused by both
    // link_with and prune_worktree without touching `outside`.
    fs::remove_dir_all(repo.cache()).unwrap();
    symlink(&outside, repo.cache()).unwrap();
    let err = link_with(&wt, &repo.options(), |_e, _w, _s, _o| {
        panic!("builder must not run when cache root is a symlink")
    })
    .unwrap_err();
    assert!(matches!(err, Error::BuildFailed(_)), "got {err:?}");
    let err = prune_worktree(&wt, &PruneOptions::default()).unwrap_err();
    assert!(matches!(err, Error::BuildFailed(_)), "got {err:?}");
    assert_eq!(all_entry_names(&outside), vec!["external-key.json"]);
}

#[test]
fn destination_self_loop_repoints_and_intermediate_symlink_is_refused() {
    let repo = ScratchRepo::new("li-dest-symlink");
    let builds = Builds::with_contents();

    // 1. Self-referential symlink loop at worktree/runtime-pack is repointed cleanly,
    // while a self-loop on non-cached worktree/reference is preserved.
    let wt_loop = repo.worktree("wt-loop");
    symlink("runtime-pack", wt_loop.join("runtime-pack")).unwrap();
    symlink("reference", wt_loop.join("reference")).unwrap();
    link_with(&wt_loop, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();
    assert_eq!(builds.builder(&wt_loop, "runtime-pack"), "wt-loop");
    assert_eq!(
        fs::read_link(wt_loop.join("reference")).unwrap(),
        std::path::PathBuf::from("reference")
    );

    // 2. Two-hop symlink cycle at worktree/runtime-pack is also repointed cleanly.
    let wt_cycle = repo.worktree("wt-cycle");
    symlink("cycle-b", wt_cycle.join("runtime-pack")).unwrap();
    symlink("runtime-pack", wt_cycle.join("cycle-b")).unwrap();
    link_with(&wt_cycle, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();
    assert_eq!(builds.builder(&wt_cycle, "runtime-pack"), "wt-loop");

    // 3. Tracked symlink at worktree/oracle/fixtures/battle_animation_art pointing
    // outside must be refused without creating symlinks in the outside directory.
    let outside = repo.root.join("escape-dest");
    fs::create_dir(&outside).unwrap();
    let wt_escape = repo.worktree("wt-escape");
    let frames_dir = wt_escape.join(FRAMES);
    if fs::symlink_metadata(&frames_dir).is_ok() {
        fs::remove_dir_all(&frames_dir).unwrap();
    }
    symlink(&outside, &frames_dir).unwrap();
    git(&wt_escape, &["add", FRAMES]);
    git(&wt_escape, &["commit", "-q", "-m", "symlink frames dir"]);

    let err = link_with(&wt_escape, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap_err();
    assert!(
        matches!(err, Error::Refused(_)),
        "expected Refused for symlinked intermediate dir, got {err:?}"
    );
    assert!(
        all_entry_names(&outside).is_empty(),
        "private frame symlink escaped into outside dir: {:?}",
        all_entry_names(&outside)
    );
    assert!(
        fs::symlink_metadata(wt_escape.join("reference")).is_err(),
        "refusal should happen before creating any worktree links"
    );
}

#[test]
fn prune_skips_unowned_nondot_dirs_without_key_json_and_refuses_symlinked_cache() {
    let repo = ScratchRepo::new("li-prune-ownership");
    let now = SystemTime::now();
    let old = now - Duration::from_secs(PRUNE_AFTER_S + 60);
    seed_prune_entries(&repo.cache(), &[("generated-old", old)]);

    // Unowned non-dot directory lacking key.json (even with an old `used` file).
    let manual = repo.cache().join("manual-notes");
    fs::create_dir(&manual).unwrap();
    fs::write(manual.join(USED_FILE), b"").unwrap();
    set_mtime(&manual.join(USED_FILE), old);
    fs::write(manual.join("keep.txt"), "precious\n").unwrap();

    // Dotted non-dot directory (invalid entry label) even with key.json + old `used`.
    let dotted = repo.cache().join("custom.dir");
    fs::create_dir(&dotted).unwrap();
    fs::write(dotted.join(KEY_FILE), "{}\n").unwrap();
    fs::write(dotted.join(USED_FILE), b"").unwrap();
    set_mtime(&dotted.join(USED_FILE), old);

    // Directory whose key.json is a symlink to an external file is not owned.
    let outside = repo.root.join("outside-key-target");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("key.json"), "{}\n").unwrap();
    let sym_key = repo.cache().join("symlink-key-entry");
    fs::create_dir(&sym_key).unwrap();
    symlink(outside.join("key.json"), sym_key.join(KEY_FILE)).unwrap();
    fs::write(sym_key.join(USED_FILE), b"").unwrap();
    set_mtime(&sym_key.join(USED_FILE), old);

    let removed = prune(&repo.cache(), None, Some(now)).unwrap();
    assert_eq!(removed, vec!["generated-old"]);
    assert_eq!(
        fs::read_to_string(manual.join("keep.txt")).unwrap(),
        "precious\n"
    );
    assert!(dotted.is_dir());
    assert!(sym_key.is_dir());
    assert!(
        fs::symlink_metadata(repo.cache().join(".manual-notes.lock")).is_err(),
        "unowned directory must not even get a lock file created"
    );

    // Negative control: prune refuses a symlinked cache directory without
    // deleting entries from its external target.
    let real_other_cache = repo.root.join("other-cache");
    seed_prune_entries(&real_other_cache, &[("generated-ext", old)]);
    let sym_cache = repo.root.join("symlinked-cache");
    symlink(&real_other_cache, &sym_cache).unwrap();
    let err = prune(&sym_cache, None, Some(now)).unwrap_err();
    assert!(matches!(err, Error::BuildFailed(_)), "got {err:?}");
    assert!(real_other_cache.join("generated-ext").is_dir());
}

#[test]
fn reuse_checks_the_stored_identity_before_updating_the_timestamp() {
    let repo = ScratchRepo::new("li-identity");
    let wt = repo.worktree("consumer");
    link_with(&wt, &repo.options(), |_, _, _, output| {
        fs::create_dir(output)?;
        Ok(())
    })
    .unwrap();
    let dir = repo.entry_of(&wt, ENTRIES[0].name);
    let used = dir.join(USED_FILE);
    fs::remove_file(&used).unwrap();
    let key = dir.join(KEY_FILE);
    let valid = fs::read(&key).unwrap();
    for invalid in [b"{}\n".to_vec(), [valid.as_slice(), b"x"].concat()] {
        fs::remove_file(&key).unwrap();
        fs::write(&key, invalid).unwrap();
        let err = link_with(&wt, &repo.options(), |_, _, _, _| {
            panic!("refuse invalid entry")
        })
        .unwrap_err();
        assert!(err.to_string().contains("cache identity mismatch"), "{err}");
        assert!(!used.exists());
    }
    fs::remove_file(&key).unwrap();
    fs::write(&key, valid).unwrap();
    link_with(&wt, &repo.options(), |_, _, _, _| {
        panic!("reuse valid entry")
    })
    .unwrap();
    assert!(used.is_file());
}

#[test]
fn invalid_or_missing_build_output_cannot_be_published_or_reused() {
    let repo = ScratchRepo::new("li-missing-output");
    let wt = repo.worktree("consumer");
    for wrong_type in [false, true] {
        let result = link_with(&wt, &repo.options(), |_, _, _, output| {
            if wrong_type {
                fs::write(output, b"not a directory")?;
            }
            Ok(())
        });
        assert!(matches!(result, Err(Error::BuildFailed(_))), "{result:?}");
        assert!(dir_names(&repo.cache()).is_empty());
    }
    link_with(&wt, &repo.options(), |_, _, _, output| {
        fs::create_dir(output)?;
        Ok(())
    })
    .unwrap();
    let dir = repo.entry_of(&wt, ENTRIES[0].name);
    fs::remove_dir(dir.join(ENTRIES[0].name)).unwrap();
    let err = link_with(&wt, &repo.options(), |_, _, _, _| {
        panic!("incomplete entry")
    })
    .unwrap_err();
    assert!(matches!(err, Error::BuildFailed(_)), "{err}");
}

#[test]
fn cache_permissions_never_follow_a_hard_link_to_an_unrelated_file() {
    let repo = ScratchRepo::new("li-hard-link");
    let wt = repo.worktree("consumer");
    let external = repo.main.join("unrelated");
    fs::write(&external, b"retained").unwrap();
    fs::set_permissions(&external, Permissions::from_mode(0o644)).unwrap();
    let initial = fs::metadata(&external).unwrap();
    let unchanged = || {
        let meta = fs::metadata(&external).unwrap();
        assert_eq!(meta.mode(), initial.mode());
        assert_eq!(meta.modified().unwrap(), initial.modified().unwrap());
        assert_eq!(fs::read(&external).unwrap(), b"retained");
    };
    let result = link_with(&wt, &repo.options(), |_, _, _, output| {
        fs::create_dir(output)?;
        fs::hard_link(&external, output.join("shared"))?;
        Ok(())
    });
    unchanged();
    assert!(result.is_err());
    link_with(&wt, &repo.options(), |_, _, _, output| {
        fs::create_dir(output)?;
        Ok(())
    })
    .unwrap();
    let dir = repo.entry_of(&wt, ENTRIES[0].name);
    for marker in [USED_FILE, KEY_FILE] {
        let path = dir.join(marker);
        fs::remove_file(&path).unwrap();
        fs::hard_link(&external, &path).unwrap();
        let result = link_with(&wt, &repo.options(), |_, _, _, _| panic!("linked marker"));
        unchanged();
        assert!(result.is_err());
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn build_output_symlinks_and_extra_staging_entries_are_refused_before_publish() {
    let repo = ScratchRepo::new("li-payload-symlink");
    let wt = repo.worktree("consumer");
    let outside = repo.root.join("outside-writable.txt");
    fs::write(&outside, b"original\n").unwrap();
    fs::set_permissions(&outside, Permissions::from_mode(0o644)).unwrap();

    // 1. Symlink inside payload output must never be published into the frozen cache.
    let err = link_with(&wt, &repo.options(), |_, _, _, output| {
        fs::create_dir(output)?;
        symlink(&outside, output.join("escape.txt"))?;
        Ok(())
    })
    .unwrap_err();
    assert!(
        matches!(err, Error::BuildFailed(_) | Error::Io(_)),
        "{err:?}"
    );
    assert!(dir_names(&repo.cache()).is_empty());

    // 2. Unexpected sibling symlink in staging must also be refused.
    let err = link_with(&wt, &repo.options(), |_, _, _, output| {
        fs::create_dir(output)?;
        symlink(&outside, output.parent().unwrap().join("extra-escape"))?;
        Ok(())
    })
    .unwrap_err();
    assert!(
        matches!(err, Error::BuildFailed(_) | Error::Io(_)),
        "{err:?}"
    );
    assert!(dir_names(&repo.cache()).is_empty());
}

#[test]
fn rejected_cache_entry_keeps_original_permissions_on_identity_mismatch() {
    let repo = ScratchRepo::new("li-reject-no-chmod");
    let wt = repo.worktree("consumer");
    let wt2 = repo.worktree("consumer2");
    link_with(&wt, &repo.options(), |_, _, _, output| {
        fs::create_dir(output)?;
        Ok(())
    })
    .unwrap();
    let dir = repo.entry_of(&wt, ENTRIES[0].name);
    let key = dir.join(KEY_FILE);
    fs::remove_file(&key).unwrap();
    fs::write(&key, b"{\"wrong\": true}\n").unwrap();
    fs::set_permissions(&dir, Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&key, Permissions::from_mode(0o644)).unwrap();

    let err = link_with(&wt2, &repo.options(), |_, _, _, _| panic!("must refuse")).unwrap_err();
    assert!(err.to_string().contains("cache identity mismatch"), "{err}");
    assert_eq!(fs::symlink_metadata(&dir).unwrap().mode() & 0o7777, 0o755);
    assert_eq!(fs::symlink_metadata(&key).unwrap().mode() & 0o7777, 0o644);
}

#[test]
fn accepts_only_a_direct_version_sibling_and_checks_it_again_on_reuse() {
    // The Unix pack installer atomically renames a link to a sibling.
    let repo = ScratchRepo::new("li-pack-install");
    let wt = repo.worktree("author");
    let next = repo.worktree("consumer");
    let version = ".runtime-pack.v20261012T110040029832Z-163";
    let name = ENTRIES[0].name;
    link_with(&wt, &repo.options(), |_, _, _, output| {
        let target = output.with_file_name(version);
        fs::create_dir(&target)?;
        fs::write(target.join("asset"), b"complete")?;
        symlink(version, output)?;
        Ok(())
    })
    .unwrap();
    let dir = repo.entry_of(&wt, name);
    let version_dir = dir.join(version);
    assert_eq!(fs::read(wt.join(name).join("asset")).unwrap(), b"complete");
    // Previously published entries have group/world read bits. Their identity
    // stays the same when the cache is restricted to the owner.
    fs::set_permissions(&dir, Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&version_dir, Permissions::from_mode(0o555)).unwrap();
    fs::set_permissions(version_dir.join("asset"), Permissions::from_mode(0o444)).unwrap();
    link_with(&next, &repo.options(), |_, _, _, _| panic!("rebuilt")).unwrap();
    assert_eq!(fs::canonicalize(next.join(name)).unwrap(), version_dir);
    assert_eq!(fs::metadata(&version_dir).unwrap().mode() & 0o777, 0o500);
    assert_eq!(
        fs::metadata(version_dir.join("asset")).unwrap().mode() & 0o777,
        0o400
    );
    let third = repo.worktree("late");
    fs::set_permissions(&version_dir, Permissions::from_mode(0o700)).unwrap();
    symlink(&repo.main, version_dir.join("external")).unwrap();
    let err = link_with(&third, &repo.options(), |_, _, _, _| panic!("rebuilt")).unwrap_err();
    assert!(matches!(err, Error::BuildFailed(_)), "{err}");
    assert!(!third.join(name).is_symlink());
}

#[test]
fn rejects_indirect_versions_and_unexpected_staging_files() {
    let repo = ScratchRepo::new("li-staging-sibling");
    let wt = repo.worktree("consumer");
    let version = ".runtime-pack.v20261012T110040029832Z-163";
    let external = repo.root.join("protected");
    fs::create_dir(&external).unwrap();
    fs::set_permissions(&external, Permissions::from_mode(0o750)).unwrap();
    for variant in ["outside", "chain", "extraneous", "extra-file", "dot-dot"] {
        let failure = link_with(&wt, &repo.options(), |_, _, _, output| {
            let target = output.with_file_name(version);
            match variant {
                "outside" => symlink(&external, output)?,
                "chain" => {
                    symlink(&external, &target)?;
                    symlink(version, output)?;
                }
                "extraneous" => {
                    fs::create_dir(&target)?;
                    fs::create_dir(output)?;
                }
                "extra-file" => {
                    fs::write(output.with_file_name("backup"), b"extra")?;
                    fs::create_dir(output)?;
                }
                "dot-dot" => {
                    fs::create_dir(&target)?;
                    symlink(format!("{version}/../{version}"), output)?;
                }
                _ => unreachable!(),
            }
            Ok(())
        });
        assert!(failure.is_err(), "{variant}");
        assert_eq!(fs::metadata(&external).unwrap().mode() & 0o777, 0o750);
        assert!(dir_names(&repo.cache()).is_empty(), "{variant}");
    }
}

#[test]
fn stop_during_prune_preserves_the_next_entry_and_prevents_the_final_link() {
    use nix::sys::signal::{Signal, raise};
    use psiv_gate::supervise;
    use std::process::Command;

    // Run signal handling in a separate process. Inject SIGTERM at the
    // second lock so neither timing nor directory size decides the test.
    let marker = "PSIV_PRUNE_SIGNAL_CHILD";
    if std::env::var_os(marker).is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(marker, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let repo = ScratchRepo::new("li-prune-at-lock");
    let wt = repo.worktree("consumer");
    let cache = repo.cache();
    fs::create_dir_all(&cache).unwrap();
    for label in ["generated-a", "generated-b", "generated-c"] {
        let path = cache.join(label);
        fs::create_dir(&path).unwrap();
        fs::write(path.join(KEY_FILE), b"{}\n").unwrap();
        fs::write(path.join(USED_FILE), b"").unwrap();
    }
    let mut options = repo.options();
    options.prune_after = Duration::ZERO;
    options.on_before_try_lock = Some(Arc::new(|lock| {
        if lock.ends_with(".generated-b.lock") {
            raise(Signal::SIGTERM).unwrap();
        }
    }));
    supervise::install().unwrap();
    let result = link_with(&wt, &options, |_, _, _, output| {
        fs::create_dir(output)?;
        Ok(())
    });
    assert_eq!(supervise::stopped().unwrap(), Some(Signal::SIGTERM as u8));
    assert!(!cache.join("generated-a").exists());
    assert!(cache.join("generated-b").is_dir());
    assert!(cache.join("generated-c").is_dir());
    assert!(!wt.join(ENTRIES[0].name).is_symlink());
    assert!(
        matches!(result, Err(Error::Io(ref e)) if e.kind() == std::io::ErrorKind::Interrupted),
        "{result:?}"
    );
}
