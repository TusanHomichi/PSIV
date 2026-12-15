//! Refusal, rollback, release/cleanup, selective Git project files and
//! symlink/parent/recursive alias negative controls for `run_root`.

mod run_root_common;

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use psiv_native_verify::run_root::{
    CreateHooks, RUN_ROOT_RECORD, RunRootError, RunRootOptions, create_run_root,
    create_run_root_with_hooks, remove_run_root, repo_godot_files, snapshot_tree,
};
use run_root_common::{Checkout, sorted_names, write_file};

#[test]
fn missing_library_is_refused_before_creating_run_root() {
    let checkout = Checkout::new("rr-missing-lib");
    fs::remove_file(&checkout.library).expect("remove built library");
    let err = checkout.create("run").expect_err("missing library refused");
    assert!(err.to_string().contains("no built extension"), "{err}");
    assert!(!checkout.dir.join("run").exists());
}

#[test]
fn zero_projects_is_refused_before_creating_anything() {
    let checkout = Checkout::new("rr-zero-proj");
    let err = create_run_root(
        &checkout.dir.join("run"),
        &checkout.options().with_projects(0),
    )
    .expect_err("zero projects refused");
    assert!(err.to_string().contains("at least one project"), "{err}");
    assert!(!checkout.dir.join("run").exists());
}

#[test]
fn existing_run_root_directory_or_symlink_is_refused() {
    let checkout = Checkout::new("rr-existing");
    let target = checkout.dir.join("run");
    fs::create_dir(&target).expect("pre-create dir");
    write_file(&target.join("foreign.txt"), b"keep");
    let err = checkout.create("run").expect_err("existing dir refused");
    assert!(err.to_string().contains("cannot create"), "{err}");
    assert_eq!(
        fs::read_to_string(target.join("foreign.txt")).expect("untouched"),
        "keep"
    );

    #[cfg(unix)]
    {
        let dangling = checkout.dir.join("dangling-run");
        std::os::unix::fs::symlink(checkout.dir.join("nowhere"), &dangling).expect("dangling link");
        assert!(checkout.create("dangling-run").is_err());
        assert!(fs::symlink_metadata(&dangling).is_ok());
    }
}

#[test]
fn release_keeps_record_and_removal_refuses_non_run_root_directories() {
    let checkout = Checkout::new("rr-release-refuse");
    let made = create_run_root(
        &checkout.dir.join("run"),
        &checkout.options().with_projects(2),
    )
    .expect("create run root");

    made.release().expect("release");
    assert_eq!(sorted_names(&made.root), [RUN_ROOT_RECORD]);
    assert!(checkout.library.is_file());
    assert!(
        checkout
            .default_pack_target()
            .join("manifest.json")
            .is_file()
    );

    remove_run_root(&made.root, false).expect("remove released root");
    assert!(!made.root.exists());

    let err = remove_run_root(&checkout.source, false).expect_err("refuse checkout");
    assert!(err.to_string().contains("is not a run root"), "{err}");
    assert!(checkout.source.join("godot/project.godot").is_file());
}

#[test]
fn read_only_directories_in_run_root_are_removed_without_chmodding_hardlinked_pack_files() {
    let checkout = Checkout::new("rr-ro-dirs");
    checkout.replace_pack_with_real_dir("legacy");
    let source_manifest = checkout.source.join("runtime-pack/manifest.json");
    #[cfg(unix)]
    fs::set_permissions(&source_manifest, fs::Permissions::from_mode(0o444))
        .expect("freeze pack manifest mode");

    let made = checkout.create("run").expect("create run root");
    let locked = made.project().join(".godot/locked");
    fs::create_dir_all(&locked).expect("create locked dir");
    write_file(&locked.join("file"), b"kept by a run");

    #[cfg(unix)]
    struct UnlockGuard<'a> {
        dirs: [&'a Path; 2],
    }

    #[cfg(unix)]
    impl Drop for UnlockGuard<'_> {
        fn drop(&mut self) {
            for dir in self.dirs {
                if dir.exists() {
                    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o755));
                }
            }
        }
    }

    #[cfg(unix)]
    let _unlock = UnlockGuard {
        dirs: [made.project(), locked.as_path()],
    };
    #[cfg(unix)]
    {
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).expect("chmod locked");
        fs::set_permissions(made.project(), fs::Permissions::from_mode(0o555))
            .expect("chmod project");
    }

    remove_run_root(&made.root, false).expect("remove run root with read-only dirs");
    assert!(!made.root.exists());
    #[cfg(unix)]
    assert_eq!(
        fs::metadata(&source_manifest)
            .expect("stat source manifest")
            .permissions()
            .mode()
            & 0o777,
        0o444,
        "cleanup must not mutate hard-linked source file permissions"
    );
}

#[test]
fn partial_run_root_failure_rolls_back_and_frees_path() {
    let checkout = Checkout::new("rr-rollback");
    let mut calls = 0_usize;
    let mut failing_prepare = |_project: &Path| {
        calls += 1;
        if calls == 2 {
            return Err(RunRootError::new("cannot write the index"));
        }
        Ok(true)
    };
    let mut hooks = CreateHooks {
        prepare: Some(&mut failing_prepare),
        snapshot_tree: None,
    };
    let err = create_run_root_with_hooks(
        &checkout.dir.join("run"),
        &checkout.options().with_projects(2),
        &mut hooks,
    )
    .expect_err("second prepare failure rolls back");
    assert!(err.to_string().contains("cannot write the index"), "{err}");
    assert!(!checkout.dir.join("run").exists());

    // The same path is completely free for a fresh run root.
    let retry = checkout.create("run").expect("recreate after rollback");
    assert!(retry.root.is_dir());
}

#[test]
fn negative_control_half_root_without_record_is_refused() {
    let checkout = Checkout::new("rr-half-root");
    let half = checkout.dir.join("run");
    fs::create_dir_all(half.join("rust/target/debug")).expect("half root");
    let err = remove_run_root(&half, false).expect_err("half root refused");
    assert!(err.to_string().contains("is not a run root"), "{err}");
    assert!(half.is_dir());
}

#[test]
fn release_removes_only_managed_entries_and_leaves_foreign_files() {
    let checkout = Checkout::new("rr-foreign-release");
    let made = create_run_root(
        &checkout.dir.join("run"),
        &checkout.options().with_projects(2),
    )
    .expect("create run root");
    write_file(&made.root.join("native.json"), b"evidence");

    made.release().expect("release");
    assert_eq!(sorted_names(&made.root), ["native.json", RUN_ROOT_RECORD]);

    let err = remove_run_root(&made.root, false).expect_err("foreign file blocks removal");
    assert!(err.to_string().contains("native.json"), "{err}");
    assert_eq!(
        fs::read_to_string(made.root.join("native.json")).expect("read evidence"),
        "evidence"
    );
}

#[test]
fn foreign_file_keeps_record_so_retry_after_cleanup_succeeds() {
    let checkout = Checkout::new("rr-foreign-retry");
    let made = checkout.create("run").expect("create run root");
    write_file(&made.root.join("native.json"), b"evidence");

    let err = remove_run_root(&made.root, false).expect_err("foreign file refused");
    assert!(err.to_string().contains("native.json"), "{err}");
    assert!(made.root.join(RUN_ROOT_RECORD).is_file());

    fs::remove_file(made.root.join("native.json")).expect("remove foreign file");
    remove_run_root(&made.root, false).expect("retry removal succeeds");
    assert!(!made.root.exists());
}

#[test]
fn selective_git_project_files_exclude_ignored_deleted_and_outside_files() {
    let checkout = Checkout::new("rr-git-select");
    write_file(
        &checkout.source.join(".gitignore"),
        b"godot/.godot/\n*.tmp\n",
    );
    write_file(&checkout.source.join("README.md"), b"outside godot\n");
    write_file(&checkout.source.join("godot/tracked.gd"), b"tracked\n");
    write_file(&checkout.source.join("godot/deleted.gd"), b"deleted\n");
    checkout.git(&["add", "-A"]);

    // Unstaged non-ignored file is included; gitignored and deleted files are excluded.
    write_file(
        &checkout.source.join("godot/sub/unstaged.gd"),
        b"unstaged\n",
    );
    write_file(
        &checkout.source.join("godot/.godot/cache.bin"),
        b"ignored\n",
    );
    write_file(&checkout.source.join("godot/scratch.tmp"), b"ignored\n");
    fs::remove_file(checkout.source.join("godot/deleted.gd")).expect("delete tracked file");

    let listed = repo_godot_files(&checkout.source).expect("list godot files");
    assert_eq!(
        listed,
        [
            "godot/project.godot",
            "godot/psiv.gdextension",
            "godot/sub/unstaged.gd",
            "godot/tracked.gd",
        ]
    );

    let made = checkout.create("run").expect("create from selective git");
    assert!(made.project().join("tracked.gd").is_file());
    assert!(made.project().join("sub/unstaged.gd").is_file());
    assert!(!made.project().join("deleted.gd").exists());
    assert!(!made.project().join("scratch.tmp").exists());
    assert!(!made.project().join(".godot/cache.bin").exists());
    assert!(!made.root.join("README.md").exists());
}

#[test]
fn non_git_checkout_and_missing_project_godot_are_refused() {
    let scratch = psiv_testkit::scratch_dir("rr-non-git");
    let plain = scratch.join("plain");
    write_file(&plain.join("godot/project.godot"), b"[application]\n");
    write_file(&plain.join("rust/target/debug/libpsiv_godot.so"), b"lib");
    let err = create_run_root(&scratch.join("run"), &RunRootOptions::new(&plain))
        .expect_err("non-git checkout refused");
    assert!(
        err.to_string().contains("cannot list the project's files"),
        "{err}"
    );
    assert!(!scratch.join("run").exists());

    let checkout = Checkout::new("rr-no-proj-file");
    fs::remove_file(checkout.source.join("godot/project.godot")).expect("remove project.godot");
    let err = checkout
        .create("run")
        .expect_err("missing project.godot refused");
    assert!(err.to_string().contains("holds no project.godot"), "{err}");
    assert!(!checkout.dir.join("run").exists());
}

#[test]
fn snapshot_tree_refuses_existing_target_without_deleting_it() {
    let checkout = Checkout::new("rr-tree-exists");
    let src = checkout.dir.join("pack-src");
    write_file(&src.join("manifest.json"), b"src");
    let existing = checkout.dir.join("existing-target");
    write_file(&existing.join("important.txt"), b"do-not-delete");

    let err = snapshot_tree(&src, &existing).expect_err("existing target refused");
    assert!(err.to_string().contains("already exists"), "{err}");
    assert_eq!(
        fs::read_to_string(existing.join("important.txt")).expect("preserved"),
        "do-not-delete"
    );
}

#[test]
fn snapshot_tree_refuses_symlinks_and_parent_or_recursive_aliases() {
    let checkout = Checkout::new("rr-tree-aliases");
    let src = checkout.dir.join("pack-src");
    write_file(&src.join("manifest.json"), b"src");

    // Self, recursive child, and parent-traversal targets are refused.
    assert!(snapshot_tree(&src, &src).is_err());
    assert!(snapshot_tree(&src, &src.join("nested")).is_err());
    assert!(snapshot_tree(&src, &checkout.dir.join("a/../b")).is_err());

    #[cfg(unix)]
    {
        let outside = checkout.dir.join("secret.txt");
        write_file(&outside, b"foreign-secret");
        std::os::unix::fs::symlink(&outside, src.join("escape.txt")).expect("symlink inside pack");
        let dst = checkout.dir.join("pack-dst");
        let err = snapshot_tree(&src, &dst).expect_err("symlink inside pack refused");
        assert!(err.to_string().contains("symbolic link"), "{err}");
        assert!(!dst.exists());
    }
}

#[test]
fn create_run_root_refuses_project_symlinks_and_parent_or_pack_aliases() {
    let checkout = Checkout::new("rr-create-aliases");
    // Root inside source/godot, inside pack, or containing `..` is refused before creation.
    assert!(create_run_root(&checkout.source.join("godot/subrun"), &checkout.options()).is_err());
    let active_pack = checkout.default_pack_target();
    assert!(create_run_root(&active_pack.join("subrun"), &checkout.options()).is_err());
    assert!(
        create_run_root(
            &checkout.packs.join("v1/subrun"),
            &checkout.options().with_pack(checkout.packs.join("v1")),
        )
        .is_err()
    );
    assert!(create_run_root(&checkout.dir.join("a/../run"), &checkout.options()).is_err());
    assert!(!checkout.source.join("godot/subrun").exists());
    assert!(!active_pack.join("subrun").exists());
    assert!(!checkout.packs.join("v1/subrun").exists());

    #[cfg(unix)]
    {
        let secret = checkout.dir.join("outside-secret.txt");
        write_file(&secret, b"do-not-copy");
        std::os::unix::fs::symlink(&secret, checkout.source.join("godot/escape.gd"))
            .expect("symlink in godot");
        let err = checkout
            .create("run")
            .expect_err("symlink inside godot/ refused");
        assert!(err.to_string().contains("symbolic link"), "{err}");
        assert!(!checkout.dir.join("run").exists());
    }
}

#[cfg(unix)]
#[test]
fn remove_run_root_refuses_symlink_root_or_record_and_never_follows_inner_symlinks() {
    let checkout = Checkout::new("rr-remove-symlinks");
    let made = checkout.create("run").expect("create run root");

    // A symlink pointing to a real run root must be refused.
    let root_alias = checkout.dir.join("root-alias");
    std::os::unix::fs::symlink(&made.root, &root_alias).expect("link to run root");
    let err = remove_run_root(&root_alias, false).expect_err("symlink root refused");
    assert!(err.to_string().contains("is not a run root"), "{err}");
    assert!(made.root.is_dir());
    for name in ["root-alias/", "root-alias/.", "root-alias/./"] {
        remove_run_root(&checkout.dir.join(name), false).expect_err("disguised symlink");
        assert!(made.record_path().is_file());
        assert!(made.root.join("godot/project.godot").is_file());
    }

    // A directory whose `run-root.json` is a symlink must be refused.
    let fake_root = checkout.dir.join("fake-root");
    fs::create_dir(&fake_root).expect("fake root");
    std::os::unix::fs::symlink(made.record_path(), fake_root.join(RUN_ROOT_RECORD))
        .expect("symlink record");
    write_file(&fake_root.join("godot/keep.txt"), b"owned-by-other");
    let err = remove_run_root(&fake_root, false).expect_err("symlink record refused");
    assert!(err.to_string().contains("is not a run root"), "{err}");
    assert_eq!(
        fs::read_to_string(fake_root.join("godot/keep.txt")).expect("untouched"),
        "owned-by-other"
    );

    // A symlink placed inside a managed dir must be unlinked without touching its target.
    let external_dir = checkout.dir.join("external-dir");
    write_file(&external_dir.join("keep.txt"), b"must-survive");
    std::os::unix::fs::symlink(&external_dir, made.project().join("external-link"))
        .expect("inner symlink");
    remove_run_root(&made.root, false).expect("remove run root with inner symlink");
    assert!(!made.root.exists());
    assert_eq!(
        fs::read_to_string(external_dir.join("keep.txt")).expect("external target survived"),
        "must-survive"
    );
}

#[test]
fn copied_or_malformed_markers_never_authorize_removal() {
    let checkout = Checkout::new("rr-foreign-marker");
    let made = checkout.create("run").unwrap();
    let other = checkout.dir.join("other");
    let guard = other.join("rust/owned-by-other");
    write_file(&guard, b"preserve");
    let record = fs::read(made.record_path()).unwrap();
    let incomplete =
        serde_json::to_vec(&serde_json::json!({"root": made.root, "incomplete": true})).unwrap();
    for data in [b"".as_slice(), b"{}", &record, &incomplete] {
        fs::write(other.join(RUN_ROOT_RECORD), data).unwrap();
        assert!(remove_run_root(&other, true).is_err());
        assert_eq!(fs::read(&guard).unwrap(), b"preserve");
    }
    made.remove().unwrap();
}

#[test]
fn unrecorded_project_numbers_are_foreign_entries() {
    let checkout = Checkout::new("rr-surplus-project");
    let made = checkout.create("run").unwrap();
    for name in ["godot-0", "godot-1", "godot-01", "godot-42"] {
        write_file(&made.root.join(name).join("unrelated"), b"keep");
    }
    made.release().unwrap();
    for name in ["godot-0", "godot-1", "godot-01", "godot-42"] {
        assert_eq!(
            fs::read(made.root.join(name).join("unrelated")).unwrap(),
            b"keep"
        );
    }
    assert!(!made.root.join("godot").exists());
    assert!(made.remove().is_err());
}
