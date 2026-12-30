//! The files in the change, and which paths are local inputs: the checks'
//! one answer to each question (issue #30).
//!
//! A check that listed the tree with a bare `git ls-files` read the index
//! only, so a new file nobody had staged was invisible to it. `repo_files`
//! lists what a `git add -A` commit would contain; `ignored_paths` answers
//! "does Git ignore this path", including a path beyond an ignored symbolic
//! link, which `git check-ignore` refuses to be asked about in a batch.

mod common;

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use common::{Repo, lines};
use psiv_check::repo_files::{ignored_paths, no_tracked_python, repo_files};

fn start(files: &[(&str, &str)]) -> Repo {
    let repo = Repo::new("repo files");
    repo.write_all(files);
    repo.add();
    repo
}

#[test]
fn a_tracked_an_unstaged_and_an_ignored_file() {
    let repo = start(&[
        (".gitignore", "local/\n"),
        ("docs/tracked.md", "# Tracked\n"),
    ]);
    repo.write("docs/unstaged.md", "# Unstaged\n");
    repo.write("local/capture.md", "# A local input\n");
    assert_eq!(
        repo.files(),
        [".gitignore", "docs/tracked.md", "docs/unstaged.md"]
    );
    // The index alone, the listing a check once read, misses the new file.
    assert_eq!(repo.git(&["ls-files"]), ".gitignore\ndocs/tracked.md\n");
}

#[test]
fn a_tracked_file_deleted_from_disk_is_dropped() {
    let repo = start(&[("docs/kept.md", "# Kept\n"), ("docs/gone.md", "# Gone\n")]);
    repo.remove("docs/gone.md"); // still in the index, not on disk
    assert_eq!(repo.files(), ["docs/kept.md"]);
}

#[cfg(unix)]
#[test]
fn a_dangling_unstaged_symlink_remains_in_the_change() {
    let repo = start(&[("docs/kept.md", "# Kept\n")]);
    std::os::unix::fs::symlink(
        repo.path("missing-protected-pack"),
        repo.path("runtime-pack"),
    )
    .unwrap_or_default();
    assert!(!repo.path("runtime-pack").exists());
    assert_eq!(repo.files(), ["docs/kept.md", "runtime-pack"]);
}

#[test]
fn patterns_filter_the_change() {
    let repo = start(&[("docs/one.md", "# One\n"), ("tools/one.py", "# One\n")]);
    repo.write("docs/two.md", "# Two\n");
    let listed = |patterns: &[&str]| {
        repo_files(&repo.root, patterns).unwrap_or_else(|error| panic!("{error}"))
    };
    assert_eq!(listed(&["*.md"]), ["docs/one.md", "docs/two.md"]);
    assert_eq!(listed(&["docs/one.md"]), ["docs/one.md"]);
    assert_eq!(listed(&["*.md", "docs/*"]), ["docs/one.md", "docs/two.md"]);
}

#[test]
fn names_keep_their_spaces_and_accents() {
    let repo = start(&[
        ("docs/été (draft).md", "# Été\n"),
        ("tools/a b.py", "# x\n"),
    ]);
    assert_eq!(repo.files(), ["docs/été (draft).md", "tools/a b.py"]);
}

#[test]
fn a_directory_that_is_no_repository_is_refused() {
    let repo = Repo::plain("repo files");
    let error = repo_files(&repo.root, &[]).expect_err("no repository to list");
    assert!(
        error.to_string().contains(&repo.root.display().to_string()),
        "{error}"
    );
}

/// A repository whose `oracle/states` is an ignored symbolic link to a
/// directory outside it.
fn with_ignored_link() -> Repo {
    let repo = start(&[
        (".gitignore", &lines(&["oracle/states", "build/", "*.bin"])),
        ("oracle/kept.py", "# kept\n"),
    ]);
    let target = repo.scratch.path.join("states-target");
    fs::create_dir_all(&target).unwrap_or_default();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, repo.path("oracle/states")).unwrap_or_default();
    #[cfg(not(unix))]
    fs::create_dir_all(repo.path("oracle/states")).unwrap_or_default();
    repo
}

#[test]
fn ignored_paths_and_their_neighbours() {
    let repo = with_ignored_link();
    let asked = [
        "rom.bin",
        "build/gate/never-written/run.log",
        "oracle/states",
        "oracle/states/beach.json",
        "oracle/kept.py",
        "oracle/missing.py",
        "../outside.md",
    ];
    let expected: HashSet<String> = [
        "rom.bin",
        "build/gate/never-written/run.log",
        "oracle/states",
        "oracle/states/beach.json",
    ]
    .iter()
    .map(|path| (*path).to_owned())
    .collect();
    assert_eq!(ignored_paths(asked, &repo.root), expected);
}

#[cfg(unix)]
#[test]
fn one_question_about_a_path_beyond_the_link_fails() {
    // The refusal `ignored_paths` works around: one batch holding a path
    // beyond the link is refused whole.
    use std::io::Write;
    use std::process::{Command, Stdio};
    let repo = with_ignored_link();
    let mut command = Command::new("git");
    command
        .current_dir(&repo.root)
        .args(["check-ignore", "-q", "--stdin"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped());
    repo.scratch.hermetic(&mut command);
    let mut child = command.spawn().unwrap_or_else(|error| panic!("{error}"));
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(b"oracle/states/beach.json\n")
            .unwrap_or_else(|error| panic!("{error}"));
    }
    let output = child
        .wait_with_output()
        .unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(output.status.code(), Some(128));
    assert!(String::from_utf8_lossy(&output.stderr).contains("beyond a symbolic link"));
}

#[test]
fn the_checks_list_files_and_ask_git_in_one_place() {
    // One owner for each question: no other source of this crate runs
    // `ls-files` or `check-ignore` itself.
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut offenders = Vec::new();
    for entry in fs::read_dir(&src)
        .unwrap_or_else(|error| panic!("{error}"))
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        let text = fs::read_to_string(entry.path()).unwrap_or_default();
        if name != "repo_files.rs" && (text.contains("ls-files") || text.contains("check-ignore")) {
            offenders.push(name);
        }
    }
    assert!(
        offenders.is_empty(),
        "these ask Git themselves instead of src/repo_files.rs: {offenders:?}"
    );
}

#[test]
fn no_tracked_python_rejects_tracked_and_unstaged_python_files() {
    let repo = start(&[
        ("docs/README.md", "# Docs\n"),
        ("tools/stray.py", "print('nope')\n"),
    ]);
    repo.write("tests/unstaged.py", "assert True\n");
    let problems = no_tracked_python(&repo.files());
    assert_eq!(
        problems,
        [
            "tests/unstaged.py: Python tools and tests are retired (#887); implement tooling and tests in Rust",
            "tools/stray.py: Python tools and tests are retired (#887); implement tooling and tests in Rust",
        ]
    );
}

#[test]
fn no_tracked_python_accepts_rust_and_markdown_trees() {
    let repo = start(&[
        ("docs/README.md", "# Docs\n"),
        ("rust/psiv-gate/src/main.rs", "fn main() {}\n"),
    ]);
    assert!(no_tracked_python(&repo.files()).is_empty());
}
