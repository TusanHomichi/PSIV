//! A throwaway Git repository for one case, and the checker run in it.
//!
//! Every repository lives in a directory whose name holds spaces, brackets
//! and an accented letter, as a Windows or macOS checkout can, and Git runs
//! with neither the system nor the user's configuration and no repository
//! above the case to find: each case's answers are its own.

#![expect(
    dead_code,
    reason = "each integration test binary uses a subset of this helper module"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A directory for one case, removed when dropped.
pub struct Scratch {
    /// The case's directory, named with the spaces, brackets and accent.
    pub path: PathBuf,
    /// The fresh directory holding it, which removes both on drop.
    _guard: psiv_testkit::TempDir,
}

impl Scratch {
    pub fn new(label: &str) -> Self {
        let guard = psiv_testkit::scratch_dir("check");
        let path = guard.join(format!("psiv-check (portabilité) {label}"));
        fs::create_dir_all(path.join("home"))
            .unwrap_or_else(|error| panic!("cannot make {}: {error}", path.display()));
        fs::write(path.join("home/gitconfig"), "")
            .unwrap_or_else(|error| panic!("cannot write config: {error}"));
        Scratch {
            path,
            _guard: guard,
        }
    }

    /// `command` with the case's own Git environment.
    pub fn hermetic(&self, command: &mut Command) {
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_COMMON_DIR",
            "PSIV_RUNTIME_PACK",
        ] {
            command.env_remove(name);
        }
        command
            .env("HOME", self.path.join("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.path.join("home/gitconfig"))
            .env("GIT_CEILING_DIRECTORIES", &self.path);
    }
}

/// What a run printed and how it exited.
pub struct Run {
    pub code: i32,
    pub out: String,
}

impl Run {
    /// The summary's count of `field` (`files`, `links`, `problem(s)`, ...).
    pub fn count(&self, field: &str) -> usize {
        let words: Vec<&str> = self.out.split_whitespace().collect();
        let at = words
            .iter()
            .rposition(|word| word.trim_end_matches([',', ';']) == field)
            .unwrap_or_else(|| panic!("no {field} count in:\n{}", self.out));
        words[at - 1]
            .parse()
            .unwrap_or_else(|_| panic!("no {field} count in:\n{}", self.out))
    }

    pub fn has(&self, text: &str) -> bool {
        self.out.contains(text)
    }
}

impl From<Output> for Run {
    fn from(output: Output) -> Self {
        let mut out = String::from_utf8_lossy(&output.stdout).into_owned();
        out.push_str(&String::from_utf8_lossy(&output.stderr));
        Run {
            code: output.status.code().unwrap_or(-1),
            out,
        }
    }
}

/// A repository built for one case.
pub struct Repo {
    pub scratch: Scratch,
    pub root: PathBuf,
}

impl Repo {
    /// An empty directory that is not yet a repository.
    pub fn plain(label: &str) -> Self {
        let scratch = Scratch::new(label);
        let root = scratch.path.join("repo");
        fs::create_dir_all(&root)
            .unwrap_or_else(|error| panic!("cannot make {}: {error}", root.display()));
        Repo { scratch, root }
    }

    /// A new repository on `main`, without automatic maintenance.
    pub fn new(label: &str) -> Self {
        let repo = Repo::plain(label);
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "maintenance.auto", "false"]);
        repo
    }

    /// `git args` in the repository; a failure fails the case.
    pub fn git(&self, args: &[&str]) -> String {
        String::from_utf8_lossy(&self.git_bytes(args)).into_owned()
    }

    /// Keep the index blob intact when the assertion concerns its bytes.
    pub fn git_bytes(&self, args: &[&str]) -> Vec<u8> {
        let mut command = Command::new("git");
        command.current_dir(&self.root).args(args);
        self.scratch.hermetic(&mut command);
        let output = command
            .output()
            .unwrap_or_else(|error| panic!("cannot run git: {error}"));
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    pub fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        let path = self.path(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .unwrap_or_else(|error| panic!("cannot make {}: {error}", parent.display()));
        }
        fs::write(&path, content)
            .unwrap_or_else(|error| panic!("cannot write {}: {error}", path.display()));
    }

    pub fn write_all(&self, files: &[(&str, &str)]) {
        for (name, text) in files {
            self.write(name, text);
        }
    }

    pub fn remove(&self, name: &str) {
        fs::remove_file(self.path(name))
            .unwrap_or_else(|error| panic!("cannot remove {name}: {error}"));
    }

    /// Stage everything: the change the checker reads.
    pub fn add(&self) {
        self.git(&["add", "-A"]);
    }

    /// `psiv-check args` from `dir` (default the root).
    pub fn run_in(&self, dir: &Path, args: &[&str]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_psiv-check"));
        command.current_dir(dir).args(args);
        self.scratch.hermetic(&mut command);
        command
            .output()
            .unwrap_or_else(|error| panic!("cannot run psiv-check: {error}"))
            .into()
    }

    pub fn run(&self, args: &[&str]) -> Run {
        self.run_in(&self.root, args)
    }

    /// Write `files`, stage everything, and run `psiv-check args`.
    pub fn check(&self, files: &[(&str, &str)], args: &[&str]) -> Run {
        self.write_all(files);
        self.add();
        self.run(args)
    }

    /// The change's files, as the checks list them.
    pub fn files(&self) -> Vec<String> {
        psiv_check::repo_files::repo_files(&self.root, &[])
            .unwrap_or_else(|error| panic!("{error}"))
    }
}

/// `psiv-check docs` in a new repository holding `files`.
pub fn docs(files: &[(&str, &str)]) -> Run {
    Repo::new("docs").check(files, &["docs"])
}

/// A file body, one newline-terminated line per part.
pub fn lines(parts: &[&str]) -> String {
    parts.iter().map(|part| format!("{part}\n")).collect()
}

/// Exactly `count` lines of text, one per line.
pub fn text_lines(count: usize, tag: &str) -> String {
    (1..=count)
        .map(|index| format!("{tag} {index}\n"))
        .collect()
}

/// This repository, when the case runs in a checkout with its history; a
/// source tree without `.git` (a packaged build) has no change to list.
pub fn own_checkout() -> Option<PathBuf> {
    let root = psiv_testkit::repo_root();
    root.join(".git").exists().then_some(root)
}

/// `psiv-check args` at this repository's root, with the caller's environment.
pub fn run_own(root: &Path, args: &[&str]) -> Run {
    Command::new(env!("CARGO_BIN_EXE_psiv-check"))
        .current_dir(root)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("cannot run psiv-check: {error}"))
        .into()
}
