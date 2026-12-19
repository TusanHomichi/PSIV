//! End-of-round state observed independently of transient hit/damage scratch.
//!
//! Direct port of `oracle/fixture/state.py`.

use std::collections::BTreeSet;

use serde::Serialize;

use super::errors::FixtureError;
use super::logs::Log;
use super::observations::{HP_COLUMNS, PARTY_IDS, victory_declared};

/// One fighter's stat cells captured at the end of a round.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RoundStateEntry {
    pub id: u16,
    pub hp: i64,
    pub status: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tp: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enemy_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mental_defence: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub str_bat: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub men_bat: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agi_bat: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dex_bat: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub atk_bat: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dfs_bat: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mdfs_bat: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elements: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadows: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uses: Option<Vec<i64>>,
}

/// Observe completed combat before the separate victory reward sequence.
pub fn round_end_frame(log: &Log, first: i64, last: i64) -> Result<i64, FixtureError> {
    for frame in first..=last {
        if log.contains_frame(frame) && victory_declared(log, frame)? {
            return Ok(frame);
        }
    }
    Ok(last)
}

fn hp_column_for(fighter: u16) -> Result<&'static str, FixtureError> {
    HP_COLUMNS
        .iter()
        .find_map(|&(id, col)| (id == fighter).then_some(col))
        .ok_or_else(|| FixtureError(format!("unknown fighter id {fighter}")))
}

fn party_prefix(fighter: u16) -> Option<&'static str> {
    PARTY_IDS
        .iter()
        .find_map(|&(prefix, id)| (id == fighter).then_some(prefix))
}

fn read_array(
    log: &Log,
    frame: i64,
    prefix: &str,
    col_name: &str,
    count: usize,
) -> Result<Vec<i64>, FixtureError> {
    let mut values = Vec::with_capacity(count);
    for i in 0..count {
        values.push(log.num(frame, &format!("{prefix}_player_{col_name}_{i}"))?);
    }
    Ok(values)
}

/// Each fighter's stat cells at `frame`.
///
/// An enemy slot whose `Obj_Fighters` word (`menu_object_N`) reads zero holds
/// no fighter and is omitted.
pub fn round_state(
    log: &Log,
    frame: i64,
    occupied: &BTreeSet<u16>,
) -> Result<Option<Vec<RoundStateEntry>>, FixtureError> {
    if !log.has("menu_party_0") {
        return Ok(None);
    }
    let mut values = Vec::new();
    for &fighter in occupied {
        let obj_col = format!("menu_object_{fighter}");
        if fighter > 5 && log.has(&obj_col) && log.num(frame, &obj_col)? == 0 {
            continue;
        }
        let enemy_prefix = format!("e{}", fighter.saturating_sub(5));
        let prefix = if fighter <= 5 {
            party_prefix(fighter)
                .ok_or_else(|| FixtureError(format!("unknown party slot {fighter}")))?
        } else {
            enemy_prefix.as_str()
        };
        let hp = log.signed(frame, hp_column_for(fighter)?)?.max(0);
        let status = log.num(frame, &format!("{prefix}_status"))? & 0x7F;
        let mut entry = RoundStateEntry {
            id: fighter,
            hp,
            status,
            tp: None,
            enemy_id: None,
            mental_defence: None,
            str_bat: None,
            men_bat: None,
            agi_bat: None,
            dex_bat: None,
            atk_bat: None,
            dfs_bat: None,
            mdfs_bat: None,
            elements: None,
            shadows: None,
            uses: None,
        };
        if fighter <= 5 {
            entry.tp = Some(log.num(frame, &format!("{prefix}_tp"))?);
            if log.has(&format!("{prefix}_player_atk_bat")) {
                entry.str_bat = Some(log.num(frame, &format!("{prefix}_player_str_bat"))?);
                entry.men_bat = Some(log.num(frame, &format!("{prefix}_player_men_bat"))?);
                entry.dex_bat = Some(log.num(frame, &format!("{prefix}_player_dex_bat"))?);
                entry.atk_bat = Some(log.num(frame, &format!("{prefix}_player_atk_bat"))?);
                entry.dfs_bat = Some(log.num(frame, &format!("{prefix}_player_dfs_bat"))?);
                entry.mdfs_bat = Some(log.num(frame, &format!("{prefix}_player_mdfs_bat"))?);
                entry.agi_bat = Some(log.num(frame, &format!("{prefix}_agi_bat"))?);
                entry.elements = Some(read_array(log, frame, prefix, "element", 14)?);
                entry.shadows = Some(read_array(log, frame, prefix, "shadow", 14)?);
                entry.uses = Some(read_array(log, frame, prefix, "use", 8)?);
            }
        } else {
            entry.enemy_id = Some(log.num(frame, &format!("{prefix}_id"))?);
            entry.mental_defence = Some(log.num(frame, &format!("{prefix}_mdfs_bat"))?);
            if log.has(&format!("{prefix}_atk_bat")) {
                entry.str_bat = Some(log.num(frame, &format!("{prefix}_str_bat"))?);
                entry.men_bat = Some(log.num(frame, &format!("{prefix}_men_bat"))?);
                entry.agi_bat = Some(log.num(frame, &format!("{prefix}_agi_bat"))?);
                entry.dex_bat = Some(log.num(frame, &format!("{prefix}_dex_bat"))?);
                entry.atk_bat = Some(log.num(frame, &format!("{prefix}_atk_bat"))?);
                entry.dfs_bat = Some(log.num(frame, &format!("{prefix}_dfs_bat"))?);
            }
        }
        values.push(entry);
    }
    Ok(Some(values))
}
