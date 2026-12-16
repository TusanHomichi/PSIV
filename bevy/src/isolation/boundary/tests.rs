use super::*;
use crate::isolation::set_dir_private_mode;

fn unique_temp(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "psiv-bevy-boundary-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    ))
}

#[test]
fn mounted_pack_and_child_path_reject_invalid_inputs() {
    let root = unique_temp("pack-checks");
    let pack_dir = root.join("pack");
    let file_path = root.join("not-a-dir.txt");
    fs::create_dir_all(&pack_dir).unwrap();
    fs::write(&file_path, b"x").unwrap();

    assert!(MountedPack::open(Path::new(""), "pack").is_err());
    assert!(MountedPack::open(Path::new("a\0b"), "pack").is_err());
    assert!(MountedPack::open(Path::new("/"), "pack").is_err());
    assert!(MountedPack::open(&file_path, "pack").is_err());

    let pack = MountedPack::open(&pack_dir, "pack").unwrap();
    let boundary = PathBoundary::create_fresh_dir(
        pack,
        &root.join("fresh"),
        "scratch directory",
        "mounted pack",
    )
    .unwrap();
    assert!(boundary.child_path("valid").is_ok());
    for bad in ["", ".", "..", "../escape", "a/b", "a/", "a/.", "a\0b"] {
        assert!(
            boundary.child_path(bad).is_err(),
            "child_path must reject {bad:?}"
        );
    }

    fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn rejects_symlinked_mount_root_overlap_for_both_sandbox_and_strict_boundaries() {
    use std::os::unix::fs::symlink;

    use crate::isolation::{IsolatedPaths, IsolatedRoot};

    let root = unique_temp("mount-alias");
    let real_pack = root.join("real-pack");
    let mount_parent = root.join("mount-parent");
    let outside = root.join("outside");
    fs::create_dir_all(&real_pack).unwrap();
    fs::create_dir_all(&mount_parent).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(real_pack.join("manifest.json"), b"{}").unwrap();

    let canonical_mount_parent = fs::canonicalize(&mount_parent).unwrap();
    let pack_link = canonical_mount_parent.join("pack-link");
    symlink(&real_pack, &pack_link).unwrap();

    let pack = MountedPack::open(&pack_link, "PSIV_RUNTIME_PACK").unwrap();
    assert!(pack.overlap_roots().contains(&pack_link));
    assert!(
        pack.reject_overlap(&canonical_mount_parent, "output", "pack")
            .is_err()
    );
    assert!(pack.reject_overlap(&pack_link, "output", "pack").is_err());
    assert!(
        pack.reject_overlap(&pack_link.join("sub"), "output", "pack")
            .is_err()
    );
    assert!(
        pack.reject_overlap(&fs::canonicalize(&outside).unwrap(), "output", "pack")
            .is_ok()
    );

    let receipt_in_mount = canonical_mount_parent.join("receipt.json");
    assert!(
        PathBoundary::open_strict_for_fresh_file(
            pack,
            &receipt_in_mount,
            "--receipt path",
            "receipt parent directory",
            "PSIV_RUNTIME_PACK",
        )
        .is_err()
    );
    assert!(!receipt_in_mount.exists());

    // Sandbox controls also refuse overlap with symlinked mount root without writing.
    assert!(IsolatedRoot::create(&pack_link, &canonical_mount_parent).is_err());
    assert!(IsolatedPaths::create(&pack_link, &canonical_mount_parent).is_err());
    assert!(IsolatedPaths::create(&pack_link, &pack_link.join("sub")).is_err());
    assert!(!real_pack.join("sub").exists());

    // Disjoint sibling succeeds even when the pack is mounted through a symlink.
    let disjoint = outside.join("clean-run");
    let paths = IsolatedPaths::create(&pack_link, &disjoint).unwrap();
    assert!(paths.verify_all_untouched().is_ok());

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn strict_boundary_enforces_direct_children_private_saves_and_atomic_publish() {
    let root = unique_temp("strict-boundary");
    let pack_dir = root.join("pack");
    let out_dir = root.join("out");
    let save_dir = out_dir.join("saves");
    fs::create_dir_all(&pack_dir).unwrap();
    fs::create_dir_all(&out_dir).unwrap();
    fs::create_dir_all(&save_dir).unwrap();
    set_dir_private_mode(&out_dir).unwrap();
    set_dir_private_mode(&save_dir).unwrap();

    let canonical_out = fs::canonicalize(&out_dir).unwrap();
    let canonical_save = fs::canonicalize(&save_dir).unwrap();
    let receipt_path = canonical_out.join("receipt.json");
    let pack = MountedPack::open(&pack_dir, "PSIV_RUNTIME_PACK").unwrap();

    let (boundary, receipt_target) = PathBoundary::open_strict_for_fresh_file(
        pack,
        &receipt_path,
        "--receipt path",
        "receipt parent directory",
        "PSIV_RUNTIME_PACK",
    )
    .unwrap();
    assert_eq!(boundary.dir(), canonical_out.as_path());
    assert_eq!(receipt_target.path(), receipt_path.as_path());
    assert_eq!(
        boundary
            .validate_private_empty_child_dir(&canonical_save, "PSIV_SAVE_DIR")
            .unwrap(),
        canonical_save
    );

    let shot_path = canonical_out.join("frame.png");
    let shot_target = boundary
        .validate_fresh_canonical_child(&shot_path, "shot")
        .unwrap();
    shot_target.write_atomic_new(b"first-payload").unwrap();
    assert_eq!(fs::read(&shot_path).unwrap(), b"first-payload");
    // Second publish to the same validated target refuses to overwrite.
    assert!(shot_target.write_atomic_new(b"second-payload").is_err());
    assert_eq!(fs::read(&shot_path).unwrap(), b"first-payload");

    // Non-empty save dir is refused without touching the sentinel.
    let sentinel = canonical_save.join("slot_1.sram");
    fs::write(&sentinel, b"save-sentinel").unwrap();
    assert!(
        boundary
            .validate_private_empty_child_dir(&canonical_save, "PSIV_SAVE_DIR")
            .is_err()
    );
    assert_eq!(fs::read(&sentinel).unwrap(), b"save-sentinel");

    // Relative or outside targets are refused.
    assert!(
        boundary
            .validate_fresh_canonical_child(Path::new("rel.png"), "shot")
            .is_err()
    );
    assert!(
        boundary
            .validate_fresh_canonical_child(&root.join("outside.png"), "shot")
            .is_err()
    );

    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn open_private_empty_dir_enforces_empty_private_non_overlapping_dir() {
    let raw_root = unique_temp("private-empty-dir");
    fs::create_dir_all(&raw_root).unwrap();
    let root = fs::canonicalize(&raw_root).unwrap();
    let pack_dir = root.join("pack");
    let save_dir = root.join("saves");
    let file_path = root.join("plain.sram");
    fs::create_dir_all(&pack_dir).unwrap();
    fs::create_dir_all(&save_dir).unwrap();
    set_dir_private_mode(&save_dir).unwrap();
    fs::write(&file_path, b"sram").unwrap();

    let pack = MountedPack::open(&pack_dir, "pack").unwrap();
    let canonical_save = fs::canonicalize(&save_dir).unwrap();

    let bound =
        PathBoundary::open_private_empty_dir(pack.clone(), &save_dir, "save dir", "pack").unwrap();
    assert_eq!(bound.dir(), canonical_save.as_path());

    // Overlapping pack, missing dir, plain file, and non-empty dir are refused.
    assert!(
        PathBoundary::open_private_empty_dir(pack.clone(), &pack_dir, "save dir", "pack").is_err()
    );
    assert!(
        PathBoundary::open_private_empty_dir(
            pack.clone(),
            &root.join("missing"),
            "save dir",
            "pack"
        )
        .is_err()
    );
    assert!(
        PathBoundary::open_private_empty_dir(pack.clone(), &file_path, "save dir", "pack").is_err()
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        fs::set_permissions(&save_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            PathBoundary::open_private_empty_dir(pack.clone(), &save_dir, "save dir", "pack")
                .is_err()
        );
        set_dir_private_mode(&save_dir).unwrap();

        let link_dir = root.join("save-link");
        symlink(&save_dir, &link_dir).unwrap();
        assert!(
            PathBoundary::open_private_empty_dir(pack.clone(), &link_dir, "save dir", "pack")
                .is_err()
        );
    }

    fs::write(save_dir.join("sentinel.sram"), b"keep").unwrap();
    assert!(PathBoundary::open_private_empty_dir(pack, &save_dir, "save dir", "pack").is_err());

    fs::remove_dir_all(&root).unwrap();
}
