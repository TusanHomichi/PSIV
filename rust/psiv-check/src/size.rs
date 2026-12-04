//! The file-size rule (docs/DEVELOPMENT.md, "File size").
//!
//! Every file of the change that is text - what a commit made with
//! `git add -A` would contain, a new unstaged file included, and no NUL byte
//! in the first 8 KiB - is counted the way an editor counts it, a final line
//! without a newline included, and a file over `MAX_LINES` fails the run.
//! Files matching `EXEMPT`, the generated and data files that grow with their
//! content rather than with anyone's editing, are passed over; the list is
//! the rule's own, and docs/DEVELOPMENT.md names the same globs.
//!
//! The rule has one form and no exceptions list: `EXEMPT` is the only
//! carve-out, and a non-exempt file over the limit is reorganized into
//! cohesive modules rather than let through. The command takes no
//! arguments, so there is nothing to configure and no way to record a file
//! the rule should pass.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;

use fancy_regex::Regex;

use crate::parallel;
use crate::regex::{compile, search};
use crate::text::{count_byte_lines, fnmatch};

pub const MAX_LINES: usize = 1000;
/// How much of a file is read for a NUL byte, which marks it binary.
const BINARY_SNIFF_BYTES: usize = 8192;
/// Generated and data files (owner decision, 2026-09-24): a manifest, a
/// transcript or a lock file grows with its content, and splitting one is not
/// the reorganization the rule asks a change to make. Globs are `fnmatch`
/// patterns, with `**` also crossing directories.
pub const EXEMPT: [&str; 5] = [
    "*.json",
    "*.tsv",
    "*.csv",
    "*.lock",
    "**/replay_fixtures/**",
];

/// `pattern` as `fnmatch` reads it, with `**` also matching across `/` and
/// `**/` matching no directory at all.
fn glob_re(pattern: &str) -> Regex {
    let mut out = String::from("^");
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = rest.strip_prefix("**/") {
            out.push_str("(?:.*/)?");
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix("**") {
            out.push_str(".*");
            rest = after;
            continue;
        }
        match c {
            '*' => out.push_str("[^/]*"),
            '?' => out.push_str("[^/]"),
            _ => out.push_str(&fancy_regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
        rest = &rest[c.len_utf8()..];
    }
    out.push_str(r"\z");
    compile(&out)
}

static EXEMPT_RE: LazyLock<Vec<Regex>> =
    LazyLock::new(|| EXEMPT.iter().map(|pattern| glob_re(pattern)).collect());

/// Whether `path` is a generated or data file the rule passes over.
pub fn exempt(path: &str) -> bool {
    EXEMPT
        .iter()
        .zip(EXEMPT_RE.iter())
        .any(|(pattern, re)| fnmatch(path, pattern) || search(re, path).is_some())
}

/// Lines in `path`, or None when it is absent or binary (a NUL in 8 KiB).
/// Content is bytes: any encoding may be committed and only a count is
/// wanted.
fn counted_lines(path: &Path) -> Option<usize> {
    let mut data = Vec::new();
    File::open(path).ok()?.read_to_end(&mut data).ok()?;
    let sniffed = &data[..data.len().min(BINARY_SNIFF_BYTES)];
    (!sniffed.contains(&0)).then(|| count_byte_lines(&data))
}

/// What one run counted: the files listed, those passed over and why, and
/// those over the limit.
#[derive(Debug, Default, PartialEq)]
pub struct Counts {
    pub files: usize,
    pub exempt: usize,
    pub not_text: usize,
    pub over: usize,
}

/// `(problems, counts)` for `files` at `root`, one problem per offender, in
/// path order.
pub fn check(root: &Path, files: &[String]) -> (Vec<String>, Counts) {
    let mut sorted = files.to_vec();
    sorted.sort();
    let sizes = parallel::map(&sorted, |path| {
        if exempt(path) {
            Err(true)
        } else {
            counted_lines(&root.join(path)).ok_or(false)
        }
    });
    let mut counts = Counts {
        files: files.len(),
        ..Counts::default()
    };
    let mut problems = Vec::new();
    for (path, size) in sorted.iter().zip(sizes) {
        match size {
            Err(true) => counts.exempt += 1,
            Err(false) => counts.not_text += 1, // a binary file, or a path staged but gone
            Ok(lines) if lines > MAX_LINES => {
                problems.push(format!("{path}: {lines} lines (limit {MAX_LINES})"))
            }
            Ok(_) => {}
        }
    }
    counts.over = problems.len();
    (problems, counts)
}

/// The one-line report: what was scanned, and how many problems it found.
pub fn summary(counts: &Counts, problems: usize) -> String {
    format!(
        "scanned {} files ({} exempt, {} binary or missing), {} over the limit; {problems} problem(s)",
        counts.files, counts.exempt, counts.not_text, counts.over
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exempt_globs_cross_directories_where_they_say() {
        for path in [
            "a.json",
            "deep/dir/table.tsv",
            "Cargo.lock",
            "replay_fixtures/x.rs",
            "a/replay_fixtures/b/c.rs",
        ] {
            assert!(exempt(path), "{path}");
        }
        for path in [
            "a.json.rs",
            "lock",
            "a/replay_fixtures",
            "replay_fixturesx/y.rs",
        ] {
            assert!(!exempt(path), "{path}");
        }
    }
}
