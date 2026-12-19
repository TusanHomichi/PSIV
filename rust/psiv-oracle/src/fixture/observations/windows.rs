//! Turn-order, round boundary, formation load, action window, and wipe/victory
//! observations over the RAM log.
//!
//! Ported from `oracle/fixture/observations.py`.

use std::collections::{BTreeMap, BTreeSet};

use super::super::commands::action_command;
use super::super::errors::FixtureError;
use super::super::logs::Log;
use super::{HP_COLUMNS, PARTY_IDS};

/// The fighters `Battle_Turn_Order` holds: nine id/agility pairs.
pub const ORDER_ENTRIES: usize = 9;

/// `Battle_Turn_Order` at `frame`: `[(fighter id, ordering value)]`.
pub fn turn_order(log: &Log, frame: i64) -> Result<Vec<(u16, i64)>, FixtureError> {
    let mut order = Vec::new();
    for index in (0..2 * ORDER_ENTRIES).step_by(2) {
        let id_col = format!("turn_{index:02}");
        if !log.has(&id_col) {
            break;
        }
        let fighter = log.num(frame, &id_col)?;
        if fighter != 0 {
            let val_col = format!("turn_{:02}", index + 1);
            let value = log.num(frame, &val_col)?;
            order.push((fighter as u16, value));
        }
    }
    Ok(order)
}

/// The frames where `Battle_Turn_Order` is (re)filled: the round starts.
#[must_use]
pub fn round_frames(log: &Log, first: i64, last: i64) -> Vec<i64> {
    let columns: Vec<String> = (0..2 * ORDER_ENTRIES)
        .map(|index| format!("turn_{index:02}"))
        .collect();
    let mut starts = Vec::new();
    for frame in first..=last {
        if !log.contains_frame(frame) {
            continue;
        }
        if columns.iter().any(|column| log.changed(frame, column)) {
            starts.push(frame);
        }
    }
    starts
}

/// Frames that execute `loc_5366`'s round-wide restoration, not a turn.
pub fn round_tail_frames(log: &Log, first: i64, last: i64) -> Result<BTreeSet<i64>, FixtureError> {
    if !log.has("battle_routine") {
        return Ok(BTreeSet::new());
    }
    let mut tails = BTreeSet::new();
    for frame in (first + 1)..=last {
        if log.contains_frame(frame)
            && log.contains_frame(frame - 1)
            && log.num(frame - 1, "battle_routine")? == 0x1C
            && log.num(frame, "battle_routine")? == 6
        {
            tails.insert(frame);
        }
    }
    Ok(tails)
}

/// `[(actor, start, end)]`: one per turn the turn engine ran.
pub fn action_windows(
    log: &Log,
    first: i64,
    last: i64,
    cuts: &[i64],
    roll_frames: &[i64],
) -> Result<Vec<(u16, i64, i64)>, FixtureError> {
    let cut_set: BTreeSet<i64> = cuts.iter().copied().collect();
    let roll_set: BTreeSet<i64> = roll_frames.iter().copied().collect();
    let tails = round_tail_frames(log, first, last)?;
    let mut windows: Vec<(u16, i64, i64)> = Vec::new();
    let mut actor: Option<u16> = None;
    let mut in_tail = false;

    for frame in first..=last {
        if !log.contains_frame(frame) {
            continue;
        }
        if cut_set.contains(&frame) {
            if let Some(prev) = windows.last_mut() {
                prev.2 = prev.2.min(frame - 1);
            }
            actor = None;
            in_tail = false;
            continue;
        }
        if tails.contains(&frame) {
            if let Some(prev) = windows.last_mut() {
                prev.2 = prev.2.min(frame - 1);
            }
            actor = None;
            in_tail = true;
        }
        if in_tail {
            continue;
        }
        let current_raw = log.num(frame, "battle_actor")?;
        if !(1..=9).contains(&current_raw) {
            continue;
        }
        let current = current_raw as u16;
        if actor == Some(current) {
            continue;
        }
        let command = action_command(log, current, frame)?;
        let prefix = PARTY_IDS
            .iter()
            .find_map(|&(name, id)| (id == current).then_some(name));
        let eligible = match prefix {
            Some(name) => {
                let status_col = format!("{name}_status");
                log.has(&status_col) && (log.num(frame, &status_col)? & 0xEE == 0)
            }
            None => false,
        };
        let is_no_rng_cmd = command
            .as_ref()
            .and_then(|cmd| cmd.command)
            .is_some_and(|name| matches!(name, "defend" | "technique" | "skill" | "item"));
        let no_roll = eligible
            && is_no_rng_cmd
            && log.has("battle_routine_2")
            && log.num(frame, "battle_routine_2")? == 0
            && (log.changed(frame, "current_command") || log.changed(frame, "battle_actor"));
        if roll_set.contains(&frame) || no_roll {
            if let Some(prev) = windows.last_mut() {
                prev.2 = prev.2.min(frame - 1);
            }
            windows.push((current, frame, last));
            actor = Some(current);
        }
    }
    Ok(windows)
}

/// The one-based fighter ids of the enemies the log shows at `frame`.
pub fn enemy_slots(log: &Log, frame: i64) -> Result<Vec<u16>, FixtureError> {
    let mut slots = Vec::new();
    for slot in 1..=4u16 {
        let hp = log.num(frame, &format!("e{slot}_hp"))?;
        let max_hp = log.num(frame, &format!("e{slot}_maxhp"))?;
        if max_hp != 0 && 0 < hp && hp <= max_hp {
            slots.push(slot + 5);
        }
    }
    Ok(slots)
}

/// The frame the whole formation was written into RAM.
pub fn enemies_loaded(log: &Log, first: i64, last: i64) -> Result<i64, FixtureError> {
    let mut seen: Option<(i64, i64, usize)> = None;
    for frame in first..=last {
        if !log.contains_frame(frame) {
            continue;
        }
        let count = log.num(frame, "enemy_count")?;
        if count <= 0 {
            continue;
        }
        let slots = enemy_slots(log, frame)?;
        if slots.is_empty() {
            continue;
        }
        if seen.is_none_or(|(_, _, prev_len)| slots.len() > prev_len) {
            seen = Some((frame, count, slots.len()));
        }
        if slots.len() as i64 == count {
            return Ok(frame);
        }
    }
    if let Some((frame, count, occupied)) = seen {
        return Err(FixtureError(format!(
            "the formation never loads whole between {first} and {last}: \
             enemy_count reads {count} from f{frame} but no frame holds more \
             than {occupied} intact record(s)"
        )));
    }
    Err(FixtureError(format!(
        "no formation is loaded between {first} and {last}"
    )))
}

fn default_hp_columns() -> BTreeMap<u16, &'static str> {
    HP_COLUMNS.iter().copied().collect()
}

/// The frame the last of `slots` reads zero or less, else `None`.
pub fn wiped_out(
    log: &Log,
    slots: &[u16],
    first: i64,
    last: i64,
    columns: Option<&BTreeMap<u16, &'static str>>,
) -> Result<Option<i64>, FixtureError> {
    let owned_default;
    let cols = match columns {
        Some(c) => c,
        None => {
            owned_default = default_hp_columns();
            &owned_default
        }
    };
    for frame in first..=last {
        if !log.contains_frame(frame) {
            continue;
        }
        let mut all_down = true;
        for slot in slots {
            let col = cols
                .get(slot)
                .ok_or_else(|| FixtureError(format!("unknown fighter slot {slot}")))?;
            if log.signed(frame, col)? > 0 {
                all_down = false;
                break;
            }
        }
        if all_down {
            return Ok(Some(frame));
        }
    }
    Ok(None)
}

/// The primary victory routine (`BattleRoutines $18 -> loc_67AE`).
pub fn victory_declared(log: &Log, frame: i64) -> Result<bool, FixtureError> {
    Ok(log.has("battle_routine") && log.num(frame, "battle_routine")? == 0x18)
}

/// The frame the battle's outcome was decided, else `None`.
pub fn decided_frame(
    log: &Log,
    enemy_ids: &[u16],
    party_ids: &[u16],
    first: i64,
    last: i64,
    columns: Option<&BTreeMap<u16, &'static str>>,
) -> Result<Option<i64>, FixtureError> {
    let mut seen: Vec<i64> = Vec::new();
    if !enemy_ids.is_empty()
        && let Some(frame) = wiped_out(log, enemy_ids, first, last, columns)?
    {
        seen.push(frame);
    }
    if !party_ids.is_empty()
        && let Some(frame) = wiped_out(log, party_ids, first, last, columns)?
    {
        seen.push(frame);
    }
    for frame in first..=last {
        if log.contains_frame(frame) && victory_declared(log, frame)? {
            seen.push(frame);
            break;
        }
    }
    Ok(seen.into_iter().min())
}
