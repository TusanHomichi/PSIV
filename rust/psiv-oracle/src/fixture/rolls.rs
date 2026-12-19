//! The cartridge's rolls: how one is derived, and how the trace is checked.
//!
//! Direct port of `oracle/fixture/rolls.py`.

use serde::Serialize;

use super::errors::FixtureError;
use crate::checks::Row;

/// 16-bit mask matching `(RNG_Seed).w` arithmetic.
pub const M16: u32 = 0xFFFF;

/// `Battle_CalculateDamage`'s loop bound, and therefore the length of every
/// damage run in the trace (`moveq #$F, d7` + `dbf`).
pub const DAMAGE_RUN: usize = 16;

/// `Fighters_Hit_Flags`'s "not targeted or missed" byte.
pub const HIT_NOT_TARGETED: &str = "FF";

/// Summary counts proving every trace row's `roll` column matches the
/// cartridge's high-word derivation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RollColumnReport {
    pub agrees: usize,
    pub subtracts_low_word: usize,
    pub neither: usize,
}

fn parse_u32_hex(row: &Row, col: &str) -> Result<u32, FixtureError> {
    let raw = row
        .get(col)
        .ok_or_else(|| FixtureError(format!("trace row missing column {col:?}")))?;
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u32::from_str_radix(hex, 16)
        .map_err(|_| FixtureError(format!("invalid hex value {raw:?} in trace column {col:?}")))
}

fn parse_i64_dec(row: &Row, col: &str) -> Result<i64, FixtureError> {
    let raw = row
        .get(col)
        .ok_or_else(|| FixtureError(format!("trace row missing column {col:?}")))?;
    raw.trim().parse::<i64>().map_err(|_| {
        FixtureError(format!(
            "invalid decimal value {raw:?} in trace column {col:?}"
        ))
    })
}

/// The cartridge's roll: `sub.w (RNG_Seed).w, d0` reads `$FFFFEF0C` (high word).
pub fn roll_high_word(row: &Row) -> Result<u16, FixtureError> {
    let seed = parse_u32_hex(row, "seed_before")?;
    let hv = parse_u32_hex(row, "hv")?;
    let frame_count = parse_i64_dec(row, "frame_count")?;
    let val = (i64::from(hv) + frame_count - i64::from((seed >> 16) & M16)) & i64::from(M16);
    Ok(val as u16)
}

/// The low-half subtraction `oracle/host/rng_trace.c` wrote before it was fixed.
pub fn roll_low_word(row: &Row) -> Result<u16, FixtureError> {
    let seed = parse_u32_hex(row, "seed_before")?;
    let hv = parse_u32_hex(row, "hv")?;
    let frame_count = parse_i64_dec(row, "frame_count")?;
    let val = (i64::from(hv) + frame_count - i64::from(seed & M16)) & i64::from(M16);
    Ok(val as u16)
}

/// Check every trace row's `roll` column against [`roll_high_word`].
pub fn roll_column_report(rows: &[Row]) -> Result<RollColumnReport, FixtureError> {
    let mut report = RollColumnReport {
        agrees: 0,
        subtracts_low_word: 0,
        neither: 0,
    };
    for row in rows {
        let logged = parse_u32_hex(row, "roll")?;
        let high = roll_high_word(row)?;
        if logged == u32::from(high) {
            report.agrees += 1;
            continue;
        }
        let low = roll_low_word(row)?;
        let convention = if logged == u32::from(low) {
            format!(
                "the low-half subtraction (hv + frame_count - seed_low) & $FFFF = {low:04X}, \
                 which oracle/host/rng_trace.c wrote before it was fixed"
            )
        } else {
            "neither the cartridge's roll nor the low-half subtraction".to_owned()
        };
        let frame = row.get("frame").map_or("?", String::as_str);
        let call = row.get("call_index_in_frame").map_or("?", String::as_str);
        return Err(FixtureError(format!(
            "trace f{frame} call {call}: the roll column reads {logged:04X}, {convention}; \
             the cartridge's roll is (hv + frame_count - seed_high) & $FFFF = {high:04X}"
        )));
    }
    Ok(report)
}

/// `[(frame, roll)]` for the trace rows inside `[first, last]`.
pub fn rolls_in_window(
    rows: &[Row],
    first: i64,
    last: i64,
) -> Result<Vec<(i64, u16)>, FixtureError> {
    let mut out = Vec::new();
    for row in rows {
        let frame = parse_i64_dec(row, "frame")?;
        if (first..=last).contains(&frame) {
            out.push((frame, roll_high_word(row)?));
        }
    }
    Ok(out)
}

/// `[(frame, [roll, ...])]` in frame order, frames ascending and unique.
#[must_use]
pub fn group_by_frame(rolls: &[(i64, u16)]) -> Vec<(i64, Vec<u16>)> {
    let mut out: Vec<(i64, Vec<u16>)> = Vec::new();
    for &(frame, roll) in rolls {
        if let Some(last) = out.last_mut()
            && last.0 == frame
        {
            last.1.push(roll);
        } else {
            out.push((frame, vec![roll]));
        }
    }
    out
}
