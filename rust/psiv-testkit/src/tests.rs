use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::AtomicU64;

use super::{
    LABEL_LIMIT, create_unique, repo_root, runtime_pack, sandbox_pack, sanitize, scratch_dir,
};

#[test]
fn one_label_twice_is_two_directories() {
    let first = scratch_dir("same");
    let second = scratch_dir("same");
    assert_ne!(first.path(), second.path());
    for dir in [&first, &second] {
        assert!(dir.is_dir(), "{} is created", dir.display());
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0, "and empty");
        let name = dir.file_name().unwrap().to_str().unwrap();
        let process = format!("psiv-same-{}-", std::process::id());
        assert!(
            name.starts_with(&process),
            "{name} names its label and process"
        );
    }
}

#[test]
fn the_guard_removes_its_directory_and_contents() {
    let dir = scratch_dir("drop");
    let path = dir.to_path_buf();
    std::fs::create_dir_all(dir.join("nested/deeper")).unwrap();
    std::fs::write(dir.join("nested/deeper/file.txt"), b"kept until drop").unwrap();
    std::fs::write(dir.as_ref().join("top.txt"), b"x").unwrap();
    assert!(path.join("nested/deeper/file.txt").is_file());
    drop(dir);
    assert!(!path.exists(), "{} is removed on drop", path.display());
}

#[test]
fn a_directory_already_removed_drops_quietly() {
    let dir = scratch_dir("gone");
    std::fs::remove_dir_all(&dir).unwrap();
    drop(dir);
}

#[test]
fn any_label_is_one_ascii_component_under_the_temp_root() {
    // Built, not written out: the code-path check reads a climbing literal
    // as a repository path.
    let climbing = Path::new("..").join("escape");
    let labels = [
        "",
        "..",
        climbing.to_str().unwrap(),
        "a/b\\c",
        "/absolute",
        "spaces and tabs\t",
        "Grüße-ü-日本",
        "nul\0byte",
        "x".repeat(300).as_str(),
    ]
    .map(str::to_owned);
    for label in &labels {
        let dir = scratch_dir(label);
        let reference = scratch_dir("reference");
        assert_eq!(
            dir.parent(),
            reference.parent(),
            "{label:?} stays under the root"
        );
        let name = dir.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("psiv-"), "{name}");
        assert!(
            name.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
            "{name} for {label:?} is plain ASCII"
        );
        assert!(dir.is_dir(), "{} is created", dir.display());
    }
    assert_eq!(sanitize(""), "scratch");
    assert_eq!(
        sanitize(Path::new("..").join("a b").to_str().unwrap()),
        "___a_b"
    );
    assert_eq!(sanitize("ü"), "_");
    assert_eq!(sanitize(&"y".repeat(300)).len(), LABEL_LIMIT);
}

#[test]
fn a_name_already_taken_is_skipped_not_removed() {
    let root = scratch_dir("collision-root");
    let counter = AtomicU64::new(0);
    let taken = root.join(format!("psiv-taken-{}-0", std::process::id()));
    std::fs::create_dir(&taken).unwrap();
    std::fs::write(taken.join("someone-else.txt"), b"live").unwrap();

    let fresh = create_unique(&root, "taken", &counter);
    assert_eq!(
        fresh.file_name().unwrap().to_str().unwrap(),
        format!("psiv-taken-{}-1", std::process::id())
    );
    assert!(
        taken.join("someone-else.txt").is_file(),
        "the other directory is left alone"
    );
    assert_eq!(std::fs::read_dir(&fresh).unwrap().count(), 0);
}

#[test]
fn parallel_threads_never_share_a_directory() {
    let threads: Vec<_> = (0..8)
        .map(|_| {
            std::thread::spawn(|| (0..32).map(|_| scratch_dir("parallel")).collect::<Vec<_>>())
        })
        .collect();
    let guards: Vec<_> = threads
        .into_iter()
        .flat_map(|thread| thread.join().unwrap())
        .collect();
    let paths: HashSet<_> = guards.iter().map(|dir| dir.to_path_buf()).collect();
    assert_eq!(paths.len(), 8 * 32);
    assert!(guards.iter().all(|dir| dir.is_dir()));
}

#[test]
fn a_kept_directory_outlives_its_guard() {
    let path = scratch_dir("kept").keep();
    assert!(path.is_dir(), "{} is kept", path.display());
    std::fs::remove_dir(&path).unwrap();
}

#[test]
fn a_reference_converts_to_its_path_as_a_path_reference_does() {
    fn owned(path: impl Into<std::path::PathBuf>) -> std::path::PathBuf {
        path.into()
    }
    let dir = scratch_dir("into");
    assert_eq!(owned(&dir), dir.path());
    assert!(
        dir.is_dir(),
        "converting borrows; the guard still owns the directory"
    );
}

#[test]
fn repo_and_sandbox_pack_paths_resolve_and_missing_marker_skips() {
    let root = repo_root();
    assert!(root.join("rust/Cargo.toml").is_file());
    assert!(root.join("packs/sandbox/manifest.json").is_file());
    assert!(sandbox_pack().join("manifest.json").is_file());
    assert_eq!(runtime_pack("definitely-missing-marker"), None);
}
