//! What one resume did, read back from its directory: the exit status the
//! check recorded and the report the runner wrote.

use std::collections::BTreeMap;
use std::path::Path;

use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::manifest::HaltKey;
use super::text::{repr, show};

/// One resume's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The chapter the resume started at.
    pub start: String,
    /// How it ended.
    pub end: End,
}

/// How a resume ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// Exit 0 beside a completed report.
    Completed {
        /// The scripted battles it won.
        won: Vec<u64>,
    },
    /// Exit 2 beside a halted report.
    Halted {
        /// Where and how it stopped.
        at: Box<HaltKey>,
        /// The halt report's own words.
        detail: Value,
        /// The scripted battles it won.
        won: Vec<u64>,
        /// The scripted battle it lost, when the halt is that loss.
        lost: Option<u64>,
    },
    /// Anything else: the resume did not reach a verdict.
    Error {
        /// What the directory held instead.
        detail: String,
    },
}

impl Outcome {
    /// Whether the resume completed.
    #[must_use]
    pub fn completed(&self) -> bool {
        matches!(self.end, End::Completed { .. })
    }

    /// The resume's line in the log: `from NN <start>: <what it did>`.
    #[must_use]
    pub fn line(&self, index: usize) -> String {
        let what = match &self.end {
            End::Completed { .. } => "completed".to_owned(),
            End::Halted { at, detail, .. } => {
                format!("halted at {}: {}", at.describe(), show(detail))
            }
            End::Error { detail } => format!("error: {detail}"),
        };
        format!("from {index:02} {}: {what}", self.start)
    }
}

/// The summary's record: `start`, `result`, `won`, `lost`, then for a halt
/// where it stopped and its detail, for an error the detail.
impl Serialize for Outcome {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("start", &self.start)?;
        let none: &[u64] = &[];
        match &self.end {
            End::Completed { won } => {
                map.serialize_entry("result", "completed")?;
                map.serialize_entry("won", won)?;
                map.serialize_entry("lost", &None::<u64>)?;
            }
            End::Halted {
                at,
                detail,
                won,
                lost,
            } => {
                map.serialize_entry("result", "halted")?;
                map.serialize_entry("won", won)?;
                map.serialize_entry("lost", lost)?;
                map.serialize_entry("chapter", &at.chapter)?;
                map.serialize_entry("objective", &at.objective)?;
                map.serialize_entry("objective_kind", &at.objective_kind)?;
                map.serialize_entry("kind", &at.kind)?;
                map.serialize_entry("battle", &at.battle)?;
                map.serialize_entry("detail", detail)?;
            }
            End::Error { detail } => {
                map.serialize_entry("result", "error")?;
                map.serialize_entry("won", none)?;
                map.serialize_entry("lost", &None::<u64>)?;
                map.serialize_entry("detail", detail)?;
            }
        }
        map.end()
    }
}

/// What the resume in `directory` did: completed (exit 0 and a completed
/// report), halted (exit 2 and a halted report; where and how) or an error
/// (anything else), with the scripted battles it won and the one it lost.
#[must_use]
pub fn outcome_of(directory: &Path, start: &str) -> Outcome {
    Outcome {
        start: start.to_owned(),
        end: end_of(directory).unwrap_or_else(|detail| End::Error { detail }),
    }
}

fn end_of(directory: &Path) -> Result<End, String> {
    let code = std::fs::read_to_string(directory.join("exit"))
        .ok()
        .and_then(|text| text.trim().parse::<i64>().ok())
        .ok_or("no exit status: the resume did not run")?;
    let report: Value = std::fs::read_to_string(directory.join("report.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or_else(|| format!("exit {code} and no report"))?;
    let result = report.get("result").unwrap_or(&Value::Null);
    match (code, result.as_str()) {
        (0, Some("completed")) => Ok(End::Completed {
            won: wins(&battles_of(&report, "event_battles")?),
        }),
        (2, Some("halted")) => halted(&report),
        (0 | 2, _) => Err(format!("exit {code}, report result {}", repr(result))),
        _ => Err(format!(
            "exit {code} beside a {} report: the runner stopped without its verdict",
            repr(result)
        )),
    }
}

fn halted(report: &Value) -> Result<End, String> {
    let battles = battles_of(report, "battles")?;
    let halt = report.get("halt");
    let kind = halt
        .and_then(|h| h.get("kind"))
        .cloned()
        .unwrap_or(Value::Null);
    // The battle a lost battle was lost in is the last one the report lists.
    let last = battles
        .last()
        .filter(|_| kind.as_str() == Some("lost_battle"));
    let battle = match last {
        Some(b) if b.event => Value::String(format!("event:{}", b.id)),
        Some(_) => Value::String("random".to_owned()),
        None => Value::Null,
    };
    let lost = last.filter(|b| b.event && !b.stood).map(|b| b.id);
    let field = |name: &str| report.get(name).cloned().unwrap_or(Value::Null);
    Ok(End::Halted {
        at: Box::new(HaltKey {
            chapter: field("chapter"),
            objective: field("objective_index"),
            objective_kind: field("objective_kind"),
            kind,
            battle,
        }),
        detail: halt
            .and_then(|h| h.get("detail"))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
        won: wins(&battles),
        lost,
    })
}

struct Battle {
    id: u64,
    event: bool,
    stood: bool,
}

/// Completed reports list only scripted battles and omit their kind.
/// Halt reports include random encounters and always identify both kinds.
fn battles_of(report: &Value, name: &str) -> Result<Vec<Battle>, String> {
    #[derive(Deserialize)]
    struct Member {
        standing: bool,
    }
    #[derive(Deserialize)]
    struct Record {
        id: u64,
        party_at_end: Vec<Member>,
    }

    let Some(list) = report.get(name) else {
        return Ok(Vec::new());
    };
    list.as_array()
        .ok_or_else(|| format!("the report's {name} is not a list"))?
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let event = match (name, value.get("kind").and_then(Value::as_str)) {
                ("event_battles", _) | (_, Some("event")) => true,
                (_, Some("encounter")) => false,
                _ => {
                    return Err(format!(
                        "the report's {name}[{index}] has no valid battle kind"
                    ));
                }
            };
            let record = Record::deserialize(value)
                .map_err(|e| format!("the report's {name}[{index}] is invalid: {e}"))?;
            Ok(Battle {
                id: record.id,
                event,
                stood: record.party_at_end.iter().any(|member| member.standing),
            })
        })
        .collect()
}

fn wins(battles: &[Battle]) -> Vec<u64> {
    battles
        .iter()
        .filter(|b| b.event && b.stood)
        .map(|b| b.id)
        .collect()
}

/// The resume points that won a scripted battle and that lost it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Fights {
    /// Resume points whose run won the battle.
    pub won: Vec<String>,
    /// Resume points whose run lost it.
    pub lost: Vec<String>,
}

/// For each scripted battle, by number, the resume points that won it and
/// that lost it.
#[must_use]
pub fn fight_table(outcomes: &[Outcome]) -> BTreeMap<u64, Fights> {
    let mut table: BTreeMap<u64, Fights> = BTreeMap::new();
    for outcome in outcomes {
        let (won, lost) = match &outcome.end {
            End::Completed { won } => (won.as_slice(), None),
            End::Halted { won, lost, .. } => (won.as_slice(), *lost),
            End::Error { .. } => continue,
        };
        for battle in won {
            table
                .entry(*battle)
                .or_default()
                .won
                .push(outcome.start.clone());
        }
        if let Some(battle) = lost {
            table
                .entry(battle)
                .or_default()
                .lost
                .push(outcome.start.clone());
        }
    }
    table
}
