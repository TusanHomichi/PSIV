//! The draw: the frame the formation is rolled, and the patch list that forces it.
//!
//! Direct port of `oracle/force/draw.py`.

use super::errors::ForceError;
use super::pack::FieldLayout;
use super::runs::by_frame;
use super::selectors::Selector;
use crate::checks::Row;

/// The roll is masked to five bits (`andi.w #$1F`), so groups hold 32 entries.
pub const GROUP_ENTRIES: i64 = 32;

/// Measured first `UpdateRNGSeed2` call of a battle (`ps4.asm:86097`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draw {
    pub frame: i64,
    pub hv: u16,
    pub frame_count: i64,
    pub seed_before: u32,
    pub roll: u16,
    pub index: i64,
    /// `(hv + frame_count) & 31`.
    pub k: i64,
    pub rows_in_frame: usize,
}

impl Draw {
    /// The frame immediately before the formation draw.
    #[must_use]
    pub const fn frame_before(&self) -> i64 {
        self.frame - 1
    }

    /// The `RNG_Seed` high word that puts the draw on `index` (`(K - index) & 31`).
    #[must_use]
    pub const fn seed_for(&self, index: i64) -> i64 {
        (self.k - index) & (GROUP_ENTRIES - 1)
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

fn parse_hex_u32(row: &Row, col: &str) -> Result<u32, ForceError> {
    let raw = row
        .get(col)
        .ok_or_else(|| ForceError(format!("missing column {col:?}")))?;
    let trimmed = raw.trim();
    let digits = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u32::from_str_radix(digits, 16)
        .map_err(|err| ForceError(format!("invalid hex {col} value {raw:?}: {err}")))
}

/// The draw = the first `UpdateRNGSeed2` call at or after `not_before`.
pub fn find_draw(
    trace_rows: &[Row],
    log_rows: &[Row],
    not_before: i64,
) -> Result<Draw, ForceError> {
    let mut calls = Vec::new();
    for row in trace_rows {
        if parse_dec(row, "frame")? >= not_before {
            calls.push(row);
        }
    }
    let Some(&row) = calls.first() else {
        return Err(ForceError(
            "the probe's trace holds no UpdateRNGSeed2 call at or after the \
             battle's first frame: the battle never drew a formation"
                .to_owned(),
        ));
    };
    let frame = parse_dec(row, "frame")?;
    let indexed = by_frame(log_rows)?;
    if !indexed.contains_key(&(frame - 1)) {
        return Err(ForceError(format!(
            "the probe log has no frame {}",
            frame - 1
        )));
    }
    let hv = parse_hex_u32(row, "hv")? as u16;
    let count = parse_dec(row, "frame_count")?;
    let roll = parse_hex_u32(row, "roll")? as u16;
    let seed_before = parse_hex_u32(row, "seed_before")?;
    let mut rows_in_frame = 0usize;
    for r in &calls {
        if parse_dec(r, "frame")? == frame {
            rows_in_frame += 1;
        }
    }
    Ok(Draw {
        frame,
        hv,
        frame_count: count,
        seed_before,
        roll,
        index: i64::from(roll) & (GROUP_ENTRIES - 1),
        k: (i64::from(hv) + count) & (GROUP_ENTRIES - 1),
        rows_in_frame,
    })
}

/// The `--ram-patch` list: selector cells, optional seed word, then restores.
pub fn patch_specs(
    selector: &Selector,
    battle_first: i64,
    cells_before: &std::collections::BTreeMap<String, i64>,
    layout: &FieldLayout,
    draw: Option<&Draw>,
    index: Option<i64>,
) -> Result<Vec<String>, ForceError> {
    let spec = |frame: i64, name: &str, value: i64| -> Result<String, ForceError> {
        let field = layout.get(name).ok_or_else(|| {
            ForceError(format!(
                "oracle/ram_map.json has no field {name}: the selector needs it"
            ))
        })?;
        let size = field.size;
        if value < 0 || (size < 8 && value >= (1_i64 << (size * 8))) {
            return Err(ForceError(format!(
                "{name} = {value} does not fit {size} byte(s)"
            )));
        }
        let width = (size * 2) as usize;
        Ok(format!("{frame}:{}:{value:0width$X}", field.addr))
    };

    let mut specs = Vec::new();
    for (name, value) in &selector.cells {
        specs.push(spec(battle_first + 1, name, *value)?);
    }
    if let (Some(draw), Some(index)) = (draw, index) {
        specs.push(spec(draw.frame_before(), "rng_hi", draw.seed_for(index))?);
        for name in &selector.restore {
            let value = cells_before.get(name).copied().ok_or_else(|| {
                ForceError(format!(
                    "scout cache missing cell {name} required for restore"
                ))
            })?;
            specs.push(spec(draw.frame + 1, name, value)?);
        }
    }
    Ok(specs)
}
