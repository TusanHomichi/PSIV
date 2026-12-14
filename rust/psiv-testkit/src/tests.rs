use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::AtomicU64;

use super::{
    EvidenceDir, LABEL_LIMIT, create_unique, editable_copy, repo_root, runtime_pack, sandbox_pack,
    sanitize, scratch_dir,
};

#[test]
fn the_copy_of_a_read_only_pack_is_editable_and_the_pack_untouched() {
    let scratch = scratch_dir("read-only-copy");
    let (source, edited) = (scratch.join("source"), scratch.join("edited"));
    let file = source.join("battle/enemies.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{\"hp\": 1}").unwrap();
    let original = std::fs::metadata(&file).unwrap().permissions();
    let mut read_only = original.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(&file, read_only).unwrap();

    editable_copy(&source, &edited);
    let copy = edited.join("battle/enemies.json");
    assert!(!std::fs::metadata(&copy).unwrap().permissions().readonly());
    std::fs::write(&copy, "{\"hp\": 2}").unwrap();
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "{\"hp\": 2}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"hp\": 1}");
    assert!(std::fs::metadata(&file).unwrap().permissions().readonly());
    std::fs::set_permissions(file, original).unwrap();
}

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

/// A run's evidence: a nested trace and a top-level binary, as the input
/// audit leaves them. Paths are joined one component at a time, so they stay
/// plain on Windows, where the resolved directory is a verbatim path.
fn write_evidence(dir: &Path) {
    let nested = dir.join("tree").join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(nested.join("clean.trace"), b"evidence").unwrap();
    std::fs::write(dir.join("psiv-pack"), b"binary").unwrap();
}

fn assert_evidence(path: &Path) {
    let trace = path.join("tree").join("nested").join("clean.trace");
    assert_eq!(std::fs::read(trace).unwrap(), b"evidence");
    assert_eq!(std::fs::read(path.join("psiv-pack")).unwrap(), b"binary");
}

#[test]
fn a_passing_run_removes_its_evidence_directory() {
    let root = scratch_dir("evidence-pass");
    let build = root.join("build");
    let path = build.join("run-1");
    let dir = EvidenceDir::create(&path);
    assert!(dir.is_dir(), "{} is created", dir.display());
    write_evidence(&dir);
    dir.passed();
    assert!(
        path.symlink_metadata().is_err(),
        "{} is removed",
        path.display()
    );
    assert!(build.is_dir(), "only the run's own directory goes");
}

#[test]
fn a_run_dropped_without_passing_keeps_its_evidence() {
    let root = scratch_dir("evidence-drop");
    let path = root.join("run");
    let dir = EvidenceDir::create(&path);
    write_evidence(&dir);
    drop(dir);
    assert_evidence(&path);
}

#[test]
fn a_run_that_panics_keeps_its_evidence() {
    let root = scratch_dir("evidence-panic");
    let path = root.join("run");
    let failed = std::panic::catch_unwind(|| {
        let dir = EvidenceDir::create(&path);
        write_evidence(&dir);
        // The run's own check fails, so it never reaches `passed`.
        assert_eq!(std::fs::read(dir.join("psiv-pack")).unwrap(), b"other");
        dir.passed();
    });
    assert!(failed.is_err(), "the run's assertion failed");
    assert_evidence(&path);
}

#[test]
fn an_existing_directory_is_refused_not_reused_or_removed() {
    let root = scratch_dir("evidence-taken");
    let path = root.join("run");
    std::fs::create_dir(&path).unwrap();
    write_evidence(&path);
    assert!(
        std::panic::catch_unwind(|| EvidenceDir::create(&path)).is_err(),
        "an earlier run's directory is not taken over"
    );
    assert_evidence(&path);
}

#[cfg(unix)]
#[test]
fn passing_removes_links_inside_never_what_they_point_to() {
    use std::os::unix::fs::symlink;
    let root = scratch_dir("evidence-links");
    let sentinel = root.join("sentinel");
    std::fs::write(&sentinel, b"outside").unwrap();
    let outside = root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("table"), b"outside").unwrap();
    let path = root.join("run");
    let dir = EvidenceDir::create(&path);
    write_evidence(&dir);
    // The input audit's output links: to an outside file and directory, to
    // nothing, and back to their own directory.
    let output = dir.join("output");
    std::fs::create_dir(&output).unwrap();
    symlink(&sentinel, output.join("alias")).unwrap();
    symlink(&outside, output.join("directory")).unwrap();
    symlink(root.join("absent"), output.join("dangling")).unwrap();
    symlink(&output, output.join("branch")).unwrap();
    symlink(&outside, dir.join("runtime-alias")).unwrap();
    dir.passed();
    assert!(
        path.symlink_metadata().is_err(),
        "{} is removed",
        path.display()
    );
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"outside");
    let left: Vec<_> = std::fs::read_dir(&outside)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["table"], "the linked directory keeps its contents");
    assert_eq!(std::fs::read(outside.join("table")).unwrap(), b"outside");
}

#[cfg(unix)]
#[test]
fn a_linked_parent_resolves_to_the_physical_directory() {
    let root = scratch_dir("evidence-linked");
    let physical = root.join("physical");
    std::fs::create_dir(&physical).unwrap();
    let alias = root.join("linked-build");
    std::os::unix::fs::symlink(&physical, &alias).unwrap();
    let dir = EvidenceDir::create(&alias.join("run"));
    let expected = physical.canonicalize().unwrap().join("run");
    assert_eq!(dir.path(), expected);
    dir.passed();
    assert!(expected.symlink_metadata().is_err(), "the run is removed");
    assert!(physical.is_dir(), "its parent stays");
    assert!(
        alias.symlink_metadata().unwrap().is_symlink(),
        "and the link"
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

#[test]
fn cached_test_binary_uses_the_checkout_that_runs_it() {
    // A cached test helper can be linked into a test in another checkout.
    // Ask this same binary for the sandbox a sibling package would use.
    const CHILD: &str = "PSIV_TESTKIT_EXPECTED_ROOT";
    if let Some(expected) = std::env::var_os(CHILD) {
        assert_eq!(repo_root(), Path::new(&expected));
        assert_eq!(sandbox_pack(), Path::new(&expected).join("packs/sandbox"));
        std::fs::write(repo_root().join("observed"), []).unwrap();
        return;
    }
    let checkout = scratch_dir("testkit-caller");
    let package = checkout.join("rust").join("consumer");
    std::fs::create_dir_all(&package).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::cached_test_binary_uses_the_checkout_that_runs_it",
        ])
        .env("CARGO_MANIFEST_DIR", package)
        .env(CHILD, checkout.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(checkout.join("observed").is_file());
}
