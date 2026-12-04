//! What a document may not be or say: a run record (issue #119), a lane's
//! name (issue #120), a host-absolute home path, or a version a pin file owns
//! (issue #133). Runs, receipts and task graphs live in commits, issues and
//! pull requests (`docs/AGENT_WORKFLOW.md`).

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;

use fancy_regex::Regex;

use crate::markdown::{fenced_lines, heading};
use crate::regex::{compile, find_all, search};
use crate::text::read_text;

/// Words of a file name or title (split on anything but letters and digits,
/// any case) that name a run record: a receipt ledger, a journal, a history
/// or an archive.
const RECORD_WORDS: [&str; 8] = [
    "RUNLOG", "JOURNAL", "LEDGER", "LEDGERS", "RECEIPT", "RECEIPTS", "ARCHIVE", "ARCHIVED",
];
/// "Log" names a run record only beside a word for a run or a lane: the game
/// has a message log, and a document about it is research.
const LOG_WORDS: [&str; 2] = ["LOG", "LOGS"];
const RUN_WORDS: [&str; 5] = ["RUN", "RUNS", "RUNNER", "LANE", "LANES"];
/// "History" names a run record only beside a word for the work: the game's
/// world has a history, and a lore document about it is research.
const HISTORY_WORDS: [&str; 2] = ["HISTORY", "HISTORIES"];
const WORK_WORDS: [&str; 7] = [
    "RUN",
    "RUNS",
    "RUNNER",
    "LANE",
    "LANES",
    "IMPLEMENTATION",
    "INTEGRATION",
];

/// A date in a document's title marks it a dated record.
static DATE_RE: LazyLock<Regex> = LazyLock::new(|| compile(r"\b\d{4}-\d{2}-\d{2}\b"));
/// Rows opening with a date make a table a dated receipt ledger at this many.
pub const DATED_ROWS_LIMIT: usize = 3;
pub static DATED_ROW_RE: LazyLock<Regex> =
    LazyLock::new(|| compile(r"^ {0,3}\|\s*\d{4}-\d{2}-\d{2}\b"));
/// A pointer to a run's evidence directory, which no reader of the document
/// can open: a lane's evidence or archived build, or a tool's timestamped
/// receipt. A template naming where receipts go (`build/gate/<UTC stamp>-<sha>/`)
/// passes.
pub static EVIDENCE_PATH_RE: LazyLock<Regex> = LazyLock::new(|| {
    compile(r"\bbuild/(?:[\w.-]*evidence\b|lanes\b|(?:[\w.-]+/)*\d{8}T\d{6}Z-[0-9a-f]{7,40}\b)")
});
/// A delivery lane's name, the attribution of a finding to whoever ran it
/// (issue #120): a hyphenated name ending in "lane" (`oracle-lane's`,
/// `battle-scout-lane`) or a lane id (`lane A4`, `lanes P88b`). A document
/// says what the cartridge does and how to reproduce it; who found it is in
/// the Git log.
pub static LANE_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| compile(r"\b[\w-]+-lanes?(?:'s)?(?![\w-])|\b[Ll]anes? [A-Z]{1,4}\d+[a-z]?\b"));
/// A home directory spelled out for one machine, ending in `/`, whitespace,
/// punctuation or the line's end. A path inside a longer one is not one;
/// neither is the path of a network URL, which is blanked out first.
static HOST_HOME_RE: LazyLock<Regex> = LazyLock::new(|| {
    compile(r#"(?<![\w.~/$-])/(?:home|Users)/[A-Za-z0-9._-]+?(?=[/\s.,;:)\]}>"'`]|\z)"#)
});
/// A URL with a scheme; a `file:` URL names a local path and stays checked.
static URL_RE: LazyLock<Regex> =
    LazyLock::new(|| compile(r"\b(?P<scheme>[A-Za-z][A-Za-z0-9+.\-]*)://\S*"));

/// The files that own a toolchain version, and how to read it from each.
const PIN_FILES: [(&str, &str); 2] = [
    (".godot-version", r"^\s*(?P<version>\S+)\s*$"),
    (
        "rust-toolchain.toml",
        r#"(?m)^channel\s*=\s*"(?P<version>[^"]+)""#,
    ),
];

/// The words of `text` that name a run record, sorted; empty when none do.
pub fn record_words(text: &str) -> Vec<String> {
    let words: BTreeSet<String> = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_uppercase)
        .collect();
    let has = |list: &[&str]| words.iter().any(|word| list.contains(&word.as_str()));
    words
        .iter()
        .filter(|word| {
            let word = word.as_str();
            RECORD_WORDS.contains(&word)
                || (LOG_WORDS.contains(&word) && has(&RUN_WORDS))
                || (HISTORY_WORDS.contains(&word) && has(&WORK_WORDS))
        })
        .cloned()
        .collect()
}

/// A message when the file `name` is named as a run record.
pub fn record_name_problem(name: &str) -> Option<String> {
    let file = name.rsplit('/').next().unwrap_or(name);
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
    let found = record_words(stem);
    found.first().map(|word| {
        format!("{name}:1: run record file name ({word}): runs and receipts belong in commits, issues and pull requests")
    })
}

/// `(line, text)` of the document's title: its first `#` heading, or, in a
/// document without one, its first non-blank line outside a fenced block.
fn document_title<'a>(lines: &[&'a str]) -> Option<(usize, &'a str)> {
    let mut first = None;
    for line in fenced_lines(lines) {
        if line.info.is_some() || line.text.trim().is_empty() {
            continue;
        }
        if let Some((1, text)) = heading(line.text) {
            return Some((line.index + 1, text));
        }
        first.get_or_insert((line.index + 1, line.text));
    }
    first
}

/// A message when the document's title names it a run record or dates it.
pub fn record_title_problem(name: &str, lines: &[&str]) -> Option<String> {
    let (line, text) = document_title(lines)?;
    if let Some(word) = record_words(text).first() {
        let word = word.to_lowercase();
        return Some(format!(
            "{name}:{line}: run record title ({word}): runs and receipts belong in commits, issues and pull requests"
        ));
    }
    search(&DATE_RE, text).map(|date| {
        format!(
            "{name}:{line}: dated title ({}): a dated record belongs in commits, issues and pull requests",
            date.as_str()
        )
    })
}

/// The host-absolute home paths one line names. A network URL is a remote
/// path, so it is blanked before the scan; a `file://` URL keeps its path.
pub fn host_home_paths(text: &str) -> Vec<String> {
    if !text.contains("/home/") && !text.contains("/Users/") {
        return Vec::new();
    }
    let mut blanked = String::with_capacity(text.len());
    let mut copied = 0;
    for url in crate::regex::captures_all(&URL_RE, text) {
        let whole = url.get(0).expect("a match has group 0");
        blanked.push_str(&text[copied..whole.start()]);
        let scheme = url.name("scheme").map_or("", |scheme| scheme.as_str());
        if scheme.eq_ignore_ascii_case("file") {
            blanked.push_str(&" ".repeat("file://".len()));
            blanked.push_str(&whole.as_str()["file://".len()..]);
        } else {
            blanked.push_str(&crate::text::blank(whole.as_str()));
        }
        copied = whole.end();
    }
    blanked.push_str(&text[copied..]);
    find_all(&HOST_HOME_RE, &blanked)
        .iter()
        .map(|found| found.as_str().to_owned())
        .collect()
}

/// `text` with every ASCII punctuation character escaped for a pattern.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// One version a pin file owns: the file, the version, and the pattern that
/// finds it written out (not inside a longer number, but behind a `v`).
pub struct Pin {
    pub file: &'static str,
    version: String,
    pattern: Regex,
}

impl Pin {
    /// The pinned version as `text` writes it out, if it does.
    pub fn written_in<'t>(&self, text: &'t str) -> Option<&'t str> {
        if !text.contains(&self.version) {
            return None;
        }
        search(&self.pattern, text).map(|found| found.as_str())
    }
}

/// The version each `PIN_FILES` file pins at `root`.
pub fn pinned_versions(root: &Path) -> Vec<Pin> {
    PIN_FILES
        .iter()
        .filter_map(|(file, reader)| {
            let text = read_text(&root.join(file))?;
            let found = crate::regex::captures_all(&compile(reader), &text)
                .into_iter()
                .next()?;
            let version = found.name("version")?.as_str().to_owned();
            let pattern = compile(&format!(r"(?<![\d.]){}(?!\d|\.\d)", escape(&version)));
            Some(Pin {
                file,
                version,
                pattern,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_words_need_their_companions() {
        assert_eq!(record_words("RUNNER_LOG_KURAN"), ["LOG"]);
        assert!(record_words("MESSAGE_LOG").is_empty());
        assert_eq!(record_words("Lane and integration history"), ["HISTORY"]);
        assert!(record_words("The history of Algo").is_empty());
        assert_eq!(record_words("Field journal"), ["JOURNAL"]);
    }

    #[test]
    fn home_paths_outside_network_urls() {
        assert_eq!(
            host_home_paths("file:///home/carol/f.png and /home/dave."),
            ["/home/carol", "/home/dave"]
        );
        assert!(host_home_paths("https://example.com/home/x ~/home/a/b $HOME/x").is_empty());
        assert_eq!(host_home_paths("`/Users/erin`"), ["/Users/erin"]);
    }
}
