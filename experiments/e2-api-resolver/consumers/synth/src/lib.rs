//! A synthetic third consumer (a made-up sports league), written after the
//! kit was frozen to test that new shapes need no kit edits: nested maps,
//! composite keys, a merged directory, a container format, and five shapes
//! from the TSB study:
//!
//! 1. slot-typed records: a roster slot (part of the key) fixes the record
//!    type, through a key-aware [`TableValidator`];
//! 2. an aggregate byte budget: every player name shares one text heap;
//! 3. closed-scale ratings: only values on one ladder decode;
//! 4. post-merge cross-references: depth charts name players by composite
//!    key, checked after every pack applied;
//! 5. a read-only, code-backed field: `overall` is computed by the
//!    simulator and cannot be patched.
//!
//! Every name, value, ladder and limit here is invented.

pub mod pak;

use reborn_kit::json::{DecodeError, Node, decode};
use reborn_kit::{
    Budget, ContentSchema, CrossRef, FileSet, KeyKind, KeyPart, ReadOnlyField, RecordKey,
    TableHandle, TableLayout, TableSpec, TableValidator, Typed,
};
use serde::de::{self, Unexpected};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

/// The closed rating ladder.
pub const LADDER: [u8; 8] = [5, 10, 20, 30, 45, 60, 80, 99];

/// A rating on [`LADDER`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Rating(u8);

impl Rating {
    /// The value.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}

impl<'de> Deserialize<'de> for Rating {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = u8::deserialize(d)?;
        if LADDER.contains(&v) {
            Ok(Self(v))
        } else {
            Err(de::Error::invalid_value(
                Unexpected::Unsigned(v.into()),
                &"a rating on the ladder 5..99",
            ))
        }
    }
}

/// `mod.json` `"game": { "synth": {} }`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SynthExt {}

impl reborn_kit::GameExt for SynthExt {
    const NAMESPACE: &'static str = "synth";
}

/// Uniform colours.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Uniform {
    /// Main colour.
    pub primary: String,
    /// Trim colour.
    pub trim: String,
}

/// A team with nested maps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Team {
    /// Display name.
    pub name: String,
    /// Uniforms by occasion.
    pub uniforms: BTreeMap<String, Uniform>,
}

/// Roster slots; the slot decides the record type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Slot {
    /// First passer.
    Qb1,
    /// Second passer.
    Qb2,
    /// First runner.
    Rb1,
    /// Second runner.
    Rb2,
    /// Kicker.
    K,
}

/// Passer ratings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Passing {
    /// Arm.
    pub arm: Rating,
    /// Accuracy.
    pub accuracy: Rating,
}

/// Runner ratings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Running {
    /// Speed.
    pub speed: Rating,
    /// Power.
    pub power: Rating,
}

/// Kicker ratings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kicking {
    /// Leg.
    pub leg: Rating,
    /// Accuracy.
    pub accuracy: Rating,
}

/// A rostered player, typed by slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Player<R> {
    /// Name (shares the name heap).
    pub name: String,
    /// Computed by the simulator: present in built data, never authored
    /// by packs (absent on added players until the simulator runs).
    #[serde(default)]
    pub overall: Option<Rating>,
    /// Slot-specific ratings.
    pub ratings: R,
}

/// A roster record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rostered {
    /// In a passer slot.
    Passer(Player<Passing>),
    /// In a runner slot.
    Runner(Player<Running>),
    /// In the kicker slot.
    Kicker(Player<Kicking>),
}

/// Decodes a roster record by the slot in its key (shape 1).
#[derive(Debug, Clone, Copy)]
pub struct RosterValidator;

impl TableValidator for RosterValidator {
    type Record = Rostered;

    fn decode(&self, key: &RecordKey, record: &Node) -> Result<Rostered, DecodeError> {
        let slot = match key.0.get(1) {
            Some(KeyPart::Str(s)) => s.clone(),
            _ => String::new(),
        };
        let slot: Slot = decode(&Node::from_value(
            &serde_json::Value::String(slot),
            record.origin,
        ))?;
        Ok(match slot {
            Slot::Qb1 | Slot::Qb2 => Rostered::Passer(decode(record)?),
            Slot::Rb1 | Slot::Rb2 => Rostered::Runner(decode(record)?),
            Slot::K => Rostered::Kicker(decode(record)?),
        })
    }
}

/// A depth-chart entry naming a rostered player by `(team, slot)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Depth {
    /// Team id.
    pub team: String,
    /// Slot of the starter.
    pub starter: String,
}

/// The name heap's size in bytes (names are stored NUL-terminated).
pub const NAME_HEAP: usize = 96;

/// `league/teams.json`.
pub static TEAMS: TableSpec = TableSpec {
    allow_add: true,
    ..TableSpec::new(
        "teams",
        FileSet::File("league/teams.json"),
        TableLayout::KeyedObject { key: KeyKind::Str },
    )
};

/// `rosters/*.json`: `{ team: { slot: player } }`, merged across files.
pub static ROSTERS: TableSpec = TableSpec {
    allow_add: true,
    allow_delete: true,
    read_only: &[ReadOnlyField {
        field: "/overall",
        capability: "computed by the season simulator",
    }],
    budgets: &[Budget {
        name: "name-heap",
        field: "/name",
        limit: NAME_HEAP,
        measure: |s| s.len() + 1,
    }],
    ..TableSpec::new(
        "rosters",
        FileSet::Dir {
            dir: "rosters",
            ext: "json",
        },
        TableLayout::NestedObject {
            levels: &[KeyKind::Str, KeyKind::Str],
        },
    )
};

/// `league/depth.json`: `{ team: { role: { team, starter } } }`.
pub static DEPTH: TableSpec = TableSpec {
    refs: &[CrossRef {
        fields: &["/team", "/starter"],
        target: "rosters",
    }],
    ..TableSpec::new(
        "depth",
        FileSet::File("league/depth.json"),
        TableLayout::NestedObject {
            levels: &[KeyKind::Str, KeyKind::Str],
        },
    )
};

/// Typed handles.
#[derive(Debug, Clone, Copy)]
pub struct Tables {
    /// Teams.
    pub teams: TableHandle<Team>,
    /// Rosters.
    pub rosters: TableHandle<Rostered>,
    /// Depth charts.
    pub depth: TableHandle<Depth>,
}

/// The league schema.
#[must_use]
pub fn schema() -> (ContentSchema, Tables) {
    let mut schema = ContentSchema::new();
    let tables = Tables {
        teams: schema.table(&TEAMS, Typed::<Team>::new()),
        rosters: schema.table(&ROSTERS, RosterValidator),
        depth: schema.table(&DEPTH, Typed::<Depth>::new()),
    };
    schema.validate().expect("valid schema");
    (schema, tables)
}
