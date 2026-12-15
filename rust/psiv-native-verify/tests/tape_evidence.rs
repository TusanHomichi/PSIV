//! Synthetic integration tests for native tape identity, source/pack
//! enumeration & fingerprinting, and stability checks
//! (`psiv_native_verify::tape::evidence`, `#887`).
//!
//! Old Python test mapping (`tests/test_verify_native_tape.py`):
//! - `NativeTapeIdentityGuard::test_changed_extension_or_driver_cannot_keep_a_stable_receipt`
//!   -> [`changed_extension_or_driver_cannot_keep_a_stable_receipt`]
//! - `NativeTapeIdentityGuard::test_untracked_directory_symlink_is_hashed_without_following_it`
//!   -> [`untracked_directory_symlink_is_hashed_without_following_it`]
//! - `NativeTapeIdentityGuard::test_quoted_and_newline_filename_keeps_its_actual_path`
//!   -> [`quoted_and_newline_filename_keeps_its_actual_path`]

#[cfg(unix)]
use posix::symlink_path;
use psiv_native_verify::{
    sha256,
    tape::evidence::{pack_fingerprint, pack_manifest_sha256},
};
use std::fs;

// Actual dev/inode and nanosecond status-change time are required for
// these checks, as are arbitrary Unix repository names.
#[cfg(unix)]
mod posix {
    use super::{fs, sha256};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use psiv_native_verify::tape::evidence::{
        CodePaths, DirtyStatusEntry, IdentitySnapshot, SourceEntryKind, collect_file_identities,
        file_identity, identities_stable, optional_sha256_file, parse_porcelain_z, repo_files,
        source_entry_identity, source_identity,
    };
    use serde_json::{Value, json};

    struct ScratchRepo {
        _scratch: psiv_testkit::TempDir,
        dir: PathBuf,
        home: PathBuf,
        root: PathBuf,
    }

    impl ScratchRepo {
        fn new(label: &str) -> Self {
            let scratch = psiv_testkit::scratch_dir(label);
            let dir = scratch.path().to_path_buf();
            let home = dir.join("home");
            let root = dir.join("repo");
            fs::create_dir_all(&home).expect("create home");
            fs::write(home.join("gitconfig"), "").expect("create empty gitconfig");
            fs::create_dir_all(&root).expect("create repo");
            let repo = Self {
                _scratch: scratch,
                dir,
                home,
                root,
            };
            repo.git(&["init", "-q"]);
            repo.git(&["config", "maintenance.auto", "false"]);
            repo.git(&[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "base",
            ]);
            repo
        }

        fn git(&self, args: &[&str]) -> String {
            let mut command = Command::new("git");
            for name in [
                "GIT_DIR",
                "GIT_WORK_TREE",
                "GIT_INDEX_FILE",
                "GIT_OBJECT_DIRECTORY",
                "GIT_COMMON_DIR",
            ] {
                command.env_remove(name);
            }
            let output = command
                .current_dir(&self.root)
                .args(args)
                .env("HOME", &self.home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", self.home.join("gitconfig"))
                .env("GIT_CEILING_DIRECTORIES", &self.dir)
                .output()
                .expect("run git");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).into_owned()
        }
    }

    #[cfg(unix)]
    pub(super) fn symlink_path(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).expect("create symlink");
    }

    /// Maps `NativeTapeIdentityGuard::test_changed_extension_or_driver_cannot_keep_a_stable_receipt`.
    #[test]
    fn changed_extension_or_driver_cannot_keep_a_stable_receipt() {
        let scratch = psiv_testkit::scratch_dir("te-code-id");
        let ext = scratch.join("libpsiv_godot.so");
        let drv = scratch.join("native_tape.gd");
        fs::write(&ext, b"stub extension").expect("write extension");
        fs::write(&drv, b"stub driver").expect("write driver");

        let pairs = [("extension", ext.as_path()), ("driver", drv.as_path())];
        let before = collect_file_identities(pairs).expect("before identities");
        let git = json!({"head": "fixed", "dirty_paths": [], "diff_sha256": "fixed"});
        let before_snap = IdentitySnapshot {
            code: &before,
            source: &git,
            pack_manifest_sha256: "pack",
            tape_sha256: "tape",
        };
        assert!(identities_stable(&before_snap, &before_snap));

        // Serde projection preserves exact Python keys.
        let projected = serde_json::to_value(&before["extension"]).expect("serialize FileIdentity");
        let keys: Vec<&str> = projected
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "ctime_ns", "device", "inode", "mtime_ns", "path", "sha256", "size"
            ]
        );
        assert_eq!(projected["sha256"], sha256(b"stub extension"));

        for (name, path) in pairs {
            let before = collect_file_identities(pairs).expect("before");
            let original = fs::read(path).expect("read original");
            let mut mutated = original.clone();
            mutated.extend_from_slice(b" changed");
            fs::write(path, &mutated).expect("mutate file");
            let after = collect_file_identities(pairs).expect("after");
            assert_ne!(before[name].sha256, after[name].sha256, "changed={name}");
            assert!(
                !identities_stable(
                    &IdentitySnapshot {
                        code: &before,
                        source: &git,
                        pack_manifest_sha256: "pack",
                        tape_sha256: "tape",
                    },
                    &IdentitySnapshot {
                        code: &after,
                        source: &git,
                        pack_manifest_sha256: "pack",
                        tape_sha256: "tape",
                    },
                ),
                "changed={name} must fail stability"
            );
            fs::write(path, &original).expect("restore");
        }

        // Negative controls: pack or tape hash drift fails stability even with identical code & git.
        assert!(!identities_stable(
            &before_snap,
            &IdentitySnapshot {
                pack_manifest_sha256: "pack-b",
                ..before_snap
            },
        ));
        assert!(!identities_stable(
            &before_snap,
            &IdentitySnapshot {
                tape_sha256: "tape-b",
                ..before_snap
            },
        ));
    }

    #[test]
    fn code_paths_and_file_identity_negative_controls_fail_closed() {
        let scratch = psiv_testkit::scratch_dir("te-code-neg");
        let ext = scratch.join("ext.so");
        let drv = scratch.join("native_tape.gd");
        let ver = scratch.join("verifier");
        let god = scratch.join("godot");
        for (p, body) in [
            (&ext, b"ext".as_slice()),
            (&drv, b"drv"),
            (&ver, b"ver"),
            (&god, b"god"),
        ] {
            fs::write(p, body).expect("write code file");
        }

        let code_paths = CodePaths {
            extension: ext.clone(),
            driver: drv,
            verifier: ver,
            godot: god,
        };
        let map = code_paths.collect_map().expect("collect 4-file code map");
        assert_eq!(
            map.keys().map(String::as_str).collect::<Vec<_>>(),
            vec!["driver", "extension", "godot", "verifier"]
        );

        // Replacing a file with identical bytes on a new inode still fails stability!
        let before = file_identity(&ext).expect("before inode");
        let replacement = scratch.join("ext.so.new");
        fs::write(&replacement, b"ext").expect("write replacement");
        fs::rename(&replacement, &ext).expect("atomic swap");
        let after = file_identity(&ext).expect("after inode");
        assert_eq!(before.sha256, after.sha256);
        assert_ne!(before.inode, after.inode);
        assert!(!identities_stable(
            &IdentitySnapshot {
                code: &before,
                source: &(),
                pack_manifest_sha256: "p",
                tape_sha256: "t",
            },
            &IdentitySnapshot {
                code: &after,
                source: &(),
                pack_manifest_sha256: "p",
                tape_sha256: "t",
            },
        ));

        // Missing file, directory, and dangling symlink all fail closed.
        assert!(file_identity(&scratch.join("missing.so")).is_err());
        assert!(file_identity(scratch.path()).is_err());
        #[cfg(unix)]
        {
            let dangling = scratch.join("dangling.so");
            symlink_path(&scratch.join("nope"), &dangling);
            assert!(file_identity(&dangling).is_err());

            // optional_sha256_file returns None for missing, refuses symlinks and directories.
            assert_eq!(
                optional_sha256_file(&scratch.join("absent.sram")).expect("absent"),
                None
            );
            let live_link = scratch.join("live-link.sram");
            symlink_path(&ext, &live_link);
            assert!(optional_sha256_file(&live_link).is_err());
            assert!(optional_sha256_file(scratch.path()).is_err());
            assert_eq!(
                optional_sha256_file(&ext).expect("regular file"),
                Some(sha256(b"ext"))
            );
        }

        // Duplicate keys rejected by collect_file_identities.
        assert!(
            collect_file_identities([("extension", ext.as_path()), ("extension", ext.as_path())])
                .is_err()
        );
    }

    /// Maps `NativeTapeIdentityGuard::test_untracked_directory_symlink_is_hashed_without_following_it`.
    #[cfg(unix)]
    #[test]
    fn untracked_directory_symlink_is_hashed_without_following_it() {
        use std::os::unix::ffi::OsStrExt;

        let repo = ScratchRepo::new("te-symlink-dir");
        let link = repo.root.join("runtime-pack");
        let first = repo.root.join("missing-protected-assets");
        symlink_path(&first, &link);

        let before = source_identity(&repo.root).expect("source_identity before");
        let entry = &before.repository_entries["runtime-pack"];
        assert_eq!(entry.kind, SourceEntryKind::Symlink);
        assert_eq!(
            entry.link_sha256.as_deref(),
            Some(sha256(first.as_os_str().as_bytes()).as_str())
        );
        assert_eq!(entry.sha256, None);

        // Serde projection omits `sha256` and emits `"kind": "symlink"`, `"link_sha256": ...`.
        let projected = serde_json::to_value(entry).expect("serialize symlink entry");
        assert_eq!(projected["kind"], "symlink");
        assert!(projected.get("sha256").is_none());
        assert_eq!(
            projected["link_sha256"],
            sha256(first.as_os_str().as_bytes())
        );

        // Repointing symlink changes repository_entries and fails stability.
        fs::remove_file(&link).expect("unlink");
        let second = repo.root.join("another-missing-directory");
        symlink_path(&second, &link);
        let after = source_identity(&repo.root).expect("source_identity after");
        assert_ne!(before.repository_entries, after.repository_entries);
        let empty_code: BTreeMap<String, Value> = BTreeMap::new();
        assert!(!identities_stable(
            &IdentitySnapshot {
                code: &empty_code,
                source: &before,
                pack_manifest_sha256: "pack",
                tape_sha256: "tape",
            },
            &IdentitySnapshot {
                code: &empty_code,
                source: &after,
                pack_manifest_sha256: "pack",
                tape_sha256: "tape",
            },
        ));

        // Negative control: symlink to a real directory with nested files is still NOT traversed.
        let outside = repo.dir.join("external-assets");
        fs::create_dir_all(&outside).expect("create external dir");
        fs::write(outside.join("secret.bin"), b"never-read").expect("write secret");
        fs::remove_file(&link).expect("unlink");
        symlink_path(&outside, &link);
        let linked_real = source_identity(&repo.root).expect("source_identity real dir link");
        assert_eq!(
            linked_real.repository_entries["runtime-pack"].kind,
            SourceEntryKind::Symlink
        );
        assert!(
            !linked_real
                .repository_entries
                .contains_key("runtime-pack/secret.bin"),
            "linked asset tree must never be traversed"
        );
    }

    /// Maps `NativeTapeIdentityGuard::test_quoted_and_newline_filename_keeps_its_actual_path`.
    #[test]
    fn quoted_and_newline_filename_keeps_its_actual_path() {
        let repo = ScratchRepo::new("te-quoted-nl");
        let name = "new \"quote\"\nline.txt";
        let path = repo.root.join(name);
        fs::write(&path, b"first").expect("write first");

        let before = source_identity(&repo.root).expect("before");
        assert_eq!(before.repository_entries[name].kind, SourceEntryKind::File);
        assert_eq!(
            before.repository_entries[name].sha256.as_deref(),
            Some(sha256(b"first").as_str())
        );
        assert!(before.dirty_status.contains(&DirtyStatusEntry {
            status: "??".to_owned(),
            path: name.to_owned(),
            other_path: None,
        }));

        fs::write(&path, b"second").expect("write second");
        let after = source_identity(&repo.root).expect("after");
        assert_ne!(before.repository_entries, after.repository_entries);
        let empty_code: BTreeMap<String, Value> = BTreeMap::new();
        assert!(!identities_stable(
            &IdentitySnapshot {
                code: &empty_code,
                source: &before,
                pack_manifest_sha256: "pack",
                tape_sha256: "tape",
            },
            &IdentitySnapshot {
                code: &empty_code,
                source: &after,
                pack_manifest_sha256: "pack",
                tape_sha256: "tape",
            },
        ));
    }

    #[test]
    fn source_identity_tracks_renames_deletions_and_fails_closed_on_malformed_porcelain() {
        let repo = ScratchRepo::new("te-git-porcelain");
        fs::write(repo.root.join("alpha.txt"), b"alpha content\n").expect("write alpha");
        fs::write(repo.root.join("drop.txt"), b"to delete\n").expect("write drop");
        repo.git(&["add", "alpha.txt", "drop.txt"]);
        repo.git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "add files",
        ]);

        // Stage a rename and delete a tracked file from disk without staging removal.
        repo.git(&["mv", "alpha.txt", "beta.txt"]);
        fs::remove_file(repo.root.join("drop.txt")).expect("delete drop.txt");

        let ident = source_identity(&repo.root).expect("source_identity with rename");
        assert_eq!(ident.head.len(), 40);
        assert_eq!(ident.diff_sha256.len(), 64);
        assert!(ident.dirty_status.contains(&DirtyStatusEntry {
            status: "R ".to_owned(),
            path: "beta.txt".to_owned(),
            other_path: Some("alpha.txt".to_owned()),
        }));
        // Deleted tracked file is dropped from repo_files / repository_entries.
        assert!(!ident.repository_entries.contains_key("drop.txt"));
        assert!(ident.repository_entries.contains_key("beta.txt"));
        assert_eq!(
            repo_files(&repo.root, &["*.txt"]).expect("pattern filter"),
            vec!["beta.txt".to_owned()]
        );

        // Special entry (directory inspected directly via source_entry_identity) reports "special".
        let dir_entry = source_entry_identity(&repo.root).expect("dir special");
        assert_eq!(dir_entry.kind, SourceEntryKind::Special);
        assert_eq!(dir_entry.sha256, None);
        assert_eq!(dir_entry.link_sha256, None);

        // Non-repo directory and subdirectory of a repo fail closed.
        let sub = repo.root.join("sub");
        fs::create_dir(&sub).expect("create sub");
        assert!(source_identity(&sub).is_err());
        assert!(source_identity(&repo.dir).is_err());

        // Malformed porcelain -z negative controls fail closed.
        assert!(parse_porcelain_z(b"").expect("empty clean").is_empty());
        assert!(parse_porcelain_z(b"?? file.txt").is_err()); // unterminated
        assert!(parse_porcelain_z(b"??\0").is_err()); // too short
        assert!(parse_porcelain_z(b"??Xfile.txt\0").is_err()); // missing space at index 2
        assert!(parse_porcelain_z(b"R  new.txt\0").is_err()); // missing rename origin
        assert!(parse_porcelain_z(b"C  copy.txt\0").is_err()); // missing copy origin
        assert!(parse_porcelain_z(b"?? \xff.txt\0").is_err()); // non-UTF-8
        let parsed_copy = parse_porcelain_z(b"C  dst.txt\0src.txt\0").expect("valid copy");
        assert_eq!(
            parsed_copy,
            vec![DirtyStatusEntry {
                status: "C ".to_owned(),
                path: "dst.txt".to_owned(),
                other_path: Some("src.txt".to_owned()),
            }]
        );
    }
}

#[cfg(not(unix))]
#[test]
fn files_without_posix_identity_cannot_supply_native_evidence() {
    use psiv_native_verify::tape::evidence::{file_identity, source_entry_identity};
    let scratch = psiv_testkit::scratch_dir("te-posix-required");
    let file = scratch.join("input");
    fs::write(&file, b"snapshot").unwrap();
    assert!(file_identity(&file).is_err());
    assert!(source_entry_identity(&file).is_err());
}

#[test]
fn pack_enumeration_fingerprints_detect_mutation_and_refuse_symlinks() {
    let scratch = psiv_testkit::scratch_dir("te-pack-fp");
    let pack = scratch.join("pack");
    fs::create_dir_all(pack.join("maps")).expect("create pack dirs");
    fs::write(pack.join("manifest.json"), b"{\"version\":1}\n").expect("write manifest");
    fs::write(pack.join("maps/a.json"), b"{\"id\":1}").expect("write map a");
    fs::write(pack.join("maps/b.json"), b"{\"id\":2}").expect("write map b");

    let manifest_before = pack_manifest_sha256(&pack).expect("manifest sha256");
    assert_eq!(manifest_before, sha256(b"{\"version\":1}\n"));

    let fp_before = pack_fingerprint(&pack).expect("pack fingerprint");
    assert_eq!(fp_before.manifest_sha256, manifest_before);
    assert_eq!(
        fp_before
            .entries
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["manifest.json", "maps/a.json", "maps/b.json"]
    );
    assert_eq!(fp_before.entries["maps/a.json"], sha256(b"{\"id\":1}"));

    // Mutating a nested file changes pack_fingerprint.
    fs::write(pack.join("maps/b.json"), b"{\"id\":99}").expect("mutate nested file");
    let fp_after = pack_fingerprint(&pack).expect("pack fingerprint after");
    assert_ne!(fp_before, fp_after);

    // Missing manifest fails closed.
    let empty_pack = scratch.join("empty-pack");
    fs::create_dir(&empty_pack).expect("create empty pack");
    assert!(pack_manifest_sha256(&empty_pack).is_err());
    assert!(pack_fingerprint(&empty_pack).is_err());

    // Symlink inside pack or symlink manifest fails closed.
    #[cfg(unix)]
    {
        let target = scratch.join("outside.json");
        fs::write(&target, b"{}").expect("write outside");

        let sym_pack = scratch.join("sym-manifest-pack");
        fs::create_dir(&sym_pack).expect("create sym-manifest-pack");
        symlink_path(&target, &sym_pack.join("manifest.json"));
        assert!(pack_manifest_sha256(&sym_pack).is_err());
        assert!(pack_fingerprint(&sym_pack).is_err());

        symlink_path(&target, &pack.join("maps/escaped.json"));
        assert!(pack_fingerprint(&pack).is_err());
    }
}
