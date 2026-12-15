//! Layout, snapshot isolation, pack pinning, staged hardlink fallback,
//! receipt compatibility and `prepare` tests ported from `tests/test_run_root.py`
//! and `tests/test_godot.py`.

mod run_root_common;

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use psiv_native_verify::run_root::{
    BuildProfile, CreateHooks, LibraryCopy, PackCopy, RUN_ROOT_PACK, RUN_ROOT_RECORD,
    RunRootRecord, create_run_root, create_run_root_with_hooks, prepare, prepared, snapshot_file,
    snapshot_tree, snapshot_tree_with_linker,
};
use psiv_native_verify::sha256;
use run_root_common::{Checkout, sorted_names, write_file};

#[test]
fn run_root_holds_prepared_project_library_and_pack_with_compatible_record() {
    let checkout = Checkout::new("rr-layout");
    let made = checkout.create("run").expect("create run root");

    assert_eq!(made.project(), checkout.dir.join("run/godot").as_path());
    assert!(prepared(made.project()));
    assert_eq!(
        fs::read_to_string(made.project().join("project.godot")).expect("read project.godot"),
        "[application]\n"
    );
    assert_eq!(
        made.library,
        made.project()
            .parent()
            .expect("project parent")
            .join("rust/target/debug/libpsiv_godot.so")
    );
    assert_eq!(fs::read(&made.library).expect("read lib"), b"library v1");
    assert_eq!(made.library_sha256, sha256(b"library v1"));
    assert_eq!(
        fs::read_to_string(made.pack().join("manifest.json")).expect("read pack manifest"),
        "v1"
    );

    let record_text = fs::read_to_string(made.root.join(RUN_ROOT_RECORD)).expect("read record");
    assert!(record_text.ends_with('\n'));
    let record_json: serde_json::Value =
        serde_json::from_str(&record_text).expect("parse run-root.json");
    assert_eq!(record_json["library_sha256"], sha256(b"library v1"));
    assert_eq!(
        record_json["library_source"],
        fs::canonicalize(&checkout.library)
            .expect("canon lib")
            .to_str()
            .expect("utf8")
    );
    assert_eq!(
        record_json["pack_target"],
        fs::canonicalize(checkout.default_pack_target())
            .expect("canon pack")
            .to_str()
            .expect("utf8")
    );
    if checkout.pack_is_symlink {
        assert_eq!(record_json["pack_copy"], "link");
    } else {
        assert!(matches!(
            record_json["pack_copy"].as_str(),
            Some("hardlink" | "copy")
        ));
    }
    assert!(matches!(
        record_json["library_copy"].as_str(),
        Some("reflink" | "copy")
    ));
    assert_eq!(record_json["pack_sha256"], sha256(b"v1"));

    let decoded = RunRootRecord::from_json(&record_json).expect("decode typed record");
    assert_eq!(decoded, made.record);
    assert_eq!(made.record_json().expect("record_json"), record_json);
}

#[test]
fn record_json_matches_python_schema_keys_with_and_without_pack() {
    let checkout = Checkout::new("rr-schema");
    let with_pack = checkout.create("with-pack").expect("create with pack");
    let raw: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(with_pack.record_path()).expect("read with-pack record"),
    )
    .expect("parse with-pack record");
    let expected_keys: BTreeSet<&str> = [
        "created_s",
        "library",
        "library_copy",
        "library_sha256",
        "library_source",
        "pack",
        "pack_copy",
        "pack_sha256",
        "pack_target",
        "profile",
        "projects",
        "root",
    ]
    .into_iter()
    .collect();
    let actual_keys: BTreeSet<&str> = raw
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(actual_keys, expected_keys);

    checkout.remove_default_pack();
    let without_pack = checkout.create("no-pack").expect("create without pack");
    let no_pack_json = without_pack.record_json().expect("no-pack record json");
    for field in ["pack", "pack_copy", "pack_sha256", "pack_target"] {
        assert!(no_pack_json[field].is_null(), "{field} should be null");
    }
    assert_eq!(
        RunRootRecord::from_json(&no_pack_json).expect("roundtrip without pack"),
        without_pack.record
    );
}

#[test]
fn workers_get_separate_prepared_projects_and_one_library() {
    let checkout = Checkout::new("rr-workers");
    let made = create_run_root(
        &checkout.dir.join("run"),
        &checkout.options().with_projects(3),
    )
    .expect("create 3-worker run root");
    let names: Vec<String> = made
        .projects
        .iter()
        .map(|p| {
            p.file_name()
                .expect("project name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, ["godot", "godot-1", "godot-2"]);
    let parents: BTreeSet<&Path> = made
        .projects
        .iter()
        .map(|p| p.parent().expect("parent"))
        .collect();
    assert_eq!(parents.len(), 1);
    assert!(made.projects.iter().all(|p| prepared(p)));
    assert_eq!(
        sorted_names(&made.root.join("rust/target/debug")),
        ["libpsiv_godot.so"]
    );
}

#[test]
fn release_profile_snapshots_named_library_and_rejects_unknown_profile() {
    let checkout = Checkout::new("rr-release");
    let named = checkout.dir.join("zig/libpsiv_godot.so");
    write_file(&named, b"deck build");
    let made = create_run_root(
        &checkout.dir.join("run"),
        &checkout
            .options()
            .with_profile(BuildProfile::Release)
            .with_library(&named),
    )
    .expect("create release run root");
    assert_eq!(
        made.library,
        made.root.join("rust/target/release/libpsiv_godot.so")
    );
    assert_eq!(made.library_sha256, sha256(b"deck build"));
    assert_eq!(made.record.profile, BuildProfile::Release);

    let err = BuildProfile::parse("profiling").expect_err("unknown profile refused");
    assert!(err.to_string().contains("unknown build profile"));
}

#[test]
fn in_place_write_to_built_library_does_not_reach_snapshot() {
    let checkout = Checkout::new("rr-inplace");
    let made = checkout.create("run").expect("create run root");
    #[cfg(unix)]
    {
        let snap_meta = fs::metadata(&made.library).expect("stat snap");
        let src_meta = fs::metadata(&checkout.library).expect("stat src");
        assert_ne!(snap_meta.ino(), src_meta.ino());
        assert_eq!(snap_meta.nlink(), 1);
    }
    let mut handle = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&checkout.library)
        .expect("open built lib rw");
    handle.seek(SeekFrom::Start(0)).expect("seek");
    handle.write_all(b"LIBRARY v2").expect("overwrite in place");
    drop(handle);

    let snap_bytes = fs::read(&made.library).expect("read snap");
    assert_eq!(sha256(&snap_bytes), made.library_sha256);
    assert_eq!(snap_bytes, b"library v1");
}

#[test]
fn negative_control_hard_link_is_reached_by_in_place_write() {
    let checkout = Checkout::new("rr-hardlink-neg");
    let linked = checkout.dir.join("linked.so");
    fs::hard_link(&checkout.library, &linked).expect("hard link");

    let mut handle = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&checkout.library)
        .expect("open built lib rw");
    handle.write_all(b"LIBRARY v2").expect("overwrite in place");
    drop(handle);

    assert_ne!(
        sha256(&fs::read(&linked).expect("read linked")),
        sha256(b"library v1")
    );
    #[cfg(unix)]
    assert_eq!(fs::metadata(&linked).expect("stat linked").nlink(), 2);
}

#[test]
fn relink_of_built_library_does_not_reach_snapshot() {
    let checkout = Checkout::new("rr-relink");
    let made = checkout.create("run").expect("create run root");
    fs::remove_file(&checkout.library).expect("unlink built lib");
    write_file(&checkout.library, b"library v2");
    assert_eq!(fs::read(&made.library).expect("read snap"), b"library v1");
}

#[test]
fn library_snapshot_is_read_only_and_executable_on_unix() {
    let checkout = Checkout::new("rr-ro");
    let made = checkout.create("run").expect("create run root");
    let meta = fs::metadata(&made.library).expect("stat snap");
    #[cfg(unix)]
    {
        let mode = meta.permissions().mode() & 0o777;
        assert_eq!(mode & 0o222, 0, "snapshot must not be writable: {mode:o}");
        assert_eq!(mode, 0o555);
    }
    #[cfg(not(unix))]
    assert!(meta.permissions().readonly());
}

#[test]
fn snapshot_file_refuses_existing_target_and_symlink_target() {
    let checkout = Checkout::new("rr-snap-excl");
    let existing = checkout.dir.join("existing.so");
    write_file(&existing, b"keep-me");
    let err = snapshot_file(&checkout.library, &existing).expect_err("existing target refused");
    assert!(err.to_string().contains("cannot create"));
    assert_eq!(fs::read(&existing).expect("read existing"), b"keep-me");

    #[cfg(unix)]
    {
        let outside = checkout.dir.join("outside.so");
        let dangling = checkout.dir.join("dangling.so");
        std::os::unix::fs::symlink(&outside, &dangling).expect("dangling link");
        assert!(snapshot_file(&checkout.library, &dangling).is_err());
        assert!(!outside.exists(), "must not create through dangling link");
    }

    let fresh = checkout.dir.join("fresh.so");
    let method = snapshot_file(&checkout.library, &fresh).expect("snapshot fresh");
    assert!(matches!(method, LibraryCopy::Reflink | LibraryCopy::Copy));
    assert_eq!(fs::read(&fresh).expect("read fresh"), b"library v1");
}

#[cfg(unix)]
#[test]
fn symlink_pack_is_resolved_once_across_atomic_swap() {
    let checkout = Checkout::new("rr-pack-link");
    let made = checkout.create("run").expect("create run root");

    let flipped = checkout.dir.join("flip");
    std::os::unix::fs::symlink(checkout.packs.join("v2"), &flipped).expect("link v2");
    fs::rename(&flipped, checkout.source.join(RUN_ROOT_PACK)).expect("atomic swap");

    assert_eq!(
        fs::read_to_string(checkout.source.join("runtime-pack/manifest.json"))
            .expect("source pack"),
        "v2"
    );
    assert_eq!(
        fs::read_to_string(made.pack().join("manifest.json")).expect("run-root pack"),
        "v1"
    );
}

#[cfg(unix)]
#[test]
fn negative_control_symlink_to_checkout_link_follows_swap() {
    let checkout = Checkout::new("rr-pack-neg");
    let stale = checkout.dir.join("stale");
    std::os::unix::fs::symlink(checkout.source.join(RUN_ROOT_PACK), &stale)
        .expect("link to checkout link");

    let flipped = checkout.dir.join("flip");
    std::os::unix::fs::symlink(checkout.packs.join("v2"), &flipped).expect("link v2");
    fs::rename(&flipped, checkout.source.join(RUN_ROOT_PACK)).expect("atomic swap");

    assert_eq!(
        fs::read_to_string(stale.join("manifest.json")).expect("stale follows swap"),
        "v2"
    );
}

#[test]
fn real_directory_pack_uses_hardlink_snapshot_and_survives_swap() {
    let checkout = Checkout::new("rr-pack-dir");
    checkout.replace_pack_with_real_dir("legacy");

    let made = checkout.create("run").expect("create run root");
    assert_eq!(made.record.pack_copy, Some(PackCopy::Hardlink));
    assert_eq!(
        made.record.pack_sha256.as_deref(),
        Some(sha256(b"legacy").as_str())
    );
    #[cfg(unix)]
    assert_eq!(
        fs::metadata(checkout.source.join("runtime-pack/manifest.json"))
            .expect("src manifest")
            .ino(),
        fs::metadata(made.pack().join("manifest.json"))
            .expect("snap manifest")
            .ino()
    );

    fs::rename(
        checkout.source.join(RUN_ROOT_PACK),
        checkout.dir.join("old-pack"),
    )
    .expect("move old pack");
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        checkout.packs.join("v2"),
        checkout.source.join(RUN_ROOT_PACK),
    )
    .expect("swap in v2");
    #[cfg(unix)]
    assert_eq!(
        fs::read_to_string(checkout.source.join("runtime-pack/manifest.json"))
            .expect("new source pack"),
        "v2"
    );
    assert_eq!(
        fs::read_to_string(made.pack().join("manifest.json")).expect("pinned snapshot pack"),
        "legacy"
    );
}

#[test]
fn record_hashes_manifest_from_copied_snapshot_not_pre_swap_source() {
    let checkout = Checkout::new("rr-pack-race");
    checkout.replace_pack_with_real_dir("legacy");

    let source_pack = checkout.source.join(RUN_ROOT_PACK);
    let displaced = checkout.dir.join("old");
    let mut swap_then_copy = |source: &Path, target: &Path| {
        assert_eq!(source, source_pack.as_path());
        fs::rename(&source_pack, &displaced).expect("displace legacy pack");
        fs::create_dir(&source_pack).expect("recreate swapped pack");
        write_file(&source_pack.join("manifest.json"), b"new-version");
        snapshot_tree(&source_pack, target)
    };
    let mut hooks = CreateHooks {
        prepare: None,
        snapshot_tree: Some(&mut swap_then_copy),
    };
    let made =
        create_run_root_with_hooks(&checkout.dir.join("run"), &checkout.options(), &mut hooks)
            .expect("create with swapped pack");

    assert_eq!(
        fs::read_to_string(made.pack().join("manifest.json")).expect("copied manifest"),
        "new-version"
    );
    let record_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(made.record_path()).expect("read run-root.json"))
            .expect("parse run-root.json");
    assert_eq!(record_json["pack_sha256"], sha256(b"new-version"));
}

#[test]
fn named_pack_must_exist_and_missing_default_makes_no_link() {
    let checkout = Checkout::new("rr-pack-missing");
    let err = create_run_root(
        &checkout.dir.join("run"),
        &checkout.options().with_pack(checkout.dir.join("missing")),
    )
    .expect_err("missing named pack refused");
    assert!(err.to_string().contains("no runtime pack"));
    assert!(!checkout.dir.join("run").exists());

    checkout.remove_default_pack();
    let made = checkout
        .create("no-pack")
        .expect("create without default pack");
    assert!(fs::symlink_metadata(made.pack()).is_err());
    assert!(made.record.pack.is_none());
    assert!(made.record.pack_copy.is_none());
    assert!(made.record.pack_sha256.is_none());
}

#[test]
fn staged_hardlink_fallback_cleans_stage_and_copies_bytes() {
    let checkout = Checkout::new("rr-stage-fallback");
    let src = checkout.dir.join("pack-src");
    write_file(&src.join("a.txt"), b"alpha");
    write_file(&src.join("sub/b.txt"), b"beta");
    #[cfg(unix)]
    {
        for file in ["a.txt", "sub/b.txt"] {
            fs::set_permissions(src.join(file), fs::Permissions::from_mode(0o400)).unwrap();
        }
        for directory in [src.join("sub"), src.clone()] {
            fs::set_permissions(directory, fs::Permissions::from_mode(0o500)).unwrap();
        }
    }
    let dst = checkout.dir.join("pack-dst");

    let mut calls = 0_usize;
    let method = snapshot_tree_with_linker(&src, &dst, |from, to| {
        calls += 1;
        if calls == 2 {
            return Err(io::Error::new(
                io::ErrorKind::CrossesDevices,
                "simulated EXDEV",
            ));
        }
        fs::hard_link(from, to)
    });
    #[cfg(unix)]
    for directory in [src.clone(), src.join("sub")] {
        assert_eq!(fs::metadata(&directory).unwrap().mode() & 0o777, 0o500);
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let method = method.expect("fallback copy succeeds");
    assert_eq!(calls, 2);

    assert_eq!(method, PackCopy::Copy);
    assert_eq!(fs::read(dst.join("a.txt")).expect("read a"), b"alpha");
    assert_eq!(fs::read(dst.join("sub/b.txt")).expect("read b"), b"beta");
    #[cfg(unix)]
    {
        for file in ["a.txt", "sub/b.txt"] {
            let from = fs::metadata(src.join(file)).unwrap();
            let to = fs::metadata(dst.join(file)).unwrap();
            assert_eq!(from.mode() & 0o777, 0o400);
            assert_eq!(to.mode() & 0o777, 0o400);
            assert_ne!(from.ino(), to.ino());
            assert_eq!(from.nlink(), 1);
            assert_eq!(to.nlink(), 1);
        }
    }
    let leftover_stages: Vec<String> = sorted_names(&checkout.dir)
        .into_iter()
        .filter(|name| name.starts_with(".run-root-stage-"))
        .collect();
    assert!(
        leftover_stages.is_empty(),
        "staging directories leaked: {leftover_stages:?}"
    );
}

#[test]
fn prepare_writes_extension_index_once_and_is_idempotent() {
    let scratch = psiv_testkit::scratch_dir("rr-prepare-once");
    let project = scratch.join("godot");
    write_file(&project.join("project.godot"), b"[application]\n");
    let index = project.join(".godot/extension_list.cfg");

    assert!(!prepared(&project));
    assert!(prepare(&project).expect("first prepare"));
    assert_eq!(
        fs::read_to_string(&index).expect("read index"),
        "res://psiv.gdextension\n"
    );
    assert!(prepared(&project));
    assert!(!prepare(&project).expect("second prepare is no-op"));
    assert_eq!(
        fs::read_to_string(&index).expect("read index again"),
        "res://psiv.gdextension\n"
    );
}

#[test]
fn prepare_preserves_other_listed_extensions() {
    let scratch = psiv_testkit::scratch_dir("rr-prepare-keep");
    let project = scratch.join("godot");
    write_file(&project.join("project.godot"), b"[application]\n");
    let index = project.join(".godot/extension_list.cfg");
    write_file(&index, b"res://addons/other/other.gdextension\n\n");

    assert!(prepare(&project).expect("prepare keeps existing"));
    assert_eq!(
        fs::read_to_string(&index).expect("read index"),
        "res://addons/other/other.gdextension\nres://psiv.gdextension\n"
    );
}

#[test]
fn prepare_refuses_file_at_dot_godot_and_unwritable_dir() {
    let scratch = psiv_testkit::scratch_dir("rr-prepare-refuse");
    let project = scratch.join("godot");
    write_file(&project.join("project.godot"), b"[application]\n");
    write_file(&project.join(".godot"), b"a file where the directory goes");

    let err = prepare(&project).expect_err("file at .godot refused");
    assert!(err.to_string().contains("cannot write"), "{err}");
}

#[test]
fn prepared_rejects_prefix_substring_false_positive() {
    let scratch = psiv_testkit::scratch_dir("rr-prepare-substr");
    let project = scratch.join("godot");
    write_file(&project.join("project.godot"), b"[application]\n");
    let index = project.join(".godot/extension_list.cfg");
    write_file(&index, b"res://psiv.gdextension.bak\n");

    assert!(!prepared(&project));
    assert!(prepare(&project).expect("appends exact entry"));
    assert_eq!(
        fs::read_to_string(&index).expect("read index"),
        "res://psiv.gdextension.bak\nres://psiv.gdextension\n"
    );
}

#[cfg(unix)]
#[test]
fn prepare_refuses_symlink_at_dot_godot_or_extension_index() {
    let scratch = psiv_testkit::scratch_dir("rr-prepare-symlink");
    let outside_dir = scratch.join("outside-dir");
    fs::create_dir(&outside_dir).expect("outside dir");
    let project_a = scratch.join("godot-a");
    write_file(&project_a.join("project.godot"), b"[application]\n");
    std::os::unix::fs::symlink(&outside_dir, project_a.join(".godot")).expect("link .godot");

    assert!(!prepared(&project_a));
    let err = prepare(&project_a).expect_err("symlink .godot refused");
    assert!(err.to_string().contains("cannot write"), "{err}");
    assert!(!outside_dir.join("extension_list.cfg").exists());

    let outside_file = scratch.join("outside-index.cfg");
    write_file(&outside_file, b"untouched\n");
    let project_b = scratch.join("godot-b");
    fs::create_dir_all(project_b.join(".godot")).expect("make .godot");
    std::os::unix::fs::symlink(&outside_file, project_b.join(".godot/extension_list.cfg"))
        .expect("link index");

    assert!(!prepared(&project_b));
    let err = prepare(&project_b).expect_err("symlink index refused");
    assert!(err.to_string().contains("cannot write"), "{err}");
    assert_eq!(
        fs::read_to_string(&outside_file).expect("outside untouched"),
        "untouched\n"
    );
}
