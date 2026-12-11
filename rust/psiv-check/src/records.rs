//! What a document may not be or say: a run record (issue #119), a lane's
//! name (issue #120), a host-absolute home path, or a version a pin file owns
//! (issue #133). Runs, receipts and task graphs live in commits, issues and
//! pull requests (`docs/AGENT_WORKFLOW.md`).

use std::collections::BTreeSet;
use std::path::Path;

use crate::markdown::Document;
use crate::prose::{first_date, home_directories, urls, version_in};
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

/// Rows opening with a date make a table a dated receipt ledger at this many.
pub const DATED_ROWS_LIMIT: usize = 3;

/// Reads a pinned version from its file's text, or says why it cannot.
type PinReader = fn(&str) -> Result<String, String>;

/// The files that own a toolchain version, and how to read it from each.
const PIN_FILES: [(&str, PinReader); 2] = [
    (".godot-version", godot_version),
    ("rust-toolchain.toml", rust_channel),
];

/// `.godot-version`: one word, the version.
fn godot_version(text: &str) -> Result<String, String> {
    match text.split_whitespace().collect::<Vec<_>>()[..] {
        [version] => Ok(version.to_owned()),
        _ => Err("not one version word".to_owned()),
    }
}

/// `rust-toolchain.toml`: the `[toolchain]` table's `channel`.
fn rust_channel(text: &str) -> Result<String, String> {
    let table: toml::Table = toml::from_str(text).map_err(|error| error.message().to_owned())?;
    table
        .get("toolchain")
        .and_then(|toolchain| toolchain.get("channel"))
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "no [toolchain] channel string".to_owned())
}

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

/// `(line, text)` of the document's title: its first level-one heading,
/// or, in a document without one, its first non-blank line outside a fenced
/// block.
fn document_title<'a>(text: &'a str, document: &'a Document) -> Option<(usize, &'a str)> {
    if let Some(heading) = document.headings.iter().find(|heading| heading.level == 1) {
        return Some((heading.line, heading.text.as_str()));
    }
    crate::text::splitlines(text)
        .into_iter()
        .enumerate()
        .map(|(index, line)| (index + 1, line))
        .find(|(number, line)| !document.fenced.contains(number) && !line.trim().is_empty())
}

/// A message when the document's title names it a run record or dates it.
pub fn record_title_problem(name: &str, text: &str, document: &Document) -> Option<String> {
    let (line, text) = document_title(text, document)?;
    if let Some(word) = record_words(text).first() {
        let word = word.to_lowercase();
        return Some(format!(
            "{name}:{line}: run record title ({word}): runs and receipts belong in commits, issues and pull requests"
        ));
    }
    first_date(text).map(|date| {
        format!(
            "{name}:{line}: dated title ({date}): a dated record belongs in commits, issues and pull requests"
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
    for (start, end, scheme) in urls(text) {
        blanked.push_str(&text[copied..start]);
        let url = &text[start..end];
        if scheme.eq_ignore_ascii_case("file") {
            blanked.push_str(&" ".repeat("file://".len()));
            blanked.push_str(&url["file://".len()..]);
        } else {
            blanked.push_str(&crate::text::blank(url));
        }
        copied = end;
    }
    blanked.push_str(&text[copied..]);
    home_directories(&blanked)
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// One version a pin file owns: the file and the version, found written
/// out when not inside a longer number (`prose::version_in`).
pub struct Pin {
    pub file: &'static str,
    version: String,
}

impl Pin {
    /// The pinned version as `text` writes it out, if it does.
    pub fn written_in<'t>(&self, text: &'t str) -> Option<&'t str> {
        version_in(text, &self.version)
    }
}

/// The version each `PIN_FILES` file at `root` pins, and a problem for
/// each one present that does not read as its format says.
pub fn pinned_versions(root: &Path) -> (Vec<Pin>, Vec<String>) {
    let mut pins = Vec::new();
    let mut problems = Vec::new();
    for (file, reader) in PIN_FILES {
        let Some(text) = read_text(&root.join(file)) else {
            continue;
        };
        match reader(&text) {
            Ok(version) => pins.push(Pin { file, version }),
            Err(error) => problems.push(format!("{file}:1: pinned version unreadable: {error}")),
        }
    }
    (pins, problems)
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

    #[test]
    fn pins_are_read_by_their_file_format() {
        assert_eq!(godot_version("4.7.2\n").as_deref(), Ok("4.7.2"));
        assert!(godot_version("4.7.2 stable\n").is_err());
        let toolchain = "# pin\n[toolchain]\nchannel = \"1.2.3\"\nprofile = \"minimal\"\n";
        assert_eq!(rust_channel(toolchain).as_deref(), Ok("1.2.3"));
        // A `channel` outside the `[toolchain]` table is not the pin.
        assert!(rust_channel("[other]\nchannel = \"1.2.3\"\n").is_err());
        assert!(rust_channel("[toolchain\nchannel = 1").is_err());
        let pin = Pin {
            file: ".godot-version",
            version: "4.7.2".to_owned(),
        };
        assert_eq!(pin.written_in("Godot v4.7.2."), Some("4.7.2"));
        assert_eq!(pin.written_in("14.7.2 and 4.7.21 and 4.7.2.1"), None);
    }
}
