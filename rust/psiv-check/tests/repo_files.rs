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
use psiv_check::repo_files::{ignored_paths, repo_files};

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
fn python_git_owners_and_scratch_maintenance_control_are_allowed() {
    let repo = start(&[
        ("tools/repo_files.py", "args = ['git', 'ls-files']\n"),
        ("tests/scratch_git.py", "git('init', '-q')\n"),
        ("tests/test_scratch_git.py", "git('init', '-q')\n"),
        ("tests/test_inputs.py", "git('commit', '-m', 'init')\n"),
        (
            "tests/test_messages.py",
            "git('commit','-m','init','--amend')\nlabels = ['init', 'load']\n# git('init', '-q')\n",
        ),
        (
            "tests/sub/test_git_arguments.py",
            concat!(
                "git('commit', '-am', 'init')\n",
                "git('branch', 'init')\n",
                "git('submodule', 'init')\n",
                "self.git('lfs', 'init')\n",
                "if labels == ['init', 'repo']: pass\n",
                "labels += ['init', 'repo']\n",
                "labels: list[str] = ['init', 'repo']\n",
                "labels = ('init', 'load')\n",
                "labels += ('init', 'repo')\n",
                "labels: tuple[str, ...] = ('init', 'repo')\n",
                "doc = 'run git init only via scratch_git'\n",
                "run_git('branch', 'init', '-q')\n",
                "run_git('merge', 'init')\n",
                "run_git('rev-parse', '--verify', 'init')\n",
                "self.git('repo/root', 'commit', '-am', 'init')\n",
                "cmd = ['git'] + flags + ['branch', 'init']\n",
                "run_git('-C', 'init', 'status')\n",
                "run_git(path.join('nested', 'init'), 'log')\n",
                "run(['git', 'add', 'init', 'readme'])\n",
                "git('-C', 'init', 'status')\n",
                "git('-C', root, 'checkout', 'init', '-q')\n",
            ),
        ),
        ("tools/not_python.txt", "git ls-files\n"),
    ]);
    let run = repo.run(&["docs"]);
    assert_eq!(run.code, 0, "{}", run.out);
}

#[test]
fn python_tools_and_tests_must_use_the_shared_listing_and_ignore_checks() {
    let repo = start(&[
        ("tests/test_reader.py", "args = ['git', 'ls-files']\n"),
        ("tests/sub/test_reader.py", "run(['git', 'ls-files'])\n"),
    ]);
    repo.write(
        "tools/sub/read.py",
        "run(['git', 'ls-files'])\nrun(['git', 'check-ignore'])\n",
    );
    repo.write(
        "tools/read.py",
        "# an unstaged new tool\nrun(['git', 'ls-files'])\n",
    );
    repo.write("tools/repo_files.py", "git('check-ignore')\n");
    let run = repo.run(&["docs"]);
    assert_eq!(run.code, 1, "{}", run.out);
    for expected in [
        "tests/test_reader.py:1: use tools/repo_files.py",
        "tools/read.py:2: use tools/repo_files.py",
        "tests/sub/test_reader.py:1: use tools/repo_files.py",
        "tools/sub/read.py:1: use tools/repo_files.py",
        "tools/sub/read.py:2: use psiv-check for ignored paths",
        "tools/repo_files.py:1: use psiv-check for ignored paths",
    ] {
        assert!(run.has(expected), "missing {expected} in {}", run.out);
    }
    assert_eq!(run.count("problem(s)"), 6, "{}", run.out);
}

#[test]
fn python_tests_reject_direct_git_init_and_separate_argument_lists() {
    let repo = Repo::new("one scratch git owner");
    let examples = [
        r#"        self.git("init", "-q", "-b", "main")"#,
        r#"        git(self.tmp, "init", "-q", "-b", "main", str(self.repo))"#,
        r#"            subprocess.run(["git", "init", "-q", scratch], check=True)"#,
        "        for args in (['init', '-q'], ['add', '-A']):",
        "    git('init'  \t, '-q')",
        "    git('init')",
        "    git(self.repo, 'init')",
        "    run(['git', 'init'])",
        "    run(['git', '-C', str(root), 'init', '-q'])",
        "    git(tmp.path(), 'init')",
        "    cmd = ['git'] + ['init', str(root)]",
        "    git(['-C', str(root), 'init', '-q'])",
        "    git(['-C', str(root), 'init'])",
        "    git('-C', 'tmp', '-c', 'gc.auto=0', 'init')",
        "    git('-C', str(root), 'init')",
        "    git('-C', path.join('nested', 'repo'), 'init')",
        "    git(path.join('nested', 'repo'), 'init', '-q')",
        "    run(['git', '--git-dir', path, 'init'])",
        "    cmd = ['git'] + ['init', 'repo']",
        "    cmd = ['git'] + flags + ['init', '-q']",
        "    cmd = ['git'] + common_flags(repo) + ['init', '-q']",
        "    self.git('repo/root', 'init', '-q')",
        "    run_git('init', 'repo')",
        "    git('repo', 'init', '-q')",
        "    git('checkout-dir', 'init', 'repo')",
        "    args = ['init', 'repo']",
        "    args: list[str] = ['init', 'repo']",
        "    argv += ['init', 'repo']",
        "    argv = ['init', 'elsewhere']",
        "    for args in (['init', 'repo'], ['add', '-A']):",
        r#"    msg = f"{git('init', '-q')}""#,
        r#"    msg = f"{result:{run(['git', 'init', 'repo'])}}""#,
        "    run(['/usr/bin/git', 'init', 'repo'])",
        r#"    SCRIPT = """subprocess.run(["git", "init", "-q"], check=True)""""#,
        r##"    SCRIPT = r"""subprocess.run(["git", "init", "-q"], check=True)""""##,
        r##"    SCRIPT = f"""subprocess.run(["git", "init", "-q"], cwd={path})""""##,
        r#"    cmd = f"git init -q {path}""#,
        r#"    run_git(r"init", "-q")"#,
        r#"    run_git(args=["init", "-q"])"#,
        r#"    git(cwd=root, command=["init", "repo"])"#,
        r#"    parts = ["init", "repo"]"#,
        r#"    GIT = ["init", "repo", "-q"]"#,
        "    args = ('init', '-q')",
        "    parts = ('init', 'repo')",
        "    ['init',]",
    ];
    let name = "tests/sub/test_git.py";
    repo.write(name, lines(&examples));
    let run = repo.run(&["docs"]);
    assert_eq!(run.code, 1, "{}", run.out);
    for line in 1..=examples.len() {
        let expected = format!("{name}:{line}: start a test repository with tests/scratch_git.py");
        assert!(run.has(&expected), "missing {expected} in {}", run.out);
    }
    assert_eq!(run.count("problem(s)"), examples.len(), "{}", run.out);
}

#[test]
fn python_tests_reject_multiline_git_init_calls_with_comments() {
    let repo = Repo::new("multiline git init");
    repo.write(
        "tests/sub/test_multiline.py",
        concat!(
            "def test_git():\n",
            "    run_git(\n",
            "        r\"init\",  # start a throwaway repository\n",
            "        \"-q\",\n",
            "    )\n",
        ),
    );
    let run = repo.run(&["docs"]);
    assert_eq!(run.code, 1, "{}", run.out);
    let expected =
        "tests/sub/test_multiline.py:3: start a test repository with tests/scratch_git.py";
    assert!(run.has(expected), "missing {expected} in {}", run.out);
    assert_eq!(run.count("problem(s)"), 1, "{}", run.out);
}
