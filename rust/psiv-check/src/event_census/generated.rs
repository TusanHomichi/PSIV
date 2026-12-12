//! The generated sections: the census table and the issue and ceiling block
//! in `rust/psiv-core/tests/event_census.rs`, and the census and count
//! tables in `docs/scenes/EVENT_COVERAGE.md`. Each lies between a begin and
//! an end marker; [`write`] replaces the text between them, and [`check`]
//! compares it with what the census derives.

use std::collections::{BTreeMap, btree_map::Entry};
use std::fs;
use std::path::Path;

use super::allowlist::{Allowlist, ISSUES};
use super::{CORE_TEST, Census, DOC, Disposition, Registry, Source, disposition};

/// The command that regenerates every section.
pub const REGENERATE: &str =
    "cargo run --manifest-path rust/Cargo.toml -p psiv-check -- event-census --write";

/// A generated section: its file and markers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Section {
    pub file: &'static str,
    pub begin: &'static str,
    pub end: &'static str,
    pub what: &'static str,
}

/// The core test's issue and ceiling block.
pub const CONSTS: Section = Section {
    file: CORE_TEST,
    begin: "// allowlist:begin",
    end: "// allowlist:end",
    what: "issue and ceiling block",
};
/// The core test's census table.
pub const TABLE: Section = Section {
    file: CORE_TEST,
    begin: "    // census:begin",
    end: "    // census:end",
    what: "census table",
};
/// The document's census table.
pub const DOC_ROWS: Section = Section {
    file: DOC,
    begin: "<!-- census:begin -->",
    end: "<!-- census:end -->",
    what: "census table",
};
/// The document's allowlist counts.
pub const COUNTS: Section = Section {
    file: DOC,
    begin: "<!-- counts:begin -->",
    end: "<!-- counts:end -->",
    what: "allowlist counts",
};

/// The text between `begin` and the `end` after it, without the newlines
/// at either edge; None when a marker is missing.
pub fn between<'a>(text: &'a str, begin: &str, end: &str) -> Option<&'a str> {
    let start = text.find(begin)? + begin.len();
    let stop = start + text[start..].find(end)?;
    Some(text[start..stop].trim_matches('\n'))
}

/// `text` with `body` between `begin` and `end`, one newline either side.
pub fn replace_between(text: &str, begin: &str, end: &str, body: &str) -> Option<String> {
    let start = text.find(begin)? + begin.len();
    let stop = start + text[start..].find(end)?;
    Some(format!("{}\n{body}\n{}", &text[..start], &text[stop..]))
}

/// The issues and the ceiling, as the core test declares them.
pub fn rust_consts(ceiling: usize) -> String {
    let issues: Vec<String> = ISSUES
        .iter()
        .map(|issue| format!("/// - #{} {}", issue.number, issue.area))
        .collect();
    let numbers: Vec<String> = ISSUES
        .iter()
        .map(|issue| issue.number.to_string())
        .collect();
    format!(
        "/// The tracking issues an allowlist entry may name:\n{}\nconst ISSUES: [u32; {}] = [{}];\n\n\
         /// The most the allowlist may hold. Lower it when a scene lands; never raise it.\n\
         const ALLOWLIST_CEILING: usize = {ceiling};",
        issues.join("\n"),
        ISSUES.len(),
        numbers.join(", ")
    )
}

/// The core test's census rows.
pub fn rust_rows(census: &Census, registry: &Registry, allowlist: &Allowlist) -> String {
    let rows: Vec<String> = census
        .events
        .values()
        .map(|event| {
            let row = match disposition(census, registry, allowlist, event.index) {
                Disposition::Scene => "Disposition::Scene".to_owned(),
                Disposition::Null => "Disposition::Null".to_owned(),
                Disposition::Chained(caller) => format!("Disposition::InsideScene(0x{caller:04X})"),
                Disposition::Allowlisted(issue) => format!("Disposition::Allowlisted({issue})"),
                Disposition::Missing => "Disposition::Missing".to_owned(),
            };
            format!(
                "    (0x{:04X}, \"{}\", {row}),",
                event.index,
                event.shown_label()
            )
        })
        .collect();
    rows.join("\n")
}

/// `(reached by, map or tree)` for the document's row of `sources`, each
/// deduplicated, at most three places shown.
fn reached(sources: &[Source]) -> (String, String) {
    let (mut by, mut places): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for source in sources {
        let (text, found): (String, Vec<String>) = match source {
            Source::Trigger { slots, maps } => {
                let slots: Vec<String> = slots.iter().map(|slot| format!("${slot:02X}")).collect();
                (
                    format!("map trigger {}", slots.join(",")),
                    maps.iter().map(|&map| map.to_owned()).collect(),
                )
            }
            Source::Interaction { slot, map } => (
                format!("interaction area ${slot:02X}"),
                vec![(*map).to_owned()],
            ),
            Source::Dialogue { places } => (
                "dialogue `$F6`".to_owned(),
                places
                    .iter()
                    .map(|(tree, entry)| format!("tree {tree} entry {entry}"))
                    .collect(),
            ),
            Source::Chain { caller, .. } => (format!("called from ${caller:04X}"), Vec::new()),
            Source::Direct { what } => (format!("direct call: {what}"), Vec::new()),
            Source::Other { what } => ((*what).to_owned(), Vec::new()),
        };
        if !by.contains(&text) {
            by.push(text);
        }
        for place in found {
            if !place.is_empty() && !places.contains(&place) {
                places.push(place);
            }
        }
    }
    let mut shown = places
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if places.len() > 3 {
        shown.push_str(&format!(" (+{} more)", places.len() - 3));
    }
    (by.join("; "), shown)
}

/// The document's census table.
pub fn doc_rows(census: &Census, registry: &Registry, allowlist: &Allowlist) -> String {
    let mut lines = vec![
        "| Event | Routine | Reached by | Map or tree | Status |".to_owned(),
        "|---|---|---|---|---|".to_owned(),
    ];
    for event in census.events.values() {
        let status = match disposition(census, registry, allowlist, event.index) {
            Disposition::Scene => format!("scene `{}`", registry[&event.index]),
            Disposition::Null => "null routine (`rts`), no scene needed".to_owned(),
            Disposition::Chained(caller) => format!("inside the caller's scene (`${caller:04X}`)"),
            Disposition::Allowlisted(issue) => format!("allowlisted, #{issue}"),
            Disposition::Missing => "MISSING".to_owned(),
        };
        let (by, places) = reached(&event.sources);
        lines.push(format!(
            "| `${:04X}` | `{}` | {by} | {places} | {status} |",
            event.index,
            event.shown_label()
        ));
    }
    lines.join("\n")
}

/// The document's allowlist counts by issue.
pub fn issue_counts(allowlist: &Allowlist) -> String {
    let mut lines = vec![
        "| Issue | Area | Allowlisted events |".to_owned(),
        "|---:|---|---:|".to_owned(),
    ];
    for issue in ISSUES {
        let count = allowlist
            .values()
            .filter(|&&(number, _)| number == issue.number)
            .count();
        lines.push(format!("| #{} | {} | {count} |", issue.number, issue.area));
    }
    lines.push(format!("| | total | {} |", allowlist.len()));
    lines.join("\n")
}

fn read(root: &Path, file: &str) -> Result<String, String> {
    fs::read_to_string(root.join(file)).map_err(|error| format!("{file}: cannot read: {error}"))
}

/// A problem when `section` of `text` is not `expected`.
pub fn compare(section: Section, text: &str, expected: &str) -> Option<String> {
    match between(text, section.begin, section.end) {
        None => Some(format!(
            "{}: the {} markers `{}` and `{}` are missing",
            section.file,
            section.what,
            section.begin.trim(),
            section.end.trim()
        )),
        Some(found) if found != expected => Some(format!(
            "{}: the {} is not the census's: regenerate with `{REGENERATE}`",
            section.file, section.what
        )),
        Some(_) => None,
    }
}

/// Every section under `root` that differs from `expected`, `(section,
/// body)`, as problems.
pub fn check(root: &Path, expected: &[(Section, String)]) -> Vec<String> {
    let mut problems = Vec::new();
    for (section, body) in expected {
        match read(root, section.file) {
            Ok(text) => problems.extend(compare(*section, &text, body)),
            Err(error) => problems.push(error),
        }
    }
    problems
}

/// Check all markers and prepare both files before replacing any section.
pub fn write(root: &Path, sections: &[(Section, String)]) -> Result<(), String> {
    let mut files = BTreeMap::new();
    for (section, body) in sections {
        let file = section.file;
        let text = match files.entry(file) {
            Entry::Vacant(entry) => entry.insert(read(root, file)?),
            Entry::Occupied(entry) => entry.into_mut(),
        };
        *text = replace_between(text, section.begin, section.end, body)
            .ok_or_else(|| format!("{file}: the {} markers are missing", section.what))?;
    }
    for (file, text) in files {
        fs::write(root.join(file), text)
            .map_err(|error| format!("{file}: cannot write: {error}"))?;
    }
    Ok(())
}
