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

use crate::lex::python::{Kind, Token, is_op};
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
                    let mut init_lines = BTreeSet::new();
                    for tokens in lines {
                        for (index, token) in tokens.iter().enumerate() {
                            if is_git_init(&tokens, index) {
                                init_lines.insert(token.line);
                            }
                            if let Kind::Str {
                                spelling, plain, ..
                            } = &token.kind
                                && spelling.contains("init")
                            {
                                let scan_commands = string_in_code_context(&tokens, index);
                                for line in
                                    embedded_git_init_lines(spelling, *plain, scan_commands, 0)
                                {
                                    init_lines.insert(token.line + line - 1);
                                }
                            }
                        }
                    }
                    for line in init_lines {
                        problems.push(format!(
                            "{path}:{line}: start a test repository with tests/scratch_git.py"
                        ));
                    }
                }
                Err(error) => problems.push(format!("{path}: {error}")),
            }
        }
    }
    problems
}

fn python_literal(token: &Token) -> Option<&str> {
    match &token.kind {
        Kind::Str { spelling, .. } => Some(spelling),
        _ => None,
    }
}

fn string_in_code_context(tokens: &[Token], index: usize) -> bool {
    let before = index.checked_sub(1).and_then(|at| tokens.get(at));
    let after = tokens.get(index + 1);
    let before_code = before.is_some_and(|token| match &token.kind {
        Kind::Op(op) => matches!(op.as_str(), "(" | "[" | "{" | "=" | "," | "+" | ":" | ";"),
        Kind::Name(name) => name == "return",
        _ => false,
    });
    let after_code = after.is_some_and(|token| {
        matches!(&token.kind, Kind::Op(op) if matches!(op.as_str(), ")" | "]" | "}" | "," | "+" | ":" | ";"))
    });
    before_code || after_code
}

fn literal_string_fragments(spelling: &str) -> String {
    let chars: Vec<char> = spelling.chars().collect();
    let mut fragments = String::new();
    let mut at = 0;
    while at < chars.len() {
        match chars[at] {
            '{' if chars.get(at + 1) == Some(&'{') => {
                fragments.push('{');
                at += 2;
            }
            '}' if chars.get(at + 1) == Some(&'}') => {
                fragments.push('}');
                at += 2;
            }
            '{' => {
                let mut depth = 1;
                at += 1;
                while at < chars.len() && depth > 0 {
                    match chars[at] {
                        '{' => {
                            depth += 1;
                            at += 1;
                        }
                        '}' => {
                            depth -= 1;
                            at += 1;
                        }
                        '\n' => {
                            fragments.push('\n');
                            at += 1;
                        }
                        _ => at += 1,
                    }
                }
            }
            c => {
                fragments.push(c);
                at += 1;
            }
        }
    }
    fragments
}

fn embedded_git_init_lines(
    spelling: &str,
    plain: bool,
    scan_commands: bool,
    depth: usize,
) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    if depth > 8 || !spelling.contains("init") {
        return found;
    }
    let content = if plain {
        spelling.to_owned()
    } else {
        literal_string_fragments(spelling)
    };
    if !content.contains("init") {
        return found;
    }
    if scan_commands {
        for (index, line) in content.lines().enumerate() {
            if line_has_git_init_command(line) {
                found.insert(index + 1);
            }
        }
    }
    if let Ok(lines) = crate::lex::python::token_lines(&content) {
        for tokens in lines {
            for (index, token) in tokens.iter().enumerate() {
                if is_git_init(&tokens, index) {
                    found.insert(token.line);
                }
                if let Kind::Str {
                    spelling, plain, ..
                } = &token.kind
                    && spelling.contains("init")
                    && string_in_code_context(&tokens, index)
                {
                    for line in embedded_git_init_lines(spelling, *plain, true, depth + 1) {
                        found.insert(token.line + line - 1);
                    }
                }
            }
        }
    }
    found
}

fn line_has_git_init_command(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return false;
    }
    let words = shell_words(trimmed);
    let mut start = 0;
    while start < words.len() {
        while start < words.len() && matches!(words[start].as_str(), ";" | "|" | "&") {
            start += 1;
        }
        let mut end = start;
        while end < words.len() && !matches!(words[end].as_str(), ";" | "|" | "&") {
            end += 1;
        }
        if start < end && segment_has_git_init(&words[start..end]) {
            return true;
        }
        start = end;
    }
    false
}

fn shell_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    for c in line.chars() {
        match quote {
            Some(mark) => {
                if c == mark {
                    quote = None;
                } else {
                    word.push(c);
                }
            }
            None => match c {
                '\'' | '"' => quote = Some(c),
                ' ' | '\t' | '\r' => {
                    if !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                    }
                }
                '#' if word.is_empty() => break,
                ';' | '|' | '&' => {
                    if !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                    }
                    words.push(c.to_string());
                }
                _ => word.push(c),
            },
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

fn segment_has_git_init(words: &[String]) -> bool {
    let mut index = 0;
    while index < words.len()
        && !words[index].starts_with('-')
        && words[index].contains('=')
        && words[index].split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        })
    {
        index += 1;
    }
    let Some(command) = words.get(index) else {
        return false;
    };
    if command.rsplit(['/', '\\']).next() != Some("git") {
        return false;
    }
    index += 1;
    while let Some(word) = words.get(index) {
        if !word.starts_with('-') {
            break;
        }
        index += if matches!(
            word.as_str(),
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env"
        ) {
            2
        } else {
            1
        };
    }
    if words.get(index).map(String::as_str) != Some("init") {
        return false;
    }
    let tail = &words[index + 1..];
    let mut bare = 0;
    let mut at = 0;
    while at < tail.len() {
        let word = &tail[at];
        if word.starts_with('-') {
            at += if matches!(
                word.as_str(),
                "-b" | "--initial-branch"
                    | "--template"
                    | "--separate-git-dir"
                    | "--object-format"
                    | "--ref-format"
            ) {
                2
            } else {
                1
            };
        } else {
            bare += 1;
            if bare > 1 {
                return false;
            }
            at += 1;
        }
    }
    true
}

fn is_git_subcommand(word: &str) -> bool {
    matches!(
        word,
        "add"
            | "am"
            | "apply"
            | "archive"
            | "bisect"
            | "blame"
            | "branch"
            | "bundle"
            | "cat-file"
            | "check-ignore"
            | "checkout"
            | "cherry"
            | "cherry-pick"
            | "clean"
            | "clone"
            | "commit"
            | "commit-tree"
            | "config"
            | "describe"
            | "diff"
            | "diff-files"
            | "diff-index"
            | "diff-tree"
            | "fetch"
            | "for-each-ref"
            | "format-patch"
            | "fsck"
            | "gc"
            | "grep"
            | "hash-object"
            | "help"
            | "init"
            | "lfs"
            | "log"
            | "ls-files"
            | "ls-tree"
            | "maintenance"
            | "merge"
            | "merge-base"
            | "merge-tree"
            | "mktree"
            | "mv"
            | "name-rev"
            | "notes"
            | "pack-objects"
            | "pull"
            | "push"
            | "read-tree"
            | "rebase"
            | "reflog"
            | "remote"
            | "replace"
            | "rerere"
            | "reset"
            | "restore"
            | "rev-list"
            | "rev-parse"
            | "rm"
            | "shortlog"
            | "show"
            | "show-ref"
            | "sparse-checkout"
            | "stash"
            | "status"
            | "submodule"
            | "switch"
            | "symbolic-ref"
            | "tag"
            | "update-index"
            | "update-ref"
            | "var"
            | "version"
            | "whatchanged"
            | "worktree"
            | "write-tree"
    )
}

fn literal_vector_open(tokens: &[Token], at: usize) -> Option<usize> {
    let mut depth = 0usize;
    for index in (0..at).rev() {
        match &tokens[index].kind {
            Kind::Op(op) if matches!(op.as_str(), ")" | "]" | "}") => depth += 1,
            Kind::Op(op) if matches!(op.as_str(), "(" | "[" | "{") => {
                if depth > 0 {
                    depth -= 1;
                } else if matches!(op.as_str(), "(" | "[") {
                    return Some(index);
                } else {
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

fn is_command_position(tokens: &[Token], start: usize, at: usize) -> bool {
    let mut option_value = false;
    let mut expression = None;
    for (index, token) in tokens.iter().enumerate().take(at + 1).skip(start) {
        if let Some(depth) = &mut expression {
            match &token.kind {
                Kind::Op(op) if matches!(op.as_str(), "(" | "[" | "{") => *depth += 1,
                Kind::Op(op) if matches!(op.as_str(), ")" | "]" | "}") && *depth > 0 => *depth -= 1,
                Kind::Op(op) if *depth == 0 && matches!(op.as_str(), "," | "+" | "]") => {
                    expression = None;
                }
                _ => {}
            }
            continue;
        }
        if matches!(&token.kind, Kind::Op(op) if matches!(op.as_str(), "," | "(" | "[" | "]" | "+" | ")" | "="))
        {
            continue;
        }
        let Some(word) = python_literal(token) else {
            option_value = false;
            expression = Some(0);
            continue;
        };
        if std::mem::take(&mut option_value) {
            continue;
        }
        if word.starts_with('-') {
            option_value = matches!(
                word,
                "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env"
            );
            continue;
        }
        return index == at;
    }
    false
}

fn is_git_init(tokens: &[Token], at: usize) -> bool {
    if python_literal(&tokens[at]) != Some("init") {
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
            python_literal(t).is_some_and(|s| s.rsplit(['/', '\\']).next() == Some("git"))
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
            if matches!(&token.kind, Kind::Op(op) if matches!(op.as_str(), "," | "(" | "[" | "]" | "+" | ")" | "="))
            {
                continue;
            }
            if wrapper
                && matches!(&token.kind, Kind::Name(_))
                && is_op(&tokens[index + 1], "=")
                && tokens.get(index + 2).is_some_and(
                    |next| matches!(&next.kind, Kind::Op(op) if matches!(op.as_str(), "[" | "(")),
                )
            {
                option_value = false;
                continue;
            }
            let Some(word) = python_literal(token) else {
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
                // Keep known Git subcommands, branch, path and message
                // arguments as the command word.
                && !is_git_subcommand(word)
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
    // list or tuple distinguish argument vectors from unrelated labels.
    if !tokens.get(at + 1).is_some_and(|t| is_op(t, ",")) {
        return false;
    }
    let Some(open) = literal_vector_open(tokens, at) else {
        return false;
    };
    if !is_command_position(tokens, open + 1, at) {
        return false;
    }
    if open == 0 || !is_op(&tokens[open - 1], "=") {
        return true;
    }
    // Distinguish assignments (including typed lists, tuples and +=) from
    // comparisons.
    let lhs = match &tokens[..open - 1] {
        [.., op] if ["=", "!", "<", ">"].iter().any(|sign| is_op(op, sign)) => return false,
        [name, colon, ..] if is_op(colon, ":") => Some(name),
        [.., name, plus] if is_op(plus, "+") => Some(name),
        _ => tokens[..open - 1].last(),
    };
    let Some(Kind::Name(variable)) = lhs.map(|token| &token.kind) else {
        return true;
    };
    let label_like = variable
        .rsplit('_')
        .next()
        .is_some_and(|last| matches!(last, "label" | "labels"));
    !(label_like
        && tokens
            .get(at + 2)
            .and_then(python_literal)
            .is_some_and(|arg| !arg.starts_with('-')))
}
