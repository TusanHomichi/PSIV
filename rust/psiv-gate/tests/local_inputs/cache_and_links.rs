//! Shared cache, refusal, symlink, read-only, frame, and gate-input tests.

use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::sync::{Arc, Mutex};

use psiv_gate::local_inputs::{
    ENTRIES, EXIT_REFUSED, Error, KEY_FILE, LinkOptions, ROM_NAME, USED_FILE, key_digest,
    link_with, run_cli_in,
};

use super::support::{
    Builds, FRAMES, ScratchRepo, collect_paths, dir_names, git, is_effective_root,
};

// ---------------------------------------------------------------------------
// SharedCacheCase
// ---------------------------------------------------------------------------

#[test]
fn shared_cache_is_reusable_while_a_native_snapshot_pins_frozen_files() {
    let repo = ScratchRepo::new("li-live-snapshot");
    let worker = repo.worktree("worker");
    let replay = repo.worktree("replay");
    link_with(&replay, &repo.options(), |_, _, _, output| {
        fs::create_dir(output)?;
        fs::write(output.join("manifest.json"), b"frozen")?;
        Ok(())
    })
    .unwrap();

    // The native verifier keeps the resolved directory alive by linking its
    // files into the independent run root. Reuse must leave the pins alone.
    let cached = replay.join(ENTRIES[0].name).join("manifest.json");
    let snapshot = repo.main.join("pinned-manifest");
    fs::hard_link(&cached, &snapshot).unwrap();
    let reuse = || {
        link_with(&worker, &repo.options(), |_, _, _, _| {
            panic!("unneeded rebuild")
        })
    };
    for mode in [0o400, 0o444] {
        fs::set_permissions(&cached, fs::Permissions::from_mode(mode)).unwrap();
        reuse().expect("a native replay can share the frozen pack");
        let meta = fs::metadata(&snapshot).unwrap();
        assert_eq!(meta.ino(), fs::metadata(&cached).unwrap().ino());
        assert_eq!(meta.mode() & 0o7777, mode);
        assert_eq!(meta.nlink(), 2);
    }
    fs::set_permissions(&cached, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(reuse().is_err(), "writable aliases must be refused");
    assert_eq!(fs::metadata(&snapshot).unwrap().mode() & 0o7777, 0o600);
    fs::set_permissions(&cached, fs::Permissions::from_mode(0o444)).unwrap();
    fs::remove_file(&snapshot).unwrap();
    reuse().expect("the last snapshot has gone");
    assert_eq!(fs::metadata(&cached).unwrap().mode() & 0o7777, 0o400);
}

#[test]
fn a_builder_cannot_publish_a_hard_link_even_if_it_started_read_only() {
    let repo = ScratchRepo::new("li-frozen-alias");
    let worker = repo.worktree("worker");
    let external = repo.main.join("shared");
    fs::write(&external, b"elsewhere").unwrap();
    fs::set_permissions(&external, fs::Permissions::from_mode(0o400)).unwrap();
    let result = link_with(&worker, &repo.options(), |_, _, _, output| {
        fs::create_dir(output)?;
        fs::hard_link(&external, output.join("content"))?;
        Ok(())
    });
    assert!(result.is_err());
    let meta = fs::metadata(&external).unwrap();
    assert_eq!(meta.mode() & 0o7777, 0o400);
    assert_eq!(meta.nlink(), 1);
    assert_eq!(fs::read(&external).unwrap(), b"elsewhere");
}

#[test]
fn shared_cache_two_worktrees_at_one_commit_build_the_pack_once() {
    let repo = ScratchRepo::new("li-shared-once");
    let builds = Builds::new();
    let first = repo.worktree("first");
    let second = repo.worktree("second");

    link_with(&first, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();
    link_with(&second, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();

    assert_eq!(builds.names(), vec!["runtime-pack"]);
    assert!(
        fs::symlink_metadata(second.join("runtime-pack"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        repo.entry_of(&first, "runtime-pack"),
        repo.entry_of(&second, "runtime-pack")
    );
    assert_eq!(builds.builder(&second, "runtime-pack"), "first");
    assert!(
        repo.entry_of(&second, "runtime-pack")
            .join(USED_FILE)
            .is_file()
    );
    assert_eq!(
        fs::canonicalize(second.join("reference")).unwrap(),
        fs::canonicalize(repo.main.join("reference")).unwrap()
    );
    let frame = second.join(FRAMES).join("frame.png");
    assert!(
        fs::symlink_metadata(&frame)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read(&frame).unwrap(), b"png");
    assert!(git(&second, &["status", "--porcelain"]).is_empty());
}

#[test]
fn shared_cache_negative_control_changed_non_keyed_tool_builds_nothing() {
    let repo = ScratchRepo::new("li-shared-tool");
    let builds = Builds::new();
    let old = repo.worktree("old");
    link_with(&old, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();

    repo.commit("tools/local_inputs.py", "TOOL = 2\n");
    let new = repo.worktree("new");
    link_with(&new, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();

    assert_eq!(builds.names(), vec!["runtime-pack"]);
    assert_eq!(
        repo.entry_of(&old, "runtime-pack"),
        repo.entry_of(&new, "runtime-pack")
    );
}

#[test]
fn shared_cache_negative_control_another_crate_builds_nothing() {
    let repo = ScratchRepo::new("li-shared-crate");
    let builds = Builds::new();
    let old = repo.worktree("old");
    link_with(&old, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();

    repo.commit("rust/psiv-frame/src/lib.rs", "// 2\n");
    let new = repo.worktree("new");
    link_with(&new, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();

    assert_eq!(builds.names(), vec!["runtime-pack"]);
    assert_eq!(
        repo.entry_of(&old, "runtime-pack"),
        repo.entry_of(&new, "runtime-pack")
    );
}

#[test]
fn shared_cache_changed_fixture_builds_the_pack() {
    let repo = ScratchRepo::new("li-shared-fixture");
    let builds = Builds::new();
    let old = repo.worktree("old");
    link_with(&old, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();

    repo.commit("oracle/fixtures/receipt.json", "{\"frames\": 1}\n");
    let new = repo.worktree("new");
    link_with(&new, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();

    assert_eq!(
        builds.calls()[1..],
        [("runtime-pack".to_owned(), "new".to_owned())]
    );
}

// ---------------------------------------------------------------------------
// RefusalCase
// ---------------------------------------------------------------------------

#[test]
fn refusal_uncommitted_changes_under_keyed_path_are_refused() {
    for relative in [
        "oracle/fixtures/new.json",
        "rust/psiv-pack/new.rs",
        "rust/psiv-runtime/src/lib.rs",
        "rust/Cargo.lock",
    ] {
        let repo = ScratchRepo::new("li-refuse-dirty");
        let worktree = repo.worktree(&format!("dirty-{}", relative.replace('/', "-")));
        fs::write(worktree.join(relative), "uncommitted\n").unwrap();

        let builds = Builds::new();
        let err = link_with(&worktree, &repo.options(), |e, w, s, o| {
            builds.run(e, w, s, o)
        })
        .unwrap_err();
        match err {
            Error::Refused(msg) => {
                assert!(
                    msg.contains("uncommitted changes") && msg.contains(&format!("({relative})")),
                    "unexpected refusal for {relative}: {msg}"
                );
            }
            other => panic!("expected Refused for {relative}, got {other:?}"),
        }
        assert!(fs::symlink_metadata(worktree.join("reference")).is_err());
        assert!(!repo.cache().exists());
    }
}

#[test]
fn refusal_negative_control_changes_elsewhere_are_not() {
    let repo = ScratchRepo::new("li-refuse-elsewhere");
    let worktree = repo.worktree("elsewhere");
    fs::write(worktree.join("README.md"), "edited\n").unwrap();
    fs::write(worktree.join("tools/local_inputs.py"), "TOOL = 3\n").unwrap();
    fs::write(worktree.join("rust/psiv-frame/src/lib.rs"), "// edited\n").unwrap();

    let builds = Builds::new();
    link_with(&worktree, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();
    assert!(
        fs::symlink_metadata(worktree.join("runtime-pack"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn refusal_main_checkout_is_refused() {
    let repo = ScratchRepo::new("li-refuse-main");
    let builds = Builds::new();
    let err = link_with(&repo.main, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap_err();
    match err {
        Error::Refused(msg) => assert!(msg.contains("main checkout"), "{msg}"),
        other => panic!("expected Refused, got {other:?}"),
    }
}

#[test]
fn refusal_cli_on_main_checkout_refuses_with_exit_2() {
    let repo = ScratchRepo::new("li-refuse-cli");
    let builds = Builds::new();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run_cli_in(
        &repo.main,
        &["link".to_owned()],
        &LinkOptions::default(),
        |e, w, s, o| builds.run(e, w, s, o),
        &mut stdout,
        &mut stderr,
    );
    let err_text = String::from_utf8_lossy(&stderr);
    assert_eq!(code, EXIT_REFUSED, "stderr: {err_text}");
    assert!(err_text.contains("main checkout"), "stderr: {err_text}");
}

#[test]
fn refusal_missing_rom_is_refused() {
    let repo = ScratchRepo::new("li-refuse-rom");
    fs::remove_file(repo.main.join(ROM_NAME)).unwrap();
    let worktree = repo.worktree("first");
    let builds = Builds::new();
    let err = link_with(&worktree, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap_err();
    match err {
        Error::Refused(msg) => assert!(msg.contains("no ROM"), "{msg}"),
        other => panic!("expected Refused, got {other:?}"),
    }
}

#[test]
fn dirty_refusal_truncates_after_five_paths() {
    let repo = ScratchRepo::new("li-dirty-trunc");
    let worktree = repo.worktree("many-dirty");
    for i in 0..7 {
        fs::write(worktree.join(format!("rust/psiv-pack/f{i}.rs")), "x\n").unwrap();
    }
    let builds = Builds::new();
    let err = link_with(&worktree, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap_err();
    match err {
        Error::Refused(msg) => {
            assert!(msg.contains(", ..."), "expected truncation suffix: {msg}");
        }
        other => panic!("expected Refused, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// LinkCase
// ---------------------------------------------------------------------------

#[test]
fn link_stale_link_is_repointed() {
    let repo = ScratchRepo::new("li-repoint");
    fs::create_dir(repo.main.join("runtime-pack")).unwrap();
    let worktree = repo.worktree("first");
    symlink(
        repo.main.join("runtime-pack"),
        worktree.join("runtime-pack"),
    )
    .unwrap();

    let builds = Builds::new();
    link_with(&worktree, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();
    assert_eq!(builds.builder(&worktree, "runtime-pack"), "first");
}

#[test]
fn link_own_directory_is_kept() {
    let repo = ScratchRepo::new("li-keep-own");
    let worktree = repo.worktree("first");
    fs::create_dir(worktree.join("runtime-pack")).unwrap();
    fs::create_dir(worktree.join("reference")).unwrap();

    let builds = Builds::new();
    link_with(&worktree, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();
    assert!(
        !fs::symlink_metadata(worktree.join("runtime-pack"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        !fs::symlink_metadata(worktree.join("reference"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        repo.said_lines()
            .iter()
            .any(|line| line.contains("runtime-pack: kept this worktree's own"))
    );
}

#[test]
fn dangling_symlink_repointed_for_cached_and_preserved_for_non_cached() {
    let repo = ScratchRepo::new("li-dangling");
    let worktree = repo.worktree("first");
    symlink(
        repo.root.join("nonexistent-pack"),
        worktree.join("runtime-pack"),
    )
    .unwrap();
    symlink(
        repo.root.join("nonexistent-ref"),
        worktree.join("reference"),
    )
    .unwrap();

    let builds = Builds::new();
    link_with(&worktree, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();

    // Cached entry's dangling symlink is repointed to the built pack.
    assert_eq!(builds.builder(&worktree, "runtime-pack"), "first");
    // Non-cached entry's existing (even dangling) symlink is not clobbered.
    assert_eq!(
        fs::read_link(worktree.join("reference")).unwrap(),
        repo.root.join("nonexistent-ref")
    );
}

#[test]
fn link_from_worktree_subdirectory_links_at_worktree_root() {
    let repo = ScratchRepo::new("li-subdir");
    let worktree = repo.worktree("first");
    let builds = Builds::new();
    link_with(
        &worktree.join("rust/psiv-pack/src"),
        &repo.options(),
        |e, w, s, o| builds.run(e, w, s, o),
    )
    .unwrap();
    assert_eq!(builds.builder(&worktree, "runtime-pack"), "first");
    assert!(worktree.join("reference").is_dir());
}

// ---------------------------------------------------------------------------
// ReadOnlyCase
// ---------------------------------------------------------------------------

#[test]
fn read_only_entry_is_read_only_once_built() {
    let repo = ScratchRepo::new("li-ro-mode");
    let worktree = repo.worktree("first");
    let builds = Builds::with_contents();
    link_with(&worktree, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();

    let linked = worktree.join("runtime-pack");
    let mut to_check = vec![fs::canonicalize(&linked).unwrap()];
    to_check.extend(collect_paths(&fs::canonicalize(&linked).unwrap()));
    for path in to_check {
        let mode = fs::metadata(&path).unwrap().mode();
        assert_eq!(
            mode & 0o222,
            0,
            "{} should not be writable (mode {:o})",
            path.display(),
            mode
        );
    }
}

#[test]
fn read_only_write_through_link_is_refused() {
    if is_effective_root() {
        return;
    }
    let repo = ScratchRepo::new("li-ro-write");
    let worktree = repo.worktree("first");
    let builds = Builds::with_contents();
    link_with(&worktree, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();

    let entry = repo.entry_of(&worktree, "runtime-pack");
    let before: Vec<String> = collect_paths(&entry.join("runtime-pack"))
        .into_iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    for relative in ["new.json", "tables/new.json", "tables/table.json"] {
        let err = fs::write(
            worktree.join("runtime-pack").join(relative),
            "overwritten\n",
        )
        .unwrap_err();
        assert_eq!(
            err.kind(),
            io::ErrorKind::PermissionDenied,
            "expected PermissionDenied for {relative}, got {err:?}"
        );
    }
    let after: Vec<String> = collect_paths(&entry.join("runtime-pack"))
        .into_iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(after, before);
}

// ---------------------------------------------------------------------------
// FramesCase
// ---------------------------------------------------------------------------

#[test]
fn frames_worktrees_own_frame_shares_the_pack() {
    let repo = ScratchRepo::new("li-frames-own");
    let builds = Builds::new();
    let linked = repo.worktree("linked");
    link_with(&linked, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();

    let own = repo.worktree("own");
    fs::create_dir_all(own.join(FRAMES)).unwrap();
    fs::write(own.join(FRAMES).join("frame.png"), b"another png").unwrap();
    link_with(&own, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();

    assert_eq!(builds.calls().len(), 1);
    assert_eq!(
        repo.entry_of(&linked, "runtime-pack"),
        repo.entry_of(&own, "runtime-pack")
    );
    assert_eq!(
        fs::read(own.join(FRAMES).join("frame.png")).unwrap(),
        b"another png"
    );
}

#[test]
fn frames_changed_added_or_removed_in_main_builds_nothing() {
    let repo = ScratchRepo::new("li-frames-main");
    let builds = Builds::new();
    let before = repo.worktree("before");
    link_with(&before, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();

    // changed
    fs::write(repo.main.join(FRAMES).join("frame.png"), b"new png").unwrap();
    let wt_changed = repo.worktree("changed");
    link_with(&wt_changed, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();
    assert_eq!(builds.calls().len(), 1);

    // added
    fs::write(repo.main.join(FRAMES).join("frame2.png"), b"png 2").unwrap();
    let wt_added = repo.worktree("added");
    link_with(&wt_added, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();
    assert_eq!(builds.calls().len(), 1);

    // removed
    fs::remove_file(repo.main.join(FRAMES).join("frame.png")).unwrap();
    let wt_removed = repo.worktree("removed");
    link_with(&wt_removed, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();
    assert_eq!(builds.calls().len(), 1);
}

#[test]
fn frames_build_does_not_get_the_frames() {
    let repo = ScratchRepo::new("li-frames-absent");
    let builds = Builds::new();
    let first = repo.worktree("first");
    link_with(&first, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();

    assert!(first.join(FRAMES).join("frame.png").is_file());
    assert!(builds.inputs(&first, "runtime-pack").frames.is_empty());
}

// ---------------------------------------------------------------------------
// Gate input contract & key.json checks
// ---------------------------------------------------------------------------

#[test]
fn gate_inputs_every_keyed_rust_path_rebuilds_pack() {
    for relative in [
        "rust/psiv-pack/src/lib.rs",
        "rust/psiv-data/src/lib.rs",
        "rust/psiv-core/src/lib.rs",
        "rust/psiv-runtime/src/lib.rs",
        "rust/Cargo.lock",
        "rust/Cargo.toml",
    ] {
        let repo = ScratchRepo::new("li-gate-keyed");
        let builds = Builds::new();
        let old = repo.worktree("old");
        link_with(&old, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();

        let original = fs::read_to_string(repo.main.join(relative)).unwrap();
        repo.commit(relative, &format!("{original}// 2\n"));
        let new = repo.worktree("new");
        link_with(&new, &repo.options(), |e, w, s, o| builds.run(e, w, s, o)).unwrap();

        assert_eq!(
            builds.calls().last(),
            Some(&("runtime-pack".to_owned(), "new".to_owned())),
            "missing rebuild for {relative}"
        );
        assert_ne!(
            repo.entry_of(&old, "runtime-pack"),
            repo.entry_of(&new, "runtime-pack"),
            "cache key did not change for {relative}"
        );
    }
}

#[test]
fn gate_inputs_research_extract_is_neither_built_nor_linked() {
    let repo = ScratchRepo::new("li-gate-no-gen");
    fs::create_dir(repo.main.join("generated")).unwrap();
    fs::write(repo.main.join("generated/enemies.json"), "[]\n").unwrap();
    let worktree = repo.worktree("gate");
    let built = Arc::new(Mutex::new(Vec::<String>::new()));
    let b = Arc::clone(&built);

    link_with(&worktree, &repo.options(), move |entry, _w, _s, output| {
        b.lock().unwrap().push(entry.name.to_owned());
        fs::create_dir_all(output)?;
        Ok(())
    })
    .unwrap();

    assert_eq!(*built.lock().unwrap(), vec!["runtime-pack"]);
    assert!(
        fs::symlink_metadata(worktree.join("runtime-pack"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(fs::symlink_metadata(worktree.join("generated")).is_err());
    let entry_name = repo
        .entry_of(&worktree, "runtime-pack")
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(dir_names(&repo.cache()), vec![entry_name]);
}

#[test]
fn cache_key_json_and_digest_written_byte_for_byte() {
    let repo = ScratchRepo::new("li-key-json");
    let worktree = repo.worktree("first");
    let builds = Builds::new();
    link_with(&worktree, &repo.options(), |e, w, s, o| {
        builds.run(e, w, s, o)
    })
    .unwrap();

    let pack = &ENTRIES[0];
    let trees = pack.trees_at(&worktree).unwrap();
    let key = pack.key(trees, &repo.main.join(ROM_NAME)).unwrap();
    let expected_label = format!("runtime-pack-{}", key_digest(&key));
    let entry_dir = repo.entry_of(&worktree, "runtime-pack");
    assert_eq!(
        entry_dir.file_name().unwrap().to_string_lossy(),
        expected_label
    );

    let on_disk = fs::read_to_string(entry_dir.join(KEY_FILE)).unwrap();
    assert_eq!(on_disk, format!("{}\n", key.to_pretty_json()));
}
