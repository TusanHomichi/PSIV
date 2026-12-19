//! The durable party patch: a capture every formation can be fought through.
//!
//! Direct port of `oracle/force/durable.py`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::errors::ForceError;
use super::pack::{FieldLayout, patch_spec};
use crate::fixture::Log;

/// Value patched into each living fighter's current and maximum HP cells.
pub const DURABLE_HP: i64 = 999;

/// Party members the log names, with fighter id each fights from.
pub const MEMBERS: &[(&str, u16)] = &[("alys", 1), ("chaz", 2), ("hahn", 3)];

/// A vehicle battle's party side (`Vehicle_Stats` HP cells, `ps4.asm:11294-11295`).
pub const VEHICLE_CELLS: &[&str] = &["vehicle_fighter_hp", "vehicle_fighter_max_hp"];

/// Report payload for a durable patch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DurableReport {
    pub hp: i64,
    pub frame: i64,
    pub cells: Vec<String>,
    pub skipped: Vec<String>,
    pub frames: Vec<i64>,
}

/// The patch a capture asked for, and the cells it was written to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Durable {
    pub hp: i64,
    pub frame: i64,
    pub cells: Vec<String>,
    pub skipped: Vec<String>,
    pub first_frame: Option<i64>,
}

impl Durable {
    /// The frames the cells are written on, `frame` last.
    #[must_use]
    pub fn frames(&self) -> Vec<i64> {
        let first = self
            .first_frame
            .map_or(self.frame, |first| first.min(self.frame));
        (first..=self.frame).collect()
    }

    /// The `--ram-patch` list: both HP cells of every living fighter.
    pub fn specs(&self, layout: &FieldLayout) -> Result<Vec<String>, ForceError> {
        let mut out = Vec::new();
        for frame in self.frames() {
            for cell in &self.cells {
                out.push(patch_spec(frame, layout, cell, self.hp)?);
            }
        }
        Ok(out)
    }

    /// Serializable report view.
    #[must_use]
    pub fn report(&self) -> DurableReport {
        DurableReport {
            hp: self.hp,
            frame: self.frame,
            cells: self.cells.clone(),
            skipped: self.skipped.clone(),
            frames: self.frames(),
        }
    }
}

/// Initial estimate of the forced formation's start-state frame.
#[must_use]
pub const fn forced_start_frame(
    probe_start: i64,
    probe_enemies: usize,
    forced_enemies: usize,
) -> i64 {
    probe_start - (probe_enemies as i64 - 1) + (forced_enemies as i64 - 1)
}

/// Move only HP patches to the forced preview's measured start frame.
pub fn align_to_capture(
    durable: &mut Durable,
    specs: &[String],
    layout: &FieldLayout,
    observed_start: i64,
) -> Result<Vec<String>, ForceError> {
    let old: BTreeSet<String> = durable.specs(layout)?.into_iter().collect();
    let spec_set: BTreeSet<&str> = specs.iter().map(String::as_str).collect();
    if !old.iter().all(|s| spec_set.contains(s.as_str())) {
        return Err(ForceError(
            "the durable patch list does not contain every planned HP cell".to_owned(),
        ));
    }
    durable.frame = observed_start;
    let mut out: Vec<String> = specs
        .iter()
        .filter(|s| !old.contains(s.as_str()))
        .cloned()
        .collect();
    out.extend(durable.specs(layout)?);
    Ok(out)
}

/// Plan the durable patch from the probe's RAM log at `start_frame`.
pub fn plan_patch(
    log: &Log,
    layout: &FieldLayout,
    start_frame: i64,
    vehicle: i64,
    hp: i64,
    first_frame: Option<i64>,
) -> Result<Durable, ForceError> {
    let is_vehicle = vehicle != 0;
    if is_vehicle {
        for &name in VEHICLE_CELLS {
            if !layout.contains_key(name) {
                return Err(ForceError(format!(
                    "oracle/ram_map.json has no field {name}: --durable needs it"
                )));
            }
        }
    } else {
        for &(name, _) in MEMBERS {
            let cell = format!("{name}_hp");
            if !layout.contains_key(&cell) {
                return Err(ForceError(format!(
                    "oracle/ram_map.json has no field {cell}: --durable needs it"
                )));
            }
        }
    }
    let mut cells = Vec::new();
    let mut skipped = Vec::new();
    if is_vehicle {
        if log.signed(start_frame, VEHICLE_CELLS[0])? > 0 {
            cells.extend(VEHICLE_CELLS.iter().map(|&s| s.to_owned()));
        } else {
            skipped.push("vehicle".to_owned());
        }
    } else {
        for &(name, _) in MEMBERS {
            if log.signed(start_frame, &format!("{name}_hp"))? > 0 {
                cells.push(format!("{name}_hp"));
                cells.push(format!("{name}_maxhp"));
            } else {
                skipped.push(name.to_owned());
            }
        }
    }
    Ok(Durable {
        hp,
        frame: start_frame,
        cells,
        skipped,
        first_frame,
    })
}

/// Refuse a capture whose start state is not the patched one.
pub fn verify(durable: &Durable, log: &Log, frame: i64) -> Result<(), ForceError> {
    for cell in &durable.cells {
        let value = log.num(frame, cell)?;
        if value != durable.hp {
            return Err(ForceError(format!(
                "--durable wrote {} to {cell} at f{}, but the capture reads {value} at f{frame}, \
                 the frame its start state is taken from: something between the two wrote the \
                 cell back",
                durable.hp, durable.frame
            )));
        }
    }
    Ok(())
}
