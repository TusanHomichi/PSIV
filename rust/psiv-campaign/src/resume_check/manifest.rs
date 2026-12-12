//! The resume manifest and its judgement.
//!
//! The manifest is `{"format": 1, "halts": [...]}`; each entry is one halt:
//!
//! - `chapter`, `objective`, `objective_kind`, `kind`: where and how it stops
//!   (a chapter of the route, an objective index, a non-empty objective kind
//!   and a non-empty halt kind);
//! - `battle`: for a lost battle (`kind` `lost_battle`) only, `event:N` or
//!   `random`;
//! - `resumes`: the chapters after the first whose resume reaches it, each in
//!   one entry only;
//! - `issue`: the GitHub issue that owns it,
//!   `https://github.com/<owner>/<repo>/issues/<n>`;
//! - `date`: the calendar date it was recorded, `YYYY-MM-DD`;
//! - `note`: optional words.
//!
//! An entry with another key, or two entries for one halt, is a problem.

use std::path::Path;

use serde::Serialize;
use serde_json::{Map, Value};

use super::Refused;
use super::outcome::{End, Outcome};
use super::text::{repr, show};

/// The keys a manifest entry may carry.
const ENTRY_KEYS: [&str; 9] = [
    "chapter",
    "objective",
    "objective_kind",
    "kind",
    "battle",
    "resumes",
    "issue",
    "date",
    "note",
];

/// Where and how a halt stopped: the chapter, the objective index, the
/// objective kind, the halt kind and the battle (null for a halt that is not
/// a lost battle). A halt is the entry whose key equals its own. Each part is
/// the value as written, so a malformed entry still has a key to name it by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HaltKey {
    /// The chapter the halt happened in.
    pub chapter: Value,
    /// The objective index within that chapter.
    pub objective: Value,
    /// The objective's kind.
    pub objective_kind: Value,
    /// The halt's kind.
    pub kind: Value,
    /// `event:N` or `random` for a lost battle; null otherwise.
    pub battle: Value,
}

impl HaltKey {
    /// The key a manifest entry names; an absent part is null.
    #[must_use]
    pub fn of_entry(entry: &Map<String, Value>) -> HaltKey {
        let field = |name: &str| entry.get(name).cloned().unwrap_or(Value::Null);
        HaltKey {
            chapter: field("chapter"),
            objective: field("objective"),
            objective_kind: field("objective_kind"),
            kind: field("kind"),
            battle: field("battle"),
        }
    }

    /// The halt for a problem line: `chapter C objective N KIND (HALT)`, or
    /// `(HALT in BATTLE)` for a lost battle.
    #[must_use]
    pub fn describe(&self) -> String {
        let how = if self.battle.is_null() {
            show(&self.kind)
        } else {
            format!("{} in {}", show(&self.kind), show(&self.battle))
        };
        format!(
            "chapter {} objective {} {} ({how})",
            show(&self.chapter),
            show(&self.objective),
            show(&self.objective_kind)
        )
    }
}

/// A manifest's entries, as written, and what is wrong with them.
#[derive(Debug, Clone)]
pub struct Manifest {
    /// Every entry, a malformed one included.
    pub entries: Vec<Value>,
    /// What is wrong with the entries, one line each, in entry order.
    pub problems: Vec<String>,
}

/// Reads the manifest at `path` and checks its entries against the route's
/// chapter ids `ids`, in route order.
///
/// # Errors
///
/// [`Refused`] when the file cannot be read, is not JSON, or is not
/// `{"format": 1, "halts": [...]}`.
pub fn load_manifest(path: &Path, ids: &[String]) -> Result<Manifest, Refused> {
    let data: Value = std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|text| serde_json::from_str(&text).map_err(|e| e.to_string()))
        .map_err(|e| Refused(format!("cannot read the manifest {}: {e}", path.display())))?;
    let halts = data
        .as_object()
        .filter(|data| data.get("format").and_then(Value::as_u64) == Some(1))
        .and_then(|data| data.get("halts"))
        .and_then(Value::as_array)
        .ok_or_else(|| {
            Refused(format!(
                "{}: expected {{\"format\": 1, \"halts\": [...]}}",
                path.display()
            ))
        })?;
    let later = ids.get(1..).unwrap_or_default();
    let mut problems = Vec::new();
    let mut seen_keys: Vec<(HaltKey, usize)> = Vec::new();
    let mut seen_resumes: Vec<(&str, usize)> = Vec::new();
    for (n, entry) in halts.iter().enumerate() {
        let Some(entry) = entry.as_object() else {
            problems.push(format!("manifest entry {n}: not an object"));
            continue;
        };
        let key = HaltKey::of_entry(entry);
        let at = format!("manifest entry {n} ({})", key.describe());
        let mut problem = |what: String| problems.push(format!("{at}: {what}"));
        let mut unknown: Vec<&String> = entry
            .keys()
            .filter(|name| !ENTRY_KEYS.contains(&name.as_str()))
            .collect();
        unknown.sort();
        let unknown: Vec<Value> = unknown.into_iter().cloned().map(Value::String).collect();
        if !unknown.is_empty() {
            problem(format!("unknown keys {}", repr(&Value::Array(unknown))));
        }
        if !text(entry, "chapter").is_some_and(|chapter| ids.iter().any(|id| id == chapter)) {
            problem(format!(
                "chapter {} is not in the route",
                repr(&key.chapter)
            ));
        }
        if key.objective.as_u64().is_none() {
            problem("objective must be an objective index".to_owned());
        }
        if text(entry, "objective_kind").is_none_or(str::is_empty) {
            problem("no objective kind".to_owned());
        }
        if text(entry, "kind").is_none_or(str::is_empty) {
            problem("no halt kind".to_owned());
        }
        let lost = text(entry, "kind") == Some("lost_battle");
        if lost && !key.battle.as_str().is_some_and(is_battle_name) {
            problem("a lost battle names its battle (event:<n> or random)".to_owned());
        }
        if !lost && !key.battle.is_null() {
            problem("only a lost battle names a battle".to_owned());
        }
        if !text(entry, "issue").is_some_and(is_issue_link) {
            problem("no issue link (https://github.com/<owner>/<repo>/issues/<n>)".to_owned());
        }
        if !text(entry, "date").is_some_and(is_calendar_date) {
            problem("no date (YYYY-MM-DD)".to_owned());
        }
        let resumes = match entry.get("resumes") {
            Some(Value::Array(resumes)) if !resumes.is_empty() => resumes.as_slice(),
            _ => {
                problem("no resume points".to_owned());
                &[]
            }
        };
        for start in resumes {
            match start
                .as_str()
                .filter(|start| later.iter().any(|id| id == start))
            {
                None => problem(format!(
                    "resume point {} is not a chapter after the first",
                    repr(start)
                )),
                Some(start) => match seen_resumes.iter().find(|(seen, _)| *seen == start) {
                    Some((_, other)) => {
                        problem(format!("resume point {start} is also in entry {other}"));
                    }
                    None => seen_resumes.push((start, n)),
                },
            }
        }
        // A third entry for one halt names the second: the latest one seen.
        match seen_keys.iter_mut().find(|(seen, _)| *seen == key) {
            Some((_, other)) => {
                problem(format!("the same halt as entry {other}"));
                *other = n;
            }
            None => seen_keys.push((key, n)),
        }
    }
    Ok(Manifest {
        entries: halts.clone(),
        problems,
    })
}

fn text<'a>(entry: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    entry.get(name).and_then(Value::as_str)
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// `event:N` or `random`.
fn is_battle_name(text: &str) -> bool {
    text == "random" || text.strip_prefix("event:").is_some_and(digits)
}

/// `https://github.com/<owner>/<repo>/issues/<n>`, the owner and repository
/// made of letters, digits, `_`, `.` and `-`.
fn is_issue_link(text: &str) -> bool {
    let name = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-'))
    };
    let Some(path) = text.strip_prefix("https://github.com/") else {
        return false;
    };
    let parts: Vec<&str> = path.split('/').collect();
    matches!(
        parts.as_slice(),
        [owner, repo, "issues", number] if name(owner) && name(repo) && digits(number)
    )
}

/// `YYYY-MM-DD`, a day of the proleptic Gregorian calendar from year 1.
fn is_calendar_date(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let [year, month, day] = parts.as_slice() else {
        return false;
    };
    if year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return false;
    }
    if !(digits(year) && digits(month) && digits(day)) {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) = (year.parse::<u32>(), month.parse::<u32>(), day.parse())
    else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days: u32 = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    year >= 1 && (1..=days).contains(&day)
}

/// Where the outcomes and the manifest disagree, one line each: a resume that
/// did not run, a halt the manifest does not list or lists only from other
/// resume points, an entry whose resume completes or halts elsewhere, and an
/// entry for a resume point the check did not resume.
#[must_use]
pub fn judge(outcomes: &[Outcome], entries: &[Value]) -> Vec<String> {
    let entries: Vec<&Map<String, Value>> = entries.iter().filter_map(Value::as_object).collect();
    // The entry each resume point expects: the first that lists it.
    let mut expected: Vec<(&Value, &Map<String, Value>)> = Vec::new();
    for entry in &entries {
        if let Some(Value::Array(resumes)) = entry.get("resumes") {
            for start in resumes {
                if !expected.iter().any(|(seen, _)| *seen == start) {
                    expected.push((start, entry));
                }
            }
        }
    }
    // Every listed halt; of two entries for one halt, the later.
    let mut listed: Vec<(HaltKey, &Map<String, Value>)> = Vec::new();
    for entry in &entries {
        let key = HaltKey::of_entry(entry);
        match listed.iter_mut().find(|(seen, _)| *seen == key) {
            Some(slot) => slot.1 = entry,
            None => listed.push((key, entry)),
        }
    }
    let field =
        |entry: &Map<String, Value>, name: &str| show(entry.get(name).unwrap_or(&Value::Null));
    let mut problems = Vec::new();
    for outcome in outcomes {
        let start = outcome.start.as_str();
        let entry = expected
            .iter()
            .find(|(seen, _)| seen.as_str() == Some(start))
            .map(|(_, entry)| *entry);
        let stale = |entry: &Map<String, Value>, how: &str| {
            format!(
                "stale: the manifest lists {} from {start} ({}), and that resume {how}",
                HaltKey::of_entry(entry).describe(),
                field(entry, "issue")
            )
        };
        match &outcome.end {
            End::Error { detail } => {
                problems.push(format!("resume from {start} did not run: {detail}"));
            }
            End::Completed { .. } => {
                if let Some(entry) = entry {
                    problems.push(stale(entry, "completes"));
                }
            }
            End::Halted { at, detail, .. } => {
                if entry.is_some_and(|entry| HaltKey::of_entry(entry) == **at) {
                    continue;
                }
                let detail = show(detail);
                let halt = at.describe();
                problems.push(match listed.iter().find(|(key, _)| *key == **at) {
                    Some((_, other)) => format!(
                        "resume from {start} halts at {halt}, which the manifest lists only \
                         from {}: {detail}",
                        field(other, "resumes")
                    ),
                    None => format!(
                        "resume from {start} halts at {halt}, which the manifest does not \
                         list: {detail}"
                    ),
                });
                if let Some(entry) = entry {
                    problems.push(stale(entry, "halts elsewhere"));
                }
            }
        }
    }
    for (start, entry) in expected {
        if !outcomes
            .iter()
            .any(|o| start.as_str() == Some(o.start.as_str()))
        {
            problems.push(format!(
                "the manifest lists {} from {}, which this check did not resume",
                HaltKey::of_entry(entry).describe(),
                show(start)
            ));
        }
    }
    problems
}
