//! Reading a capture: what the log says the battle did.
//!
//! Direct port of `oracle/force/capture.py`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::errors::ForceError;
use super::pack::{EnemySlotSummary, FieldLayout, Pack, to_fixture_map};
use super::runs::{Run, battle_window, by_frame, hp_of, read_rows, sha256};
use crate::checks::Row;
use crate::fixture::{Log, RamMap, RamMapField, enemies_loaded, round_frames, victory_declared};

/// One party member's HP recorded at battle end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartyHp {
    pub who: String,
    pub hp: i64,
}

/// Experience and meseta paid out by the battle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rewards {
    pub experience: i64,
    pub meseta: i64,
}

/// Summary of one completed oracle battle run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capture {
    pub window: (i64, i64),
    pub outcome: String,
    pub enemies: Vec<EnemySlotSummary>,
    pub party: Vec<PartyHp>,
    pub vehicle_hp: i64,
    pub abilities: BTreeMap<String, i64>,
    pub rewards: Rewards,
    pub log_path: PathBuf,
    pub trace_path: PathBuf,
    pub log_sha256: String,
    pub trace_sha256: String,
    pub start_frame: i64,
    pub round_frames: Vec<i64>,
    pub cut_frame: Option<i64>,
    pub rounds_captured: Option<usize>,
}

impl Capture {
    /// Number of round boundaries recorded after `battle_shape`.
    #[must_use]
    pub fn rounds(&self) -> usize {
        self.round_frames.len()
    }

    /// Whether the capture was stopped by `--max-rounds`.
    #[must_use]
    pub const fn truncated(&self) -> bool {
        self.cut_frame.is_some()
    }
}

fn parse_dec(row: &Row, col: &str) -> Result<i64, ForceError> {
    let raw = row
        .get(col)
        .ok_or_else(|| ForceError(format!("missing column {col:?}")))?;
    raw.trim()
        .parse::<i64>()
        .map_err(|err| ForceError(format!("invalid integer {col} value {raw:?}: {err}")))
}

/// Enemy slots observed at `frame`, as `(slot, id, maxhp)`.
pub fn enemies_at(rows: &[Row], frame: i64) -> Result<Vec<EnemySlotSummary>, ForceError> {
    let indexed = by_frame(rows)?;
    let Some(&row) = indexed.get(&frame) else {
        return Err(ForceError(format!("the log has no frame {frame}")));
    };
    let count = parse_dec(row, "enemy_count")?;
    let mut out = Vec::new();
    for slot in 1..=4_i64 {
        if slot <= count {
            out.push(EnemySlotSummary {
                slot,
                id: parse_dec(row, &format!("e{slot}_id"))?,
                maxhp: parse_dec(row, &format!("e{slot}_maxhp"))?,
            });
        }
    }
    Ok(out)
}

/// Enemy slots observed at the end of `window`, using the peak `enemy_count`.
pub fn enemy_slots(rows: &[Row], window: (i64, i64)) -> Result<Vec<EnemySlotSummary>, ForceError> {
    let (first, last) = window;
    let mut count = 0_i64;
    for row in rows {
        let frame = parse_dec(row, "frame")?;
        if (first..=last).contains(&frame) {
            count = count.max(parse_dec(row, "enemy_count")?);
        }
    }
    let indexed = by_frame(rows)?;
    let Some(&end) = indexed.get(&last) else {
        return Err(ForceError(format!("the log has no frame {last}")));
    };
    let mut out = Vec::new();
    for slot in 1..=4_i64 {
        if slot <= count {
            out.push(EnemySlotSummary {
                slot,
                id: parse_dec(end, &format!("e{slot}_id"))?,
                maxhp: parse_dec(end, &format!("e{slot}_maxhp"))?,
            });
        }
    }
    Ok(out)
}

/// Observed party HP column aliases present in `row`.
#[must_use]
pub fn party_names(row: &Row) -> Vec<&'static str> {
    ["chaz", "alys", "hahn", "party4", "party5"]
        .into_iter()
        .filter(|name| row.contains_key(&format!("{name}_hp")))
        .collect()
}

/// Classify what the log says the battle did: `victory`, `defeat`, `withdrawal`, or `unfinished`.
pub fn classify(rows: &[Row], window: (i64, i64), vehicle: bool) -> Result<String, ForceError> {
    let Some(last_row) = rows.last() else {
        return Err(ForceError("log has no rows".to_owned()));
    };
    if window.1 >= parse_dec(last_row, "frame")? {
        return Ok("unfinished".to_owned());
    }
    let indexed = by_frame(rows)?;
    let Some(&end) = indexed.get(&window.1) else {
        return Err(ForceError(format!("the log has no frame {}", window.1)));
    };
    let slots = enemy_slots(rows, window)?;
    if !slots.is_empty() {
        let mut all_down = true;
        for entry in &slots {
            if hp_of(end, &format!("e{}_hp", entry.slot))? > 0 {
                all_down = false;
                break;
            }
        }
        if all_down {
            return Ok("victory".to_owned());
        }
    }
    let mut routine_map = RamMap::new();
    routine_map.insert(
        "battle_routine".to_owned(),
        RamMapField {
            name: "battle_routine".to_owned(),
            hex: true,
        },
    );
    let log = Log::new(rows.to_vec(), routine_map)?;
    for row in rows {
        let frame = parse_dec(row, "frame")?;
        if (window.0..=window.1).contains(&frame) && victory_declared(&log, frame)? {
            return Ok("victory".to_owned());
        }
    }
    if vehicle && hp_of(end, "vehicle_fighter_hp")? <= 0 {
        return Ok("defeat".to_owned());
    }
    let names = party_names(end);
    let mut all_party_down = true;
    for who in names {
        if hp_of(end, &format!("{who}_hp"))? > 0 {
            all_party_down = false;
            break;
        }
    }
    if all_party_down {
        return Ok("defeat".to_owned());
    }
    Ok("withdrawal".to_owned())
}

/// `{"eN=0xID": first_frame}`: nonzero enemy ability ids from `from_frame` onward.
pub fn ability_uses(
    rows: &[Row],
    window: (i64, i64),
    from_frame: i64,
) -> Result<BTreeMap<String, i64>, ForceError> {
    let start = window.0.max(from_frame);
    let mut seen = BTreeMap::new();
    for row in rows {
        let frame = parse_dec(row, "frame")?;
        if frame < start || frame > window.1 {
            continue;
        }
        for slot in 1..=4_i64 {
            let col = format!("e{slot}_ability");
            let raw = row.get(&col).map(String::as_str).unwrap_or("0").trim();
            let digits = raw
                .strip_prefix("0x")
                .or_else(|| raw.strip_prefix("0X"))
                .unwrap_or(raw);
            let value = u32::from_str_radix(digits, 16)
                .map_err(|err| ForceError(format!("invalid hex {col} value {raw:?}: {err}")))?;
            if value != 0 {
                seen.entry(format!("e{slot}=0x{value:02X}"))
                    .or_insert(frame);
            }
        }
    }
    Ok(seen)
}

/// Read a completed run's log into a [`Capture`].
pub fn read_capture(
    run: &Run,
    draw_frame: i64,
    vehicle: bool,
    rows: Option<&[Row]>,
) -> Result<Capture, ForceError> {
    let owned_rows;
    let rows = match rows {
        Some(r) => r,
        None => {
            owned_rows = read_rows(&run.log)?;
            &owned_rows
        }
    };
    let Some(window) = battle_window(rows) else {
        let parent = run
            .log
            .parent()
            .map_or_else(String::new, |p| p.display().to_string());
        return Err(ForceError(format!(
            "the run in {parent} holds no battle: game mode $10/$14 never appears"
        )));
    };
    let indexed = by_frame(rows)?;
    let Some(&end) = indexed.get(&window.1) else {
        return Err(ForceError(format!("the log has no frame {}", window.1)));
    };
    let party = party_names(end)
        .into_iter()
        .map(|who| {
            Ok(PartyHp {
                who: who.to_owned(),
                hp: hp_of(end, &format!("{who}_hp"))?,
            })
        })
        .collect::<Result<Vec<_>, ForceError>>()?;
    let vehicle_hp = if end.contains_key("vehicle_fighter_hp") {
        hp_of(end, "vehicle_fighter_hp")?
    } else {
        0
    };
    Ok(Capture {
        window,
        outcome: classify(rows, window, vehicle)?,
        enemies: enemy_slots(rows, window)?,
        party,
        vehicle_hp,
        abilities: ability_uses(rows, window, draw_frame + 1)?,
        rewards: Rewards {
            experience: parse_dec(end, "battle_exp_total")?,
            meseta: parse_dec(end, "battle_meseta_total")?,
        },
        log_path: run.log.clone(),
        trace_path: run.trace.clone(),
        log_sha256: sha256(&run.log)?,
        trace_sha256: sha256(&run.trace)?,
        start_frame: 0,
        round_frames: Vec::new(),
        cut_frame: None,
        rounds_captured: None,
    })
}

/// Populate `start_frame`, `round_frames`, and seated `enemies` from the log.
pub fn battle_shape(
    capture: &mut Capture,
    rows: &[Row],
    layout: &FieldLayout,
) -> Result<(), ForceError> {
    let log = Log::new(rows.to_vec(), to_fixture_map(layout))?;
    let (first, last) = capture.window;
    capture.start_frame = enemies_loaded(&log, first, last)?;
    capture.round_frames = round_frames(&log, capture.start_frame, last);
    capture.enemies = enemies_at(rows, capture.start_frame)?;
    Ok(())
}

/// Apply `--max-rounds`: stop one frame before round `N+1` opens.
pub fn cap_rounds(capture: &mut Capture, max_rounds: i64) -> Result<(), ForceError> {
    if max_rounds <= 0 {
        return Ok(());
    }
    let cap = max_rounds as usize;
    if capture.round_frames.len() > cap {
        capture.cut_frame = Some(capture.round_frames[cap] - 1);
        capture.rounds_captured = Some(cap);
        capture.outcome = "truncated".to_owned();
        return Ok(());
    }
    if capture.outcome == "unfinished" {
        return Err(ForceError(format!(
            "the capture's log holds {} round(s) and the battle is still running: \
             --max-rounds {max_rounds} cannot be placed against a boundary the tape \
             never reaches (re-run with more --repeats)",
            capture.round_frames.len()
        )));
    }
    Ok(())
}

/// Whether the capture built exactly the pack's record for `formation`.
#[must_use]
pub fn matches(capture: &Capture, pack: &Pack, formation: i64) -> bool {
    capture.enemies == pack.enemies_of(formation)
}
