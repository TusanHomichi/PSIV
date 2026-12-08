//! Report stale deferrals to closed issues in the change (issue #159).
//!
//! Replaces the retired Python issue-ref checker: scans every tracked/unignored
//! text file line by line for `#N` references within 80 characters of a
//! deferral phrase (`until`, `deferred`, `pending`, `tracked in`, `follow-up`,
//! `stopgap`, `not yet`). Issue states come from `--states FILE` (offline/tests)
//! or one paginated `gh api` query written to `--cache`. When `gh` is
//! unavailable or unauthenticated, reports skipped and exits cleanly.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::LazyLock;

use fancy_regex::Regex;
use serde_json::Value;

use crate::Report;
use crate::regex::{captures_all, compile, search};
use crate::text::splitlines;

/// Window radius (in Unicode characters on either side of `#N`) on the same line.
pub const NEAR: usize = 80;

const TEXT_SUFFIXES: &[&str] = &[
    "md",
    "rs",
    "py",
    "json",
    "toml",
    "yml",
    "yaml",
    "gd",
    "sh",
    "cfg",
    "txt",
    "tscn",
    "gdextension",
];
const SKIP_PREFIXES: &[&str] = &["reference/ps4disasm/", "build/", ".git/"];

static DEFERRAL: LazyLock<Regex> = LazyLock::new(|| {
    compile(r"(?i)\b(?:until|deferred|pending|tracked\s+in|follow-up|stopgap|not\s+yet)\b")
});
static REFERENCE: LazyLock<Regex> = LazyLock::new(|| compile(r"#(\d+)\b"));

/// A single stale deferral hit on a closed issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueHit {
    pub path: String,
    pub line: usize,
    pub issue: u64,
    pub line_text: String,
}

fn char_window(line: &str, start_byte: usize, end_byte: usize, radius: usize) -> &str {
    let win_start = line[..start_byte]
        .char_indices()
        .rev()
        .take(radius)
        .last()
        .map_or(start_byte, |(idx, _)| idx);
    let tail_offset = line[end_byte..]
        .char_indices()
        .nth(radius)
        .map_or(line.len() - end_byte, |(idx, _)| idx);
    &line[win_start..end_byte + tail_offset]
}

fn collapse_whitespace(line: &str, limit: usize) -> String {
    let joined = line.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.chars().take(limit).collect()
}

/// Scan `text` for line-local `#N` deferrals targeting `CLOSED` issues.
pub fn scan_text(path: &str, text: &str, states: &BTreeMap<String, String>) -> Vec<IssueHit> {
    let mut hits = Vec::new();
    for (index, line) in splitlines(text).into_iter().enumerate() {
        let line_no = index + 1;
        for caps in captures_all(&REFERENCE, line) {
            let Some(whole) = caps.get(0) else {
                continue;
            };
            let Some(num_match) = caps.get(1) else {
                continue;
            };
            let window = char_window(line, whole.start(), whole.end(), NEAR);
            if search(&DEFERRAL, window).is_none() {
                continue;
            }
            if states.get(num_match.as_str()).map(String::as_str) != Some("CLOSED") {
                continue;
            }
            let Ok(issue) = num_match.as_str().parse::<u64>() else {
                continue;
            };
            hits.push(IssueHit {
                path: path.to_owned(),
                line: line_no,
                issue,
                line_text: collapse_whitespace(line, 220),
            });
        }
    }
    hits
}

/// Load a `{"N": "OPEN"|"CLOSED"}` JSON map from disk (uppercasing states).
pub fn load_states_file(path: &Path) -> Result<BTreeMap<String, String>, String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("cannot read issue states {}: {error}", path.display()))?;
    let raw: BTreeMap<String, String> = serde_json::from_str(&text)
        .map_err(|error| format!("invalid issue states JSON in {}: {error}", path.display()))?;
    Ok(raw
        .into_iter()
        .map(|(k, v)| (k, v.to_ascii_uppercase()))
        .collect())
}

fn repo_slug_from_url(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches(".git").trim_end_matches('/');
    let mut parts = trimmed.rsplit(['/', ':']);
    let name = parts.next()?.trim();
    let owner = parts.next()?.trim();
    if owner.is_empty() || name.is_empty() {
        return None;
    }
    Some(format!("{owner}/{name}"))
}

/// Query GitHub issue states via `gh api` and write the JSON cache; returns `None`
/// if git origin resolution or `gh` fails.
pub fn fetch_states(
    root: &Path,
    repo: Option<&str>,
    cache: &Path,
) -> Option<BTreeMap<String, String>> {
    let resolved_repo = match repo {
        Some(slug) => slug.to_owned(),
        None => {
            let out = Command::new("git")
                .current_dir(root)
                .args(["remote", "get-url", "origin"])
                .output()
                .ok()?;
            if !out.status.success() {
                return None;
            }
            repo_slug_from_url(&String::from_utf8_lossy(&out.stdout))?
        }
    };
    let endpoint = format!("repos/{resolved_repo}/issues?state=all&per_page=100");
    let out = Command::new("gh")
        .current_dir(root)
        .args(["api", "--paginate", "--slurp", &endpoint])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let pages: Vec<Vec<Value>> = serde_json::from_slice(&out.stdout).ok()?;
    let mut states = BTreeMap::new();
    for page in pages {
        for item in page {
            if item.get("pull_request").is_some() {
                continue;
            }
            let Some(number) = item.get("number").and_then(Value::as_u64) else {
                continue;
            };
            let Some(state) = item.get("state").and_then(Value::as_str) else {
                continue;
            };
            states.insert(number.to_string(), state.to_ascii_uppercase());
        }
    }
    if let Some(parent) = cache.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut serialized) = serde_json::to_string(&states) {
        serialized.push('\n');
        let _ = fs::write(cache, serialized);
    }
    Some(states)
}

fn is_scanned_text_path(rel_path: &str) -> bool {
    if SKIP_PREFIXES
        .iter()
        .any(|prefix| rel_path.starts_with(prefix))
    {
        return false;
    }
    let Some(ext) = Path::new(rel_path).extension().and_then(|s| s.to_str()) else {
        return false;
    };
    TEXT_SUFFIXES.contains(&ext)
}

/// Run the stale issue-deferral check across repository `files`.
pub fn report(
    root: &Path,
    files: &[String],
    repo: Option<&str>,
    cache: &Path,
    states_file: Option<&Path>,
) -> Result<Report, String> {
    let states = match states_file {
        Some(path) => Some(load_states_file(path)?),
        None => fetch_states(root, repo, cache),
    };
    let Some(states) = states else {
        return Ok(Report {
            problems: Vec::new(),
            summary: vec![
                "issue refs: skipped (gh is unavailable or not authenticated)".to_owned(),
            ],
        });
    };

    let mut sorted_files: Vec<&str> = files
        .iter()
        .map(String::as_str)
        .filter(|path| is_scanned_text_path(path))
        .collect();
    sorted_files.sort_unstable();

    let mut problems = Vec::new();
    for rel in sorted_files {
        let Ok(bytes) = fs::read(root.join(rel)) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        for hit in scan_text(rel, &text, &states) {
            problems.push(format!(
                "{}:{}: #{} is closed but the line defers to it\n  {}",
                hit.path, hit.line, hit.issue, hit.line_text
            ));
        }
    }
    let summary = vec![format!(
        "issue refs: {} stale deferral(s) to closed issues",
        problems.len()
    )];
    Ok(Report { problems, summary })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn states() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("3".to_owned(), "CLOSED".to_owned()),
            ("4".to_owned(), "OPEN".to_owned()),
            ("5".to_owned(), "CLOSED".to_owned()),
        ])
    }

    fn hits(text: &str) -> Vec<IssueHit> {
        scan_text("docs/README.md", text, &states())
    }

    #[test]
    fn deferral_to_closed_issue_is_reported() {
        let found = hits("The remaining work is pending until #3 lands.\n");
        let summary: Vec<(u64, usize)> = found.iter().map(|h| (h.issue, h.line)).collect();
        assert_eq!(summary, vec![(3, 1)]);
    }

    #[test]
    fn history_mention_of_closed_issue_is_not_reported() {
        assert!(hits("Fixed in #3 by the rewrite.\n").is_empty());
    }

    #[test]
    fn deferral_to_open_issue_is_not_reported() {
        assert!(hits("Deferred until #4 lands.\n").is_empty());
    }

    #[test]
    fn phrase_must_be_close_to_reference() {
        let far = format!("Deferred until {} #3.\n", "x".repeat(100));
        assert!(hits(&far).is_empty());
        let near = hits("Deferred until the rewrite #3.\n");
        assert_eq!(near.iter().map(|h| h.issue).collect::<Vec<_>>(), vec![3]);
    }

    #[test]
    fn reference_on_later_line_is_not_flagged() {
        assert!(hits("Deferred until the rewrite.\nSee #3.\n").is_empty());
        let found = hits("Deferred until #5.\n");
        assert_eq!(found.iter().map(|h| h.issue).collect::<Vec<_>>(), vec![5]);
    }

    #[test]
    fn every_reference_in_sentence_is_reported() {
        let found = hits("Tracked in #3 and #5 and #4.\n");
        assert_eq!(
            found.iter().map(|h| h.issue).collect::<Vec<_>>(),
            vec![3, 5]
        );
    }

    #[test]
    fn phrase_after_reference_is_deferral() {
        let found = hits("#3 is still pending the rewrite.\n");
        assert_eq!(found.iter().map(|h| h.issue).collect::<Vec<_>>(), vec![3]);
    }

    #[test]
    fn word_containing_deferral_word_does_not_flag() {
        assert!(hits("The translator mentions #3.\n").is_empty());
    }

    #[test]
    fn tracked_as_adjective_is_not_deferral() {
        assert!(hits("The tracked code mentions #3.\n").is_empty());
        assert!(hits("Tracked files sat over the limit (#3).\n").is_empty());
    }

    #[test]
    fn multibyte_utf8_window_and_repo_slug_and_report_work() {
        let utf8_line = format!("Pending {} — #3.\n", "é".repeat(30));
        assert_eq!(hits(&utf8_line).len(), 1);
        assert_eq!(
            repo_slug_from_url("git@github.com:FieldmouseWorks/PSIV.git\n").as_deref(),
            Some("FieldmouseWorks/PSIV")
        );
        assert_eq!(
            repo_slug_from_url("https://github.com/FieldmouseWorks/PSIV.git").as_deref(),
            Some("FieldmouseWorks/PSIV")
        );

        let root = psiv_testkit::scratch_dir("psiv-issues");
        fs::write(root.join("README.md"), "Pending until #3 closes.\n").expect("write md");
        let states_path = root.join("states.json");
        fs::write(&states_path, r#"{"3": "closed", "4": "open"}"#).expect("write states");

        let files = vec!["README.md".to_owned(), "build/ignored.md".to_owned()];
        let cache = root.join("cache.json");
        let res = report(&root, &files, None, &cache, Some(&states_path)).expect("report");
        assert_eq!(res.problems.len(), 1);
        assert!(res.problems[0].contains("README.md:1: #3 is closed"));
    }
}
