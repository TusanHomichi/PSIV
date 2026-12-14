//! Integration and library tests for `psiv-gate worktree` and `psiv_gate::worktree`.
//!
//! Maps every test case from the retired Python `gate_worktree` test suite
//! (`MoveCase`, `BrokenCase`, `LibraryCase`, `CapCase`, `DiskBytesCase`,
//! `RefusalCase`) plus additional path-safety, symlink, and CLI negative cases.

#![forbid(unsafe_code)]

use std::fs::{self, File, FileTimes};
#[cfg(unix)]
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use psiv_gate::worktree::{
    EXIT_FAILED, EXIT_OK, EXIT_REFUSED, LIBRARIES, TARGET, WorktreeError, disk_bytes,
    disk_bytes_with, is_gate_worktree, prepare, prepare_with_measure, run_cli_in,
};
use psiv_testkit::{TempDir, scratch_dir};

const CAP: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

const IGNORED: &str = "/rust/target\n/generated\n/build\n";

fn gate_bin() -> &'static str {
    env!("CARGO_BIN_EXE_psiv-gate")
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap_or_else(|err| panic!("failed to run git {args:?} in {}: {err}", cwd.display()));
    assert!(
        output.status.success(),
        "git {args:?} failed in {}: {}",
        cwd.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn init_scratch_git(repo: &Path) {
    fs::create_dir_all(repo).expect("create scratch repo dir");
    let status = Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .current_dir(repo)
        .status()
        .expect("git init");
    assert!(status.success(), "git init failed");
    // Disable automatic maintenance to prevent races with `git worktree add` (#371).
    git(repo, &["config", "maintenance.auto", "false"]);
    git(repo, &["config", "core.autocrlf", "false"]);
    git(repo, &["config", "user.email", "test@example.invalid"]);
    git(repo, &["config", "user.name", "test"]);
    git(repo, &["config", "commit.gpgsign", "false"]);
}

struct ScratchRepo {
    _guard: TempDir,
    tmp: PathBuf,
    repo: PathBuf,
    gate: PathBuf,
    first: String,
    second: String,
}

impl ScratchRepo {
    fn new(label: &str) -> Self {
        let guard = scratch_dir(label);
        // Exercise the actual verbatim drive path returned by Windows.
        let tmp = fs::canonicalize(guard.path()).expect("canonicalize scratch dir");
        let repo = tmp.join("repo");
        fs::create_dir_all(repo.join("rust/core")).expect("create rust/core");
        init_scratch_git(&repo);
        fs::write(repo.join(".gitignore"), IGNORED).expect("write .gitignore");
        fs::write(repo.join("rust/core/lib.rs"), "pub fn a() {}\n").expect("write lib.rs");
        fs::write(repo.join("rust/core/kept.rs"), "pub fn kept() {}\n").expect("write kept.rs");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "first"]);
        let first = git(&repo, &["rev-parse", "HEAD"]);
        fs::write(repo.join("rust/core/lib.rs"), "pub fn b() {}\n").expect("update lib.rs");
        git(&repo, &["commit", "-q", "-am", "second"]);
        let second = git(&repo, &["rev-parse", "HEAD"]);
        let gate = tmp.join("gate");
        Self {
            _guard: guard,
            tmp,
            repo,
            gate,
            first,
            second,
        }
    }

    fn prepare(&self, commit: &str, cap: u64) -> Vec<String> {
        prepare(&self.repo, &self.gate, commit, cap).expect("prepare worktree")
    }

    fn assert_left_alone(&self, directory: &Path, commit: &str) {
        let precious = directory.join("precious.txt");
        fs::write(&precious, "evidence").expect("write precious evidence");
        let err = prepare(&self.repo, directory, commit, CAP).unwrap_err();
        assert!(
            matches!(err, WorktreeError::Refused(_)),
            "expected Refused, got {err:?}"
        );
        assert_eq!(fs::read_to_string(&precious).unwrap(), "evidence");
    }
}

#[test]
fn adds_the_worktree_at_the_commit() {
    let s = ScratchRepo::new("worktree-add");
    let done = s.prepare(&s.first, CAP);
    assert_eq!(git(&s.gate, &["rev-parse", "HEAD"]), s.first);
    assert_eq!(
        fs::read_to_string(s.gate.join("rust/core/lib.rs")).unwrap(),
        "pub fn a() {}\n"
    );
    assert!(
        done.iter()
            .any(|line| line == "no rust/target: this gate builds cold"),
        "{done:?}"
    );
    assert!(is_gate_worktree(&s.repo, &s.gate));
}

#[cfg(unix)]
#[test]
fn moves_it_keeping_only_rust_target() {
    let s = ScratchRepo::new("worktree-move");
    s.prepare(&s.first, CAP);
    let built = s.gate.join(TARGET).join("debug/deps/libcore.rlib");
    fs::create_dir_all(built.parent().unwrap()).unwrap();
    fs::write(&built, b"built").unwrap();
    fs::create_dir_all(s.gate.join("generated")).unwrap();
    fs::write(s.gate.join("generated/stale.json"), "{}").unwrap();
    fs::write(s.gate.join("notes.txt"), "untracked").unwrap();
    fs::write(s.gate.join("rust/core/kept.rs"), "edited in place").unwrap();
    let linked = s.tmp.join("main-build");
    fs::create_dir_all(&linked).unwrap();
    fs::write(linked.join("receipt.json"), "{}").unwrap();
    symlink(&linked, s.gate.join("build")).unwrap();

    let done = s.prepare(&s.second, CAP);

    assert_eq!(git(&s.gate, &["rev-parse", "HEAD"]), s.second);
    assert_eq!(
        fs::read_to_string(s.gate.join("rust/core/lib.rs")).unwrap(),
        "pub fn b() {}\n"
    );
    assert_eq!(
        fs::read_to_string(s.gate.join("rust/core/kept.rs")).unwrap(),
        "pub fn kept() {}\n"
    );
    assert_eq!(fs::read(&built).unwrap(), b"built");
    for gone in ["generated", "notes.txt", "build"] {
        assert!(
            fs::symlink_metadata(s.gate.join(gone)).is_err(),
            "{gone} should be removed"
        );
    }
    assert_eq!(
        fs::read_to_string(linked.join("receipt.json")).unwrap(),
        "{}"
    );
    assert_eq!(
        git(&s.gate, &["status", "--porcelain", "--ignored"]),
        "!! rust/target/"
    );
    assert!(
        done.iter().any(|line| line.starts_with("kept rust/target")),
        "{done:?}"
    );
}

#[test]
fn a_changed_source_is_newer_than_the_kept_build() {
    let s = ScratchRepo::new("worktree-mtime");
    s.prepare(&s.first, CAP);
    let built = s.gate.join(TARGET).join("debug/core.stamp");
    fs::create_dir_all(built.parent().unwrap()).unwrap();
    fs::write(&built, "built").unwrap();

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let past = UNIX_EPOCH + Duration::from_secs(now_secs - 60);
    let build_stamp = UNIX_EPOCH + Duration::from_secs(now_secs - 30);

    for (path, stamp) in [
        (s.gate.join("rust/core/lib.rs"), past),
        (s.gate.join("rust/core/kept.rs"), past),
        (built.clone(), build_stamp),
    ] {
        let file = File::options().write(true).open(&path).unwrap();
        file.set_times(FileTimes::new().set_accessed(stamp).set_modified(stamp))
            .unwrap();
    }
    // Match the index timestamps to the files, as after Git wrote them.
    git(&s.gate, &["update-index", "-q", "--refresh"]);

    s.prepare(&s.second, CAP);

    let build_time = fs::metadata(&built).unwrap().modified().unwrap();
    assert!(
        fs::metadata(s.gate.join("rust/core/lib.rs"))
            .unwrap()
            .modified()
            .unwrap()
            > build_time
    );
    assert_eq!(
        fs::metadata(s.gate.join("rust/core/kept.rs"))
            .unwrap()
            .modified()
            .unwrap(),
        past
    );
}

#[test]
fn replaces_a_worktree_a_killed_gate_left_unable_to_move() {
    let s = ScratchRepo::new("worktree-broken");
    s.prepare(&s.first, CAP);
    let wt_git_dir = PathBuf::from(git(&s.gate, &["rev-parse", "--absolute-git-dir"]));
    fs::write(wt_git_dir.join("index.lock"), "").unwrap();

    let done = s.prepare(&s.second, CAP);

    assert_eq!(git(&s.gate, &["rev-parse", "HEAD"]), s.second);
    assert_eq!(git(&s.gate, &["status", "--porcelain", "--ignored"]), "");
    assert!(
        done.iter().any(|line| line.starts_with("replaced ")),
        "{done:?}"
    );
    assert!(is_gate_worktree(&s.repo, &s.gate));
}

#[test]
fn removes_the_godot_library_and_keeps_the_rest() {
    let s = ScratchRepo::new("worktree-libs");
    s.prepare(&s.first, CAP);
    for library in LIBRARIES {
        let path = s.gate.join(library);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"\x7fELF another commit's").unwrap();
    }
    let other = s.gate.join(TARGET).join("debug/libpsiv_core.rlib");
    fs::write(&other, b"kept").unwrap();

    let done = s.prepare(&s.second, CAP);

    for library in LIBRARIES {
        assert!(!s.gate.join(library).exists(), "{library} should be gone");
        assert!(
            done.iter()
                .any(|line| line == &format!("removed {library}")),
            "{done:?}"
        );
    }
    assert_eq!(fs::read(&other).unwrap(), b"kept");
}

#[cfg(unix)]
#[test]
fn removes_symlinked_godot_library_without_touching_its_target() {
    let s = ScratchRepo::new("worktree-lib-symlink");
    s.prepare(&s.first, CAP);
    let outside = s.tmp.join("outside.so");
    fs::write(&outside, b"shared-library").unwrap();
    let lib_path = s.gate.join(LIBRARIES[0]);
    fs::create_dir_all(lib_path.parent().unwrap()).unwrap();
    symlink(&outside, &lib_path).unwrap();

    let done = s.prepare(&s.second, CAP);

    assert!(fs::symlink_metadata(&lib_path).is_err());
    assert_eq!(fs::read(&outside).unwrap(), b"shared-library");
    assert!(
        done.iter()
            .any(|line| line == &format!("removed {}", LIBRARIES[0])),
        "{done:?}"
    );
}

#[test]
fn removes_rust_target_past_the_cap_and_keeps_it_at_the_cap() {
    // Past the cap: removed.
    let s = ScratchRepo::new("worktree-cap-over");
    s.prepare(&s.first, CAP);
    let built = s.gate.join(TARGET).join("debug/deps/libcore.rlib");
    fs::create_dir_all(built.parent().unwrap()).unwrap();
    fs::write(&built, b"built").unwrap();
    let mut measured_paths = Vec::new();
    let done = prepare_with_measure(&s.repo, &s.gate, &s.second, CAP, |path, _| {
        measured_paths.push(path.to_path_buf());
        Ok(if path == built { CAP + 1 } else { 0 })
    })
    .unwrap();
    assert_eq!(
        measured_paths,
        [
            s.gate.join(TARGET).join("debug"),
            s.gate.join(TARGET).join("debug/deps"),
            built.clone()
        ]
    );
    assert!(!s.gate.join(TARGET).exists());
    assert!(
        done.iter()
            .any(|line| line.contains("over the") && line.contains("builds cold")),
        "{done:?}"
    );

    // At the cap: kept.
    let s = ScratchRepo::new("worktree-cap-exact");
    s.prepare(&s.first, CAP);
    let built = s.gate.join(TARGET).join("debug/deps/libcore.rlib");
    fs::create_dir_all(built.parent().unwrap()).unwrap();
    fs::write(&built, b"built").unwrap();
    let mut measured_paths = Vec::new();
    let done = prepare_with_measure(&s.repo, &s.gate, &s.second, CAP, |path, _| {
        measured_paths.push(path.to_path_buf());
        Ok(if path == built { CAP } else { 0 })
    })
    .unwrap();
    assert_eq!(
        measured_paths,
        [
            s.gate.join(TARGET).join("debug"),
            s.gate.join(TARGET).join("debug/deps"),
            built.clone()
        ]
    );
    assert!(built.is_file());
    assert!(
        done.iter().any(|line| line.starts_with("kept rust/target")),
        "{done:?}"
    );
}

#[cfg(unix)]
#[test]
fn disk_bytes_counts_blocks_not_sizes_and_does_not_follow_links() {
    let dir = scratch_dir("worktree-disk-bytes");
    let sparse_root = dir.join("sparse-root");
    fs::create_dir_all(&sparse_root).unwrap();
    let sparse = File::create(sparse_root.join("sparse")).unwrap();
    sparse.set_len(CAP).unwrap();
    assert!(disk_bytes(&sparse_root).unwrap() < MIB);

    // Symlink safety: each non-symlink entry is given 1 MiB, symlinks 0;
    // following links into `outside/inputs` would count its 3 files too.
    let outside = dir.join("outside");
    fs::create_dir_all(outside.join("inputs")).unwrap();
    for name in ["a", "b", "c"] {
        fs::write(outside.join("inputs").join(name), b"input").unwrap();
    }
    let measured = dir.join("measured");
    fs::create_dir_all(&measured).unwrap();
    fs::write(measured.join("built"), b"built").unwrap();
    symlink(outside.join("inputs"), measured.join("inputs")).unwrap();
    symlink(outside.join("inputs/a"), measured.join("library")).unwrap();

    let mut visited = Vec::new();
    let total = disk_bytes_with(&measured, |path, meta| {
        visited.push(path.to_path_buf());
        Ok(if meta.file_type().is_symlink() {
            0
        } else {
            MIB
        })
    })
    .unwrap();
    assert_eq!(total, MIB);
    assert!(
        visited.iter().all(|path| !path.starts_with(&outside)),
        "symlinks must never be traversed: {visited:?}"
    );
}

#[test]
fn refuses_the_main_checkout_foreign_worktrees_plain_dirs_and_subdirectories() {
    let s = ScratchRepo::new("worktree-refuse");

    // Main checkout.
    s.assert_left_alone(&s.repo, &s.first);
    assert_eq!(git(&s.repo, &["rev-parse", "HEAD"]), s.second);

    // Worktree not added by this tool.
    let lane = s.tmp.join("lane");
    git(
        &s.repo,
        &["worktree", "add", "-q", "--detach", "../lane", &s.second],
    );
    s.assert_left_alone(&lane, &s.first);
    assert_eq!(git(&lane, &["rev-parse", "HEAD"]), s.second);

    // Plain directory.
    let plain = s.tmp.join("plain");
    fs::create_dir_all(&plain).unwrap();
    s.assert_left_alone(&plain, &s.first);

    // Subdirectory of a valid gate worktree.
    s.prepare(&s.first, CAP);
    let subdir = s.gate.join("rust");
    s.assert_left_alone(&subdir, &s.second);
    assert_eq!(git(&s.gate, &["rev-parse", "HEAD"]), s.first);

    // Gate worktree belonging to a different repository.
    let other_repo = s.tmp.join("other-repo");
    fs::create_dir_all(&other_repo).unwrap();
    init_scratch_git(&other_repo);
    fs::write(other_repo.join("file.txt"), "other\n").unwrap();
    git(&other_repo, &["add", "-A"]);
    git(&other_repo, &["commit", "-q", "-m", "init"]);
    let other_head = git(&other_repo, &["rev-parse", "HEAD"]);
    let other_gate = s.tmp.join("other-gate");
    prepare(&other_repo, &other_gate, &other_head, CAP).unwrap();
    assert!(is_gate_worktree(&other_repo, &other_gate));
    assert!(!is_gate_worktree(&s.repo, &other_gate));
    s.assert_left_alone(&other_gate, &s.second);
    assert_eq!(git(&other_gate, &["rev-parse", "HEAD"]), other_head);
}

#[cfg(unix)]
#[test]
fn refuses_symlinks_and_regular_files_at_the_worktree_path() {
    let s = ScratchRepo::new("worktree-refuse-special");
    s.prepare(&s.first, CAP);

    // Symlink pointing to a valid gate worktree.
    let link_to_gate = s.tmp.join("gate-link");
    symlink(&s.gate, &link_to_gate).unwrap();
    let err = prepare(&s.repo, &link_to_gate, &s.second, CAP).unwrap_err();
    assert!(matches!(err, WorktreeError::Refused(_)), "{err:?}");
    assert!(
        fs::symlink_metadata(&link_to_gate)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(git(&s.gate, &["rev-parse", "HEAD"]), s.first);

    // Dangling symlink.
    let dangling = s.tmp.join("dangling-link");
    symlink(s.tmp.join("absent"), &dangling).unwrap();
    let err = prepare(&s.repo, &dangling, &s.second, CAP).unwrap_err();
    assert!(matches!(err, WorktreeError::Refused(_)), "{err:?}");
    assert!(
        fs::symlink_metadata(&dangling)
            .unwrap()
            .file_type()
            .is_symlink()
    );

    // Regular file.
    let file = s.tmp.join("regular-file");
    fs::write(&file, "precious").unwrap();
    let err = prepare(&s.repo, &file, &s.second, CAP).unwrap_err();
    assert!(matches!(err, WorktreeError::Refused(_)), "{err:?}");
    assert_eq!(fs::read_to_string(&file).unwrap(), "precious");
}

#[test]
fn re_adds_a_deleted_worktree() {
    let s = ScratchRepo::new("worktree-readd");
    s.prepare(&s.first, CAP);
    fs::remove_dir_all(&s.gate).unwrap();
    s.prepare(&s.second, CAP);
    assert_eq!(git(&s.gate, &["rev-parse", "HEAD"]), s.second);
    assert!(is_gate_worktree(&s.repo, &s.gate));
}

#[test]
fn cli_refuses_main_checkout_with_exit_2_and_adds_and_moves_worktree() {
    let s = ScratchRepo::new("worktree-cli");

    let refused = Command::new(gate_bin())
        .current_dir(&s.repo)
        .args(["worktree", s.repo.to_str().unwrap(), &s.first])
        .output()
        .expect("run psiv-gate worktree on main checkout");
    assert_eq!(
        refused.status.code(),
        Some(EXIT_REFUSED),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("is not the gate's worktree"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    for commit in [&s.first, &s.second] {
        let ok = Command::new(gate_bin())
            .current_dir(&s.repo)
            .args(["worktree", s.gate.to_str().unwrap(), commit])
            .output()
            .expect("run psiv-gate worktree");
        assert_eq!(
            ok.status.code(),
            Some(EXIT_OK),
            "{}",
            String::from_utf8_lossy(&ok.stderr)
        );
        let stdout = String::from_utf8_lossy(&ok.stdout);
        assert!(stdout.contains("gate worktree: "), "{stdout}");
    }
    assert_eq!(git(&s.gate, &["rev-parse", "HEAD"]), s.second);
}

#[test]
fn cli_runs_from_subdirectory_and_resolves_relative_dir_and_cap_gib() {
    let s = ScratchRepo::new("worktree-cli-subdir");
    let subdir = s.repo.join("rust/core");

    let added = Command::new(gate_bin())
        .current_dir(&subdir)
        .args(["worktree", "../../../rel-gate", &s.first])
        .output()
        .expect("run psiv-gate worktree from subdir");
    assert_eq!(
        added.status.code(),
        Some(EXIT_OK),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let rel_gate = s.tmp.join("rel-gate");
    assert_eq!(git(&rel_gate, &["rev-parse", "HEAD"]), s.first);

    // Populate rust/target with a non-empty file so `--cap-gib 0` drops it.
    let target_file = rel_gate.join(TARGET).join("debug/artifact");
    fs::create_dir_all(target_file.parent().unwrap()).unwrap();
    fs::write(&target_file, vec![b'x'; 64 * 1024]).unwrap();

    let capped = Command::new(gate_bin())
        .current_dir(&subdir)
        .args([
            "worktree",
            "--cap-gib=0",
            rel_gate.to_str().unwrap(),
            &s.second,
        ])
        .output()
        .expect("run psiv-gate worktree with --cap-gib=0");
    assert_eq!(
        capped.status.code(),
        Some(EXIT_OK),
        "{}",
        String::from_utf8_lossy(&capped.stderr)
    );
    assert!(!rel_gate.join(TARGET).exists());
    let stdout = String::from_utf8_lossy(&capped.stdout);
    assert!(
        stdout.contains("over the 0 GiB cap; this gate builds cold"),
        "{stdout}"
    );
}

#[test]
fn negative_invalid_commit_and_non_repo_exit_1_without_modifying_worktree() {
    let s = ScratchRepo::new("worktree-neg-commit");

    // Non-existent commit before worktree exists: nothing created.
    let bad = Command::new(gate_bin())
        .current_dir(&s.repo)
        .args(["worktree", s.gate.to_str().unwrap(), &"1".repeat(40)])
        .output()
        .expect("run psiv-gate worktree with invalid commit");
    assert_eq!(bad.status.code(), Some(EXIT_FAILED));
    assert!(!s.gate.exists());

    // Non-existent commit after worktree exists: existing worktree untouched.
    s.prepare(&s.first, CAP);
    fs::write(s.gate.join("evidence.txt"), "keep").unwrap();
    let bad = Command::new(gate_bin())
        .current_dir(&s.repo)
        .args(["worktree", s.gate.to_str().unwrap(), "no-such-commit"])
        .output()
        .expect("run psiv-gate worktree with bad ref");
    assert_eq!(bad.status.code(), Some(EXIT_FAILED));
    assert_eq!(git(&s.gate, &["rev-parse", "HEAD"]), s.first);
    assert_eq!(
        fs::read_to_string(s.gate.join("evidence.txt")).unwrap(),
        "keep"
    );

    // Running outside a git repository exits 1.
    let outside = scratch_dir("worktree-no-git");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_cli_in(
        outside.path(),
        &[s.gate.to_string_lossy().into_owned(), s.first.clone()],
        &mut out,
        &mut err,
    );
    assert_eq!(code, EXIT_FAILED);
    assert!(out.is_empty());
    assert!(!err.is_empty());
}

#[test]
fn cli_validation_and_help() {
    let dir = scratch_dir("worktree-cli-validation");

    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(
        run_cli_in(dir.path(), &["--help".to_owned()], &mut out, &mut err),
        EXIT_OK
    );
    assert!(
        String::from_utf8(out)
            .unwrap()
            .contains("usage: psiv-gate worktree")
    );
    assert!(err.is_empty());

    let top_help = Command::new(gate_bin())
        .arg("--help")
        .output()
        .expect("run psiv-gate --help");
    assert_eq!(top_help.status.code(), Some(EXIT_OK));
    assert!(
        String::from_utf8(top_help.stdout)
            .unwrap()
            .contains("worktree")
    );

    for bad in [
        vec![],
        vec!["dir".to_owned()],
        vec!["dir".to_owned(), "HEAD".to_owned(), "extra".to_owned()],
        vec!["--unknown".to_owned(), "dir".to_owned(), "HEAD".to_owned()],
        vec!["dir".to_owned(), "HEAD".to_owned(), "--cap-gib".to_owned()],
        vec![
            "dir".to_owned(),
            "HEAD".to_owned(),
            "--cap-gib".to_owned(),
            "-1".to_owned(),
        ],
        vec![
            "dir".to_owned(),
            "HEAD".to_owned(),
            "--cap-gib=NaN".to_owned(),
        ],
        vec![
            "dir".to_owned(),
            "HEAD".to_owned(),
            "--cap-gib=inf".to_owned(),
        ],
        vec![
            "dir".to_owned(),
            "HEAD".to_owned(),
            "--cap-gib=abc".to_owned(),
        ],
        vec![
            "dir".to_owned(),
            "HEAD".to_owned(),
            "--cap-gib=1e30".to_owned(),
        ],
        vec!["dir".to_owned(), "HEAD".to_owned(), "--cap-gib=".to_owned()],
        vec!["".to_owned(), "HEAD".to_owned()],
        vec!["dir".to_owned(), "".to_owned()],
    ] {
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            run_cli_in(dir.path(), &bad, &mut out, &mut err),
            EXIT_REFUSED,
            "args: {bad:?}"
        );
        assert!(out.is_empty(), "expected empty stdout for {bad:?}");
        assert!(!err.is_empty(), "expected stderr for {bad:?}");
    }
}

#[test]
fn copied_git_pointer_does_not_authorize_cleaning_a_different_directory() {
    let s = ScratchRepo::new("worktree-pointer");
    s.prepare(&s.first, CAP);
    let unrelated = s.tmp.join("unrelated");
    fs::create_dir(&unrelated).unwrap();
    fs::copy(s.gate.join(".git"), unrelated.join(".git")).unwrap();
    s.assert_left_alone(&unrelated, &s.second);
    assert_eq!(git(&s.gate, &["rev-parse", "HEAD"]), s.first);
}

#[cfg(unix)]
#[test]
fn refuses_a_linked_profile_directory_before_removing_either_library() {
    for profile in ["debug", "release"] {
        let s = ScratchRepo::new("worktree-profile-link");
        s.prepare(&s.first, CAP);
        let outside = s.tmp.join("outside");
        fs::create_dir(&outside).unwrap();
        let other_library = outside.join("libpsiv_godot.so");
        fs::write(&other_library, "outside").unwrap();
        let target = s.gate.join(TARGET);
        fs::create_dir_all(&target).unwrap();
        symlink(&outside, target.join(profile)).unwrap();
        let other = if profile == "debug" {
            "release"
        } else {
            "debug"
        };
        fs::create_dir(target.join(other)).unwrap();
        let library = target.join(other).join("libpsiv_godot.so");
        fs::write(&library, "inside").unwrap();
        let result = prepare(&s.repo, &s.gate, &s.second, 0);
        assert_eq!(fs::read(&other_library).unwrap(), b"outside");
        assert_eq!(fs::read(&library).unwrap(), b"inside");
        assert!(matches!(result, Err(WorktreeError::Refused(_))));
    }
}

#[cfg(unix)]
#[test]
fn a_linked_rust_root_cannot_redirect_cache_eviction() {
    let s = ScratchRepo::new("worktree-linked-root");
    let outside = s.tmp.join("elsewhere");
    let files = outside.join("target");
    fs::create_dir_all(&files).unwrap();
    fs::write(files.join("keep"), "valuable").unwrap();
    git(&s.repo, &["rm", "-rq", "rust"]);
    symlink(&outside, s.repo.join("rust")).unwrap();
    git(&s.repo, &["add", "rust"]);
    git(&s.repo, &["commit", "-qm", "link the top directory"]);
    let mut measured = false;
    let result = prepare_with_measure(&s.repo, &s.gate, "HEAD", 0, |_, _| {
        measured = true;
        Ok(1)
    });
    assert!(!measured, "must never inspect a cache outside the gate");
    assert_eq!(fs::read(files.join("keep")).unwrap(), b"valuable");
    assert!(matches!(result, Err(WorktreeError::Refused(_))));
}

#[cfg(unix)]
#[test]
fn the_disk_counter_does_not_walk_a_linked_root() {
    let s = ScratchRepo::new("worktree-count-root");
    let root = s.tmp.join("link");
    symlink(&s.repo, &root).unwrap();
    assert!(disk_bytes_with(&root, |_, _| panic!("followed a root link")).is_err());
}

#[cfg(unix)]
fn add_frozen_subtree(s: &ScratchRepo) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let read_only = s.gate.join(TARGET).join("release/build/frozen");
    fs::create_dir_all(&read_only).unwrap();
    fs::write(read_only.join("artifact"), "stale").unwrap();
    let outside = s.tmp.join("protected");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, read_only.join("external")).unwrap();
    for dir in [&read_only, &outside] {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o555)).unwrap();
    }
    outside
}

#[cfg(unix)]
#[test]
fn cap_eviction_can_remove_a_frozen_directory_without_changing_a_link_target() {
    use std::os::unix::fs::PermissionsExt;
    let s = ScratchRepo::new("worktree-frozen-target");
    s.prepare(&s.first, CAP);
    let outside = add_frozen_subtree(&s);
    let result = prepare_with_measure(&s.repo, &s.gate, &s.second, 0, |_, _| Ok(1));
    let mode = fs::metadata(&outside).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(mode, 0o555);
    result.expect("cold build after cap eviction");
    assert!(!s.gate.join(TARGET).exists());
}

#[cfg(unix)]
#[test]
fn interrupted_checkout_with_frozen_build_artifacts_can_be_replaced() {
    use std::os::unix::fs::PermissionsExt;
    let s = ScratchRepo::new("worktree-frozen-recovery");
    s.prepare(&s.first, CAP);
    let outside = add_frozen_subtree(&s);
    let admin = PathBuf::from(git(&s.gate, &["rev-parse", "--absolute-git-dir"]));
    fs::write(admin.join("index.lock"), "").unwrap();
    let result = prepare(&s.repo, &s.gate, &s.second, CAP);
    let mode = fs::metadata(&outside).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(&outside, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(mode, 0o555);
    result.expect("replace interrupted checkout");
    assert_eq!(git(&s.gate, &["rev-parse", "HEAD"]), s.second);
    assert!(!s.gate.join(TARGET).exists());
    assert!(is_gate_worktree(&s.repo, &s.gate));
}

#[cfg(unix)]
#[test]
fn nested_cache_link_forces_a_cold_build_and_leaves_the_destination_alone() {
    let s = ScratchRepo::new("worktree-nested-link");
    s.prepare(&s.first, CAP);
    let outside = s.tmp.join("outside-cache");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), b"keep").unwrap();
    let deps = s.gate.join(TARGET).join("release/deps");
    fs::create_dir_all(&deps).unwrap();
    symlink(&outside, deps.join("library")).unwrap();
    let done = s.prepare(&s.second, CAP);
    assert!(!s.gate.join(TARGET).exists());
    assert_eq!(fs::read(outside.join("keep")).unwrap(), b"keep");
    assert!(
        done.iter()
            .any(|line| line.contains("non-regular") && line.contains("builds cold")),
        "{done:?}"
    );
}

#[test]
fn future_cache_artifact_forces_a_cold_build_even_under_the_cap() {
    use std::time::{Duration, SystemTime};
    let s = ScratchRepo::new("worktree-future-artifact");
    s.prepare(&s.first, CAP);
    let deps = s.gate.join(TARGET).join("debug/deps");
    fs::create_dir_all(&deps).unwrap();
    fs::File::create(deps.join("cached"))
        .unwrap()
        .set_modified(SystemTime::now() + Duration::from_secs(86_400))
        .unwrap();
    let done = s.prepare(&s.second, CAP);
    assert!(!s.gate.join(TARGET).exists());
    assert!(
        done.iter()
            .any(|line| line.contains("timestamp") && line.contains("builds cold")),
        "{done:?}"
    );
}
