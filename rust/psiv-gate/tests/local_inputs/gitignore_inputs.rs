//! Local inputs and pack-build staging stay ignored whether they are
//! directories or symlinks.
//!
//! A `dir/` pattern in `.gitignore` matches only a directory. Worktrees symlink
//! local inputs from the main checkout (`rust/psiv-gate/src/local_inputs.rs`
//! owns the lists, exposed via `psiv-gate local-inputs inputs`), so a
//! trailing-slash pattern lets `git add -A` stage the link; a committed
//! self-referencing `oracle/gpgx-src` link once replaced the main checkout's
//! real directory on checkout (2026-10-02). `git check-ignore --no-index` with
//! a non-existent path treats it as a non-directory, matching the symlink case.
//!
//! Every test copies the repository's `.gitignore` into a throwaway scratch Git
//! repository with isolated Git configuration so it runs hermetically both
//! locally and in the Nix sandbox (where `.git` is absent) and never touches
//! private local inputs.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

use psiv_gate::local_inputs::{EXIT_OK, LINKED_INPUT_GLOBS, LINKED_INPUTS};
use psiv_testkit::{TempDir, repo_root, scratch_dir};
use serde::Deserialize;

use super::support::{EXE, init_scratch_git};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct InputsPayload {
    linked_inputs: Vec<String>,
    linked_input_globs: Vec<String>,
}

fn hermetic_git(repo_dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_COMMON_DIR",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        cmd.env_remove(key);
    }
    cmd.current_dir(repo_dir)
        .env("HOME", repo_dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env(
            "GIT_CEILING_DIRECTORIES",
            repo_dir.parent().unwrap_or(repo_dir),
        );
    cmd
}

/// Whether `git check-ignore --no-index -q` ignores `path` in `repo_dir`.
///
/// Panics on any Git exit code other than 0 (ignored) or 1 (not ignored) so a
/// broken Git invocation can never silently pass a negative control.
fn ignored_as_file(repo_dir: &Path, path: &str) -> bool {
    let output = hermetic_git(repo_dir)
        .args(["check-ignore", "--no-index", "-q", path])
        .output()
        .unwrap_or_else(|err| panic!("failed to run git check-ignore for {path:?}: {err}"));
    match output.status.code() {
        Some(0) => true,
        Some(1) => false,
        other => panic!(
            "git check-ignore --no-index -q {path:?} exited unexpectedly ({other:?}): {}",
            String::from_utf8_lossy(&output.stderr)
        ),
    }
}

fn untracked_paths(repo_dir: &Path) -> Vec<String> {
    let output = hermetic_git(repo_dir)
        .args(["status", "--porcelain", "--untracked-files=all"])
        .output()
        .expect("run git status");
    assert!(
        output.status.success(),
        "git status failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("?? "))
        .map(str::to_owned)
        .collect()
}

fn repo_gitignore_scratch(label: &str) -> TempDir {
    let dir = scratch_dir(label);
    init_scratch_git(dir.path());
    fs::copy(
        repo_root().join(".gitignore"),
        dir.path().join(".gitignore"),
    )
    .expect("copy repository .gitignore into scratch repo");
    dir
}

fn declared_inputs_from_cli() -> InputsPayload {
    let dir = scratch_dir("li-gitignore-inputs-cli");
    let output = Command::new(EXE)
        .args(["local-inputs", "inputs"])
        .current_dir(dir.path())
        .output()
        .expect("run psiv-gate local-inputs inputs");
    assert_eq!(
        output.status.code(),
        Some(i32::from(EXIT_OK)),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: InputsPayload =
        serde_json::from_slice(&output.stdout).expect("parse psiv-gate local-inputs inputs JSON");
    assert_eq!(payload.linked_inputs, LINKED_INPUTS);
    assert_eq!(payload.linked_input_globs, LINKED_INPUT_GLOBS);
    payload
}

#[test]
fn every_linked_input_is_ignored_as_a_symlink() {
    let payload = declared_inputs_from_cli();
    assert!(!payload.linked_inputs.is_empty());
    assert!(!LINKED_INPUTS.is_empty());

    let dir = repo_gitignore_scratch("li-gitignore-linked");
    for path in LINKED_INPUTS {
        assert!(
            ignored_as_file(dir.path(), path),
            "{path} would be staged as a symlink"
        );
    }

    // Exercise a real symlink pointing at a throwaway directory to verify both
    // `git check-ignore` and `git status` ignore linked local-input directories.
    let target = scratch_dir("li-gitignore-symlink-target");
    fs::create_dir_all(dir.join("oracle")).expect("create scratch oracle dir");
    symlink(target.path(), dir.join("oracle/gpgx-src")).expect("create scratch symlink");
    assert!(
        ignored_as_file(dir.path(), "oracle/gpgx-src"),
        "real oracle/gpgx-src symlink would be staged"
    );
    let untracked = untracked_paths(dir.path());
    assert!(
        !untracked.iter().any(|path| path == "oracle/gpgx-src"),
        "real oracle/gpgx-src symlink appeared untracked: {untracked:?}"
    );
}

#[test]
fn every_linked_file_pattern_is_ignored() {
    let payload = declared_inputs_from_cli();
    assert!(!payload.linked_input_globs.is_empty());
    assert!(!LINKED_INPUT_GLOBS.is_empty());

    let dir = repo_gitignore_scratch("li-gitignore-globs");
    for pattern in LINKED_INPUT_GLOBS {
        let sample = pattern.replace('*', "any");
        assert!(
            ignored_as_file(dir.path(), &sample),
            "{sample} would be staged as a symlink"
        );
    }
}

#[test]
fn negative_control_a_trailing_slash_pattern_misses_a_symlink() {
    // The mechanism itself, in a scratch repository: `foo/` does not ignore a
    // non-directory `foo` (the bug), `/foo` does (the fix).
    let dir = scratch_dir("li-gitignore-neg-slash");
    let repo = dir.join("repo");
    let target = dir.join("target");
    fs::create_dir(&repo).expect("create scratch repo dir");
    fs::create_dir(&target).expect("create scratch target dir");
    init_scratch_git(&repo);

    fs::write(repo.join(".gitignore"), "foo/\n").expect("write trailing-slash pattern");
    assert!(!ignored_as_file(&repo, "foo"));
    fs::write(repo.join(".gitignore"), "/foo\n").expect("write anchored pattern");
    assert!(ignored_as_file(&repo, "foo"));

    // Repeat with an actual symlink to a directory: `foo/` still fails to
    // ignore the symlink and lets `git status` see it as untracked.
    symlink(&target, repo.join("foo")).expect("create foo symlink");
    fs::write(repo.join(".gitignore"), "foo/\n").expect("write trailing-slash pattern");
    assert!(!ignored_as_file(&repo, "foo"));
    assert!(untracked_paths(&repo).iter().any(|path| path == "foo"));

    fs::write(repo.join(".gitignore"), "/foo\n").expect("write anchored pattern");
    assert!(ignored_as_file(&repo, "foo"));
    assert!(!untracked_paths(&repo).iter().any(|path| path == "foo"));

    // Mutating a copy of the repository's `.gitignore` to add a trailing slash
    // on `/oracle/gpgx-src` reproduces the exact regression our positive test
    // guards against.
    let mutated = dir.join("mutated");
    fs::create_dir(&mutated).expect("create mutated repo dir");
    init_scratch_git(&mutated);
    let original = fs::read_to_string(repo_root().join(".gitignore")).expect("read .gitignore");
    let broken = original.replacen("/oracle/gpgx-src", "oracle/gpgx-src/", 1);
    assert_ne!(broken, original, ".gitignore must contain /oracle/gpgx-src");
    fs::write(mutated.join(".gitignore"), broken).expect("write mutated .gitignore");
    assert!(!ignored_as_file(&mutated, "oracle/gpgx-src"));
}

#[test]
fn versions_staging_and_links_beside_any_pack_are_ignored() {
    let dir = repo_gitignore_scratch("li-gitignore-pack-versions");
    for name in [
        ".runtime-pack.v20261018T114840029832Z-1549809",
        ".runtime-pack.build-1549809-0a1b2c3d",
        ".runtime-pack.link-1-0a1b2c3d",
        ".my-mod-pack.v20261018T114840029832Z-1549809",
        ".my-mod-pack.build-1549809-0a1b2c3d",
        ".my-mod-pack.link-1549809-0a1b2c3d",
    ] {
        assert!(
            ignored_as_file(dir.path(), name),
            "{name} must be ignored as pack version/staging/link output"
        );
    }
}

#[test]
fn negative_control_tracked_dotfiles_and_other_names_are_not_ignored() {
    let dir = repo_gitignore_scratch("li-gitignore-pack-neg");
    for name in [
        ".runtime-packs.v1",
        ".my-mod-pack.v2",
        ".gitignore",
        ".godot-version",
        ".github/ISSUE_TEMPLATE/bug.yml",
        ".github/pull_request_template.md",
        ".my-mod-pack.v20261018T114840029832Z",
        ".my-mod-pack.build-1-0a1b2c3",
    ] {
        assert!(
            !ignored_as_file(dir.path(), name),
            "{name} must not be ignored by .gitignore"
        );
    }
}
