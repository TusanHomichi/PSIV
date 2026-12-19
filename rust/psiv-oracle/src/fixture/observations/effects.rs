//! Hit-flag reading, action target resolution, and cross-side effect diffs.
//!
//! Ported from `oracle/fixture/observations.py`.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::super::errors::FixtureError;
use super::super::logs::Log;
use super::{DAMAGE_STORED, HP_COLUMNS, PARTY_IDS, side_of};

/// The two verdict bytes `loc_B6A2`'s chance roll writes.
pub const HIT_FLAG_VALUES: &[&str] = &["00", "01"];

/// `Fighters_Hit_Flags` byte meaning "not targeted, or missed".
pub const NOT_TARGETED: &str = "FF";

/// How many `Fighters_Hit_Flags` slots the log carries (`hit_00`..`hit_08`).
pub const HIT_FLAGS: usize = 9;

/// All status bits except `StatusDead` (`$04`) and `StatusAndroidDead` (`$40`).
pub const STATUS_EFFECT_BITS: i64 = 0xFF & !(0x04 | 0x40);

/// Stat cells read for action effects on each side.
pub const EFFECT_FIELDS: &[(&str, &[&str])] = &[
    (
        "party",
        &["status", "str", "agi_bat", "dex", "atk", "dfs", "men"],
    ),
    (
        "enemy",
        &[
            "status", "agi_bat", "atk", "dfs", "str_bat", "men_bat", "dex_bat", "mdfs_bat",
            "atk_bat", "dfs_bat",
        ],
    ),
];

/// One resolved target of an action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActionTarget {
    pub id: u16,
    pub hit: String,
    pub damage: Option<i64>,
    pub damage_frame: Option<i64>,
    pub hp_after: i64,
    pub died: bool,
}

/// Stat cell change tuple `[fighter_id, field, before, after]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatEffect {
    pub id: u16,
    pub field: &'static str,
    pub before: i64,
    pub after: i64,
}

impl Serialize for StatEffect {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = serializer.serialize_seq(Some(4))?;
        seq.serialize_element(&self.id)?;
        seq.serialize_element(self.field)?;
        seq.serialize_element(&self.before)?;
        seq.serialize_element(&self.after)?;
        seq.end()
    }
}

/// Observed changes across all seated fighters during one action window.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ActionEffects {
    pub hp: Vec<[i64; 3]>,
    pub status: Vec<[i64; 3]>,
    pub stats: Vec<StatEffect>,
}

/// Action record produced by [`action_record`] before assembly enrichment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawActionRecord {
    pub actor: u16,
    pub start_frame: i64,
    pub end_frame: i64,
    pub hit_frame: Option<i64>,
    pub verdict_frame: i64,
    pub rolls: Vec<[i64; 2]>,
    pub roll_count: usize,
    pub targets: Vec<ActionTarget>,
}

/// The log's `Fighters_Hit_Flags` column for a one-based fighter id.
#[must_use]
pub fn hit_flag_column(fighter_id: u16) -> String {
    format!("hit_{:02}", fighter_id - 1)
}

/// The nine `Fighters_Hit_Flags` bytes, by fighter id, at `frame`.
pub fn hit_flags(log: &Log, frame: i64) -> Result<Vec<String>, FixtureError> {
    let mut flags = Vec::with_capacity(HIT_FLAGS);
    for id in 1..=(HIT_FLAGS as u16) {
        flags.push(log.raw(frame, &hit_flag_column(id))?.to_owned());
    }
    Ok(flags)
}

fn is_verdict(value: &str) -> bool {
    HIT_FLAG_VALUES.contains(&value) || value == NOT_TARGETED
}

/// The frame the action's last `loc_B6A2` pass left its verdicts on.
pub fn pass_frame(
    log: &Log,
    start: i64,
    end: i64,
    roll_frames: &[i64],
) -> Result<i64, FixtureError> {
    let roll_set: BTreeSet<i64> = roll_frames.iter().copied().collect();
    let mut found = None;
    let mut previous = if log.contains_frame(start - 1) {
        Some(hit_flags(log, start - 1)?)
    } else {
        None
    };
    for frame in start..=end {
        if !log.contains_frame(frame) {
            continue;
        }
        let values = hit_flags(log, frame)?;
        if roll_set.contains(&frame)
            && previous.as_ref().is_some_and(|prev| prev != &values)
            && values.iter().all(|v| is_verdict(v))
        {
            found = Some(frame);
        }
        previous = Some(values);
    }
    if let Some(frame) = found {
        return Ok(frame);
    }
    for frame in start..=end {
        if roll_set.contains(&frame) {
            return Ok(frame);
        }
    }
    Ok(start)
}

fn default_hp_columns() -> BTreeMap<u16, &'static str> {
    HP_COLUMNS.iter().copied().collect()
}

fn stored_damage(log: &Log, frame: i64, col: &str) -> Result<Option<i64>, FixtureError> {
    let value = log.signed(frame, col)?;
    Ok((DAMAGE_STORED.0..=DAMAGE_STORED.1)
        .contains(&value)
        .then_some(value))
}

/// Build the raw action record for one turn window.
#[expect(
    clippy::too_many_arguments,
    reason = "matches oracle/fixture/observations.py action_record signature directly"
)]
pub fn action_record(
    log: &Log,
    actor: u16,
    start: i64,
    end: i64,
    rolls: &[(i64, usize)],
    occupied: &BTreeSet<u16>,
    columns: Option<&BTreeMap<u16, &'static str>>,
    roll_frames: &[i64],
) -> Result<RawActionRecord, FixtureError> {
    let owned_default;
    let cols = match columns {
        Some(c) => c,
        None => {
            owned_default = default_hp_columns();
            &owned_default
        }
    };
    let verdict_frame = pass_frame(log, start, end, roll_frames)?;
    let flags = hit_flags(log, verdict_frame)?;
    let mut hit_frame = None;
    for frame in start..=end {
        if !log.contains_frame(frame) {
            continue;
        }
        if (0..HIT_FLAGS).any(|slot| log.changed(frame, &format!("hit_{slot:02}"))) {
            hit_frame = Some(frame);
            break;
        }
    }
    let opposing = if side_of(actor) == "party" {
        "enemy"
    } else {
        "party"
    };
    let mut targets = Vec::new();
    for id in 1..=9u16 {
        if side_of(id) != opposing || !occupied.contains(&id) {
            continue;
        }
        let dmg_col = format!("dmg_{:02}", id - 1);
        let mut damage_frame = None;
        for frame in start..=end {
            if !log.contains_frame(frame) {
                continue;
            }
            let curr = stored_damage(log, frame, &dmg_col)?;
            if curr.is_some() && stored_damage(log, frame - 1, &dmg_col)? != curr {
                damage_frame = Some(frame);
                break;
            }
        }
        let hit = flags[(id - 1) as usize].clone();
        let resolved = HIT_FLAG_VALUES.contains(&hit.as_str());
        if !resolved && damage_frame.is_none() {
            continue;
        }
        let hp_col = cols
            .get(&id)
            .ok_or_else(|| FixtureError(format!("unknown fighter slot {id}")))?;
        let hp = log.signed(end, hp_col)?;
        let damage = match damage_frame {
            Some(df) if df != 0 => stored_damage(log, df, &dmg_col)?,
            _ => None,
        };
        targets.push(ActionTarget {
            id,
            hit,
            damage,
            damage_frame,
            hp_after: hp,
            died: hp <= 0,
        });
    }
    let roll_pairs: Vec<[i64; 2]> = rolls.iter().map(|&(f, c)| [f, c as i64]).collect();
    let roll_count = rolls.iter().map(|&(_, c)| c).sum();
    Ok(RawActionRecord {
        actor,
        start_frame: start,
        end_frame: end,
        hit_frame,
        verdict_frame,
        rolls: roll_pairs,
        roll_count,
        targets,
    })
}

fn effect_fields_for(
    fighter_id: u16,
    columns: &BTreeMap<u16, &'static str>,
) -> Option<(String, &'static [&'static str])> {
    if columns.get(&fighter_id) == Some(&"vehicle_fighter_hp") {
        return None;
    }
    let prefix = PARTY_IDS
        .iter()
        .find_map(|&(name, id)| (id == fighter_id).then_some(name))
        .map(str::to_owned)
        .or_else(|| {
            (6..=9)
                .contains(&fighter_id)
                .then(|| format!("e{}", fighter_id - 5))
        })?;
    let side = side_of(fighter_id);
    let fields = EFFECT_FIELDS
        .iter()
        .find_map(|&(k, v)| (k == side).then_some(v))?;
    Some((prefix, fields))
}

/// What the action moved on any fighter, either side.
pub fn action_effects(
    log: &Log,
    start: i64,
    end: i64,
    occupied: &BTreeSet<u16>,
    columns: Option<&BTreeMap<u16, &'static str>>,
) -> Result<ActionEffects, FixtureError> {
    let owned_default;
    let cols = match columns {
        Some(c) => c,
        None => {
            owned_default = default_hp_columns();
            &owned_default
        }
    };
    let mut effects = ActionEffects::default();
    for &id in occupied {
        let Some(&hp_col) = cols.get(&id) else {
            continue;
        };
        if !log.has(hp_col) {
            continue;
        }
        let before = log.signed(start, hp_col)?;
        let after = log.signed(end, hp_col)?;
        if before != after {
            effects.hp.push([i64::from(id), before, after]);
        }
        let Some((prefix, fields)) = effect_fields_for(id, cols) else {
            continue;
        };
        for &name in fields {
            let column = format!("{prefix}_{name}");
            if !log.has(&column) {
                continue;
            }
            let mut was = log.signed(start, &column)?;
            let mut now = log.signed(end, &column)?;
            if name == "status" {
                was &= STATUS_EFFECT_BITS;
                now &= STATUS_EFFECT_BITS;
            }
            if was == now {
                continue;
            }
            if name == "status" {
                effects.status.push([i64::from(id), was, now]);
            } else {
                effects.stats.push(StatEffect {
                    id,
                    field: name,
                    before: was,
                    after: now,
                });
            }
        }
    }
    Ok(effects)
}
