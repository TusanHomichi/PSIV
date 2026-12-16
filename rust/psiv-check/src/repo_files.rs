//! The files in the change, and which paths are local inputs Git ignores.
//!
//! `repo_files` answers "which files belong to the repository" the way a
//! commit made with `git add -A` would: every tracked file plus every
//! working-tree file Git does not ignore, so a new file nobody has staged is
//! checked too (issue #30). `ignored_paths` answers "is this path a local
//! input": the ROM, `reference/`, packs and captures live outside Git, so a
//! link or path naming one resolves only in a prepared checkout and is passed
//! over everywhere.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use crate::text::fnmatch;

/// Why a check cannot run: Git could not list the tree, or the check was not
/// started from the repository root.
#[derive(Debug)]
pub struct RepoError(pub String);

impl fmt::Display for RepoError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for RepoError {}

fn git(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command.current_dir(root).args(args);
    command
}

pub(crate) fn git_output(command: &mut Command) -> io::Result<std::process::Output> {
    #[cfg(target_os = "linux")]
    if psiv_gate::supervise::is_installed() {
        return psiv_gate::supervise::run_cancellable(command)?
            .ok_or_else(|| io::Error::other("could not launch git"));
    }
    command.output()
}

/// The working directory, when it is the root of the Git repository it is in.
pub fn repository_root() -> Result<PathBuf, RepoError> {
    let cwd =
        env::current_dir().map_err(|error| RepoError(format!("no working directory: {error}")))?;
    let output = git_output(&mut git(&cwd, &["rev-parse", "--show-toplevel"]))
        .map_err(|error| RepoError(format!("cannot run git: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(RepoError(format!(
            "not a git repository ({})",
            stderr.trim()
        )));
    }
    let top = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let same = match (fs::canonicalize(&top), fs::canonicalize(&cwd)) {
        (Ok(top), Ok(cwd)) => top == cwd,
        _ => false,
    };
    if !same {
        return Err(RepoError(format!("run from the repository root ({top})")));
    }
    Ok(cwd)
}

/// The repository-relative `/`-separated paths of the files in the change at
/// `root`, sorted: what `git ls-files -z --cached --others --exclude-standard
/// [-- patterns]` lists, a tracked file deleted from disk dropped and a
/// dangling symbolic link kept (its entry still belongs to the change).
pub fn repo_files(root: &Path, patterns: &[&str]) -> Result<Vec<String>, RepoError> {
    let mut args = vec![
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ];
    if !patterns.is_empty() {
        args.push("--");
        args.extend_from_slice(patterns);
    }
    let output = git(root, &args)
        .output()
        .map_err(|error| RepoError(format!("cannot run git in {}: {error}", root.display())))?;
    if !output.status.success() {
        return Err(RepoError(format!(
            "git {} failed in {}: {}",
            args.join(" "),
            root.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let listed: BTreeSet<String> = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .map(|record| String::from_utf8_lossy(record).into_owned())
        .collect();
    Ok(listed
        .into_iter()
        .filter(|path| root.join(path).symlink_metadata().is_ok())
        .collect())
}

/// The members of `files` that `patterns` match the way `repo_files`'
/// pathspecs do: a wildcard matches across `/` (`*.md` is every Markdown
/// file), and a pattern without one names a file or a directory.
pub fn select(files: &[String], patterns: &[&str]) -> Vec<String> {
    let (globs, literals): (Vec<&str>, Vec<&str>) = patterns
        .iter()
        .partition(|pattern| pattern.contains(['*', '?', '[']));
    let literals: Vec<&str> = literals
        .iter()
        .map(|literal| literal.trim_end_matches('/'))
        .collect();
    let mut selected: Vec<String> = files
        .iter()
        .filter(|path| {
            globs.iter().any(|glob| fnmatch(path, glob))
                || literals.iter().any(|literal| {
                    path.as_str() == *literal
                        || path
                            .strip_prefix(literal)
                            .is_some_and(|rest| rest.starts_with('/'))
                })
        })
        .cloned()
        .collect();
    selected.sort();
    selected
}

/// The members of `spellings` Git ignores at `root`, asked in one
/// `git check-ignore --stdin -z`; None when Git refuses the batch, as it does
/// for a path beyond a symbolic link or outside the repository.
fn check_ignore_batch(root: &Path, spellings: &[String]) -> Option<HashSet<String>> {
    let mut child = git(root, &["check-ignore", "--stdin", "-z"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let input: Vec<u8> = spellings
        .iter()
        .flat_map(|spelling| spelling.bytes().chain([0]))
        .collect();
    let writer = thread::spawn(move || stdin.write_all(&input));
    let output = child.wait_with_output().ok()?;
    // A write error means Git stopped reading, which its exit status reports.
    let _ = writer.join();
    match output.status.code() {
        Some(0 | 1) => Some(
            output
                .stdout
                .split(|byte| *byte == 0)
                .filter(|record| !record.is_empty())
                .map(|record| String::from_utf8_lossy(record).into_owned())
                .collect(),
        ),
        _ => None,
    }
}

/// Whether Git ignores the one path `prefix`, asked on its own in both
/// spellings: the batch fallback for a level Git refused.
fn ignored_alone(root: &Path, prefix: &str) -> bool {
    [prefix.to_owned(), format!("{prefix}/")]
        .iter()
        .any(|spelling| {
            git(root, &["check-ignore", "-q", "--", spelling])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        })
}

/// The members of `paths` (repository-relative) that Git ignores at `root`,
/// themselves or through a parent directory.
///
/// A parent is asked first: in a checkout whose ignored input directories are
/// symbolic links (a worktree's `oracle/states`), Git refuses to answer for a
/// path beyond one ("is beyond a symbolic link") and fails the whole
/// question. So the paths are asked one directory level at a time, each level
/// in one batch, and a path whose parent is ignored is not asked again. A
/// directory-only pattern (`oracle/frames/`) matches a path that does not
/// exist only when it is spelled with a trailing slash, so both spellings are
/// asked. When Git refuses a level's batch, its prefixes are asked one at a
/// time, so one path Git cannot answer for fails only itself. A path that
/// climbs out of the repository is never ignored.
pub fn ignored_paths<'a>(paths: impl IntoIterator<Item = &'a str>, root: &Path) -> HashSet<String> {
    let mut answers: HashMap<String, bool> = HashMap::new();
    let mut pending: HashMap<String, Vec<String>> = paths
        .into_iter()
        .map(|path| {
            let parts = path
                .trim_end_matches('/')
                .split('/')
                .map(str::to_owned)
                .collect();
            (path.to_owned(), parts)
        })
        .collect();
    let mut found = HashSet::new();
    let mut depth = 1;
    while !pending.is_empty() {
        let level: BTreeSet<String> = pending
            .values()
            .map(|parts| parts[..depth.min(parts.len())].join("/"))
            .filter(|prefix| !answers.contains_key(prefix))
            .collect();
        let asked: Vec<String> = level
            .iter()
            .filter(|prefix| !prefix.is_empty())
            .cloned()
            .collect();
        if level.contains("") {
            answers.insert(String::new(), false);
        }
        if !asked.is_empty() {
            let spellings: Vec<String> = asked
                .iter()
                .cloned()
                .chain(asked.iter().map(|prefix| format!("{prefix}/")))
                .collect();
            let batch = check_ignore_batch(root, &spellings);
            for prefix in asked {
                let ignored = match &batch {
                    Some(ignored) => {
                        ignored.contains(&prefix) || ignored.contains(&format!("{prefix}/"))
                    }
                    None => ignored_alone(root, &prefix),
                };
                answers.insert(prefix, ignored);
            }
        }
        let mut later = HashMap::new();
        for (path, parts) in pending {
            let prefix = parts[..depth.min(parts.len())].join("/");
            if answers[&prefix] {
                found.insert(path);
            } else if depth < parts.len() {
                later.insert(path, parts);
            }
        }
        pending = later;
        depth += 1;
    }
    found
}

/// Keep the remaining Python callers on the same change set as the Rust
/// checks. An index-only listing misses new files. A bare test repository
/// can start background Git maintenance during fixture cleanup (#371).
pub(crate) fn python_git_owners(root: &Path, files: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    for path in files.iter().filter(|path| path.ends_with(".py")) {
        let Some((dir, name)) = path.split_once('/') else {
            continue;
        };
        if !matches!(dir, "tests" | "tools") {
            continue;
        }
        let source = match fs::read_to_string(root.join(path)) {
            Ok(source) => source,
            Err(error) => {
                problems.push(format!("{path}: cannot check Git ownership: {error}"));
                continue;
            }
        };
        let test = dir == "tests" && !matches!(name, "scratch_git.py" | "test_scratch_git.py");
        for (index, line) in source.lines().enumerate() {
            let mut problem =
                |message: &str| problems.push(format!("{path}:{}: {message}", index + 1));
            if path != "tools/repo_files.py" && line.contains("ls-files") {
                problem("use tools/repo_files.py for the files in the change");
            }
            if dir == "tools" && line.contains("check-ignore") {
                problem("use psiv-check for ignored paths");
            }
        }
        if test && source.contains("init") {
            match crate::lex::python::token_lines(&source) {
                Ok(lines) => {
                    for tokens in lines {
                        for (index, token) in tokens.iter().enumerate() {
                            if is_git_init(&tokens, index) {
                                problems.push(format!(
                                    "{path}:{}: start a test repository with tests/scratch_git.py",
                                    token.line
                                ));
                            }
                        }
                    }
                }
                Err(error) => problems.push(format!("{path}: {error}")),
            }
        }
    }
    problems
}

fn is_git_init(tokens: &[crate::lex::python::Token], at: usize) -> bool {
    use crate::lex::python::{Kind, Token, is_op};
    fn literal(token: &Token) -> Option<&str> {
        match &token.kind {
            Kind::Str { spelling, .. } => Some(spelling),
            _ => None,
        }
    }
    if literal(&tokens[at]) != Some("init") {
        return false;
    }
    // Only the subcommand starts a repository. A later "init" can be a
    // branch, a path or a commit message, regardless of the following flags.
    // Allow a leading repository expression in git(root, ...) and Git's
    // global options in nested or concatenated command lists.
    let before = &tokens[..at];
    if let Some((git, _)) = before
        .iter()
        .enumerate()
        .rev()
        .take_while(|(_, t)| !is_op(t, ";"))
        .find(|(i, t)| {
            literal(t).is_some_and(|s| s.rsplit(['/', '\\']).next() == Some("git"))
                || (matches!(&t.kind, Kind::Name(name) if name == "git" || name.ends_with("_git"))
                    && is_op(&tokens[i + 1], "("))
        })
    {
        let wrapper = matches!(tokens[git].kind, Kind::Name(_));
        let mut option_value = false;
        let mut expression = None;
        for (index, token) in tokens.iter().enumerate().take(at + 1).skip(git + 1) {
            // Skip a computed argument as a unit. Strings inside a call
            // such as path.join("base", "repo") are not Git arguments.
            if let Some(depth) = &mut expression {
                match &token.kind {
                    Kind::Op(op) if matches!(op.as_str(), "(" | "[" | "{") => *depth += 1,
                    Kind::Op(op) if matches!(op.as_str(), ")" | "]" | "}") && *depth > 0 => {
                        *depth -= 1
                    }
                    Kind::Op(op) if *depth == 0 && matches!(op.as_str(), "," | "+" | "]") => {
                        expression = None;
                    }
                    _ => {}
                }
                continue;
            }
            if matches!(&token.kind, Kind::Op(op) if matches!(op.as_str(), "," | "(" | "[" | "]" | "+" | ")"))
            {
                continue;
            }
            let Some(word) = literal(token) else {
                option_value = false;
                expression = Some(0);
                continue;
            };
            if std::mem::take(&mut option_value) {
                continue;
            }
            if wrapper
                && index == git + 2
                && !word.starts_with('-')
                && index < at
                // A wrapper can take a literal working directory before
                // the command, even when it is just a relative basename.
                // Keep unambiguous branch, path and message arguments.
                && !matches!(
                    word,
                    "add" | "branch" | "checkout" | "commit" | "diff" | "log" | "mv"
                        | "lfs" | "restore" | "rm" | "show" | "status" | "submodule" | "switch" | "tag"
                )
            {
                continue;
            }
            if !word.starts_with('-') {
                return index == at;
            }
            option_value = matches!(
                word,
                "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env"
            );
        }
        return false;
    }

    // A table or a separate argument vector can supply the command tail,
    // including the two literals ["init", "repo"]. For an assigned literal
    // list distinguish argument vectors from unrelated lists of labels.
    if !tokens.get(at + 1).is_some_and(|t| is_op(t, ",")) {
        return false;
    }
    let [lhs @ .., equals, open] = before else {
        return true;
    };
    if !is_op(equals, "=") || !is_op(open, "[") {
        return true;
    }
    // Distinguish assignments (including typed lists and +=) from comparisons.
    let lhs = match lhs {
        [.., op] if ["=", "!", "<", ">"].iter().any(|sign| is_op(op, sign)) => return false,
        [name, colon, ..] if is_op(colon, ":") => Some(name),
        [.., name, plus] if is_op(plus, "+") => Some(name),
        _ => lhs.last(),
    };
    let Some(Kind::Name(variable)) = lhs.map(|token| &token.kind) else {
        return true;
    };
    matches!(
        variable.rsplit('_').next(),
        Some("args" | "argv" | "cmd" | "command" | "commands" | "options")
    ) || tokens
        .get(at + 2)
        .and_then(literal)
        .is_none_or(|arg| arg.starts_with('-'))
}
