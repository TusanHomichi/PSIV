//! Pre-side-effect environment and schedule validation for scheduled
//! live-planes captures over [`crate::isolation::PathBoundary`].

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use psiv_frame::harness::{LaunchSelectors, RequestedSaveSlot, ShotSchedule};

#[cfg(test)]
pub(super) use crate::isolation::write_new_file;
use crate::isolation::{
    FreshFileTarget, MountedPack, PathBoundary, paths_overlap, read_regular_non_symlink_string,
};

use super::seed::{CaptureSeed, SOURCE_ENV};
use super::{CapturePlan, PlannedCaptureEntry};

const SETTINGS_ENV: &str = "PSIV_SETTINGS";
const RUNTIME_PACK_ENV: &str = "PSIV_RUNTIME_PACK";
const SAVE_DIR_ENV: &str = "PSIV_SAVE_DIR";
const SCHEDULE_ENV: &str = "PSIV_DEBUG_SHOT_SCHEDULE";

pub(super) struct CaptureInputs {
    pub boundary: PathBoundary,
    pub receipt_target: FreshFileTarget,
    pub save_dir: PathBuf,
    pub selectors: LaunchSelectors,
    pub seed: Option<CaptureSeed>,
}

pub(super) fn prepare_inputs<F>(
    receipt_path: &Path,
    mut env_lookup: F,
) -> Result<CaptureInputs, String>
where
    F: FnMut(&str) -> Option<OsString>,
{
    if env_lookup(SETTINGS_ENV).is_some() {
        return Err(format!(
            "{SETTINGS_ENV} must be absent for neutral captures"
        ));
    }

    let raw_pack = require_non_empty_env(&mut env_lookup, RUNTIME_PACK_ENV)?;
    let raw_save_dir = require_non_empty_env(&mut env_lookup, SAVE_DIR_ENV)?;
    let selectors = LaunchSelectors::from_lookup(&mut env_lookup, std::iter::empty());

    if let Err(conflict) = selectors.input_probe() {
        return Err(format!("input probe refused: {conflict}"));
    }
    if selectors.event_frame().is_none() {
        return Err("PSIV_DEBUG_EVENT_FRAME must be a decimal tick of at least 30".into());
    }
    if let RequestedSaveSlot::Invalid(raw) = selectors.requested_save_slot() {
        return Err(format!(
            "PSIV_LOAD_SLOT must be a visible slot number 1, 2, or 3, got {raw:?}"
        ));
    }

    let pack = MountedPack::open(Path::new(&raw_pack), RUNTIME_PACK_ENV)?;
    let (boundary, receipt_target) = PathBoundary::open_strict_for_fresh_file(
        pack,
        receipt_path,
        "--receipt path",
        "receipt parent directory",
        RUNTIME_PACK_ENV,
    )?;

    let save_dir =
        boundary.validate_private_empty_child_dir(Path::new(&raw_save_dir), SAVE_DIR_ENV)?;
    if save_dir == receipt_target.path() {
        return Err(format!(
            "{SAVE_DIR_ENV} {} collides with --receipt",
            save_dir.display()
        ));
    }

    let source = env_lookup(SOURCE_ENV).map(PathBuf::from);
    let seed = CaptureSeed::prepare(&selectors, source.as_deref(), &boundary, &save_dir)?;
    Ok(CaptureInputs {
        seed,
        boundary,
        receipt_target,
        save_dir,
        selectors,
    })
}

pub(super) fn prepare_plan<F>(receipt_path: &Path, env_lookup: F) -> Result<CapturePlan, String>
where
    F: FnMut(&str) -> Option<OsString>,
{
    let CaptureInputs {
        seed,
        boundary,
        receipt_target,
        save_dir,
        selectors,
    } = prepare_inputs(receipt_path, env_lookup)?;
    let raw_schedule = selectors
        .shot_schedule_path()
        .ok_or_else(|| format!("{SCHEDULE_ENV} is required"))?;
    let schedule_path = boundary.validate_existing_regular_file(raw_schedule, SCHEDULE_ENV)?;
    if paths_overlap(&schedule_path, &save_dir) {
        return Err(format!(
            "{SCHEDULE_ENV} {} overlaps {SAVE_DIR_ENV} {}",
            schedule_path.display(),
            save_dir.display()
        ));
    }
    if schedule_path == receipt_target.path() {
        return Err(format!(
            "{SCHEDULE_ENV} {} collides with --receipt",
            schedule_path.display()
        ));
    }

    let schedule = ShotSchedule::from_selector(&selectors, |_| {
        read_regular_non_symlink_string(&schedule_path, SCHEDULE_ENV)
    });
    let raw_entries = match &schedule {
        ShotSchedule::Entries(entries) => entries.as_slice(),
        ShotSchedule::Unset => return Err(format!("{SCHEDULE_ENV} is required")),
        ShotSchedule::Invalid(err) => {
            return Err(format!("invalid {SCHEDULE_ENV}: {err}"));
        }
    };

    schedule.check_input_schedule(&selectors)?;
    let mut claimed_outputs = BTreeSet::from([output_key(receipt_target.path())]);

    let mut shot_lookup: BTreeMap<String, FreshFileTarget> = BTreeMap::new();
    let mut state_lookup: BTreeMap<String, FreshFileTarget> = BTreeMap::new();
    let mut planned = Vec::with_capacity(raw_entries.len());
    let mut prev_tick = 0u64;
    let mut max_tick = 0u64;

    for (idx, entry) in raw_entries.iter().enumerate() {
        if entry.tick == 0 {
            return Err(format!(
                "scheduled capture {:?} tick must be positive (got 0)",
                entry.shot
            ));
        }
        if entry.tick < prev_tick {
            return Err(format!(
                "{SCHEDULE_ENV} entry {idx} tick {} precedes previous tick {prev_tick} (schedule ticks must be non-decreasing)",
                entry.tick
            ));
        }
        prev_tick = entry.tick;
        max_tick = max_tick.max(entry.tick);

        let shot_target = validate_scheduled_output(
            &entry.shot,
            "shot",
            &boundary,
            &save_dir,
            &schedule_path,
            &mut claimed_outputs,
        )?;
        let shot_path = shot_target.path().to_path_buf();
        shot_lookup.insert(entry.shot.clone(), shot_target);

        let state_path = match &entry.state {
            Some(raw_state) => {
                let target = validate_scheduled_output(
                    raw_state,
                    "state",
                    &boundary,
                    &save_dir,
                    &schedule_path,
                    &mut claimed_outputs,
                )?;
                let path = target.path().to_path_buf();
                state_lookup.insert(raw_state.clone(), target);
                Some(path)
            }
            None => None,
        };

        planned.push(PlannedCaptureEntry {
            tick: entry.tick,
            raw_shot: entry.shot.clone(),
            shot: shot_path,
            raw_state: entry.state.clone(),
            state: state_path,
        });
    }

    if planned.is_empty() || max_tick == 0 {
        return Err(format!("{SCHEDULE_ENV} must name at least one capture"));
    }

    Ok(CapturePlan {
        seed,
        battle: None,
        receipt_path: receipt_target.path().to_path_buf(),
        receipt_parent: boundary.dir().to_path_buf(),
        pack_dir: boundary.pack().canonical().to_path_buf(),
        mounted: boundary.pack().clone(),
        save_dir,
        schedule_path,
        selectors,
        schedule,
        entries: planned,
        max_tick,
        receipt_target,
        shot_lookup,
        state_lookup,
    })
}

fn require_non_empty_env<F>(env_lookup: &mut F, name: &str) -> Result<OsString, String>
where
    F: FnMut(&str) -> Option<OsString>,
{
    match env_lookup(name) {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(format!("{name} must be set and non-empty")),
    }
}

// Receipts and all art destinations are siblings. Reserve the portable
// spelling before boot even on a case-sensitive development filesystem.
pub(super) fn output_key(path: &Path) -> OsString {
    path.as_os_str().to_ascii_lowercase()
}

fn validate_scheduled_output(
    raw: &str,
    label: &str,
    boundary: &PathBoundary,
    save_dir: &Path,
    schedule_path: &Path,
    claimed_outputs: &mut BTreeSet<OsString>,
) -> Result<FreshFileTarget, String> {
    let output_label = format!("scheduled {label} path");
    let target = boundary.validate_fresh_canonical_child(Path::new(raw), &output_label)?;
    if paths_overlap(save_dir, target.path()) {
        return Err(format!(
            "scheduled {label} path {} overlaps {SAVE_DIR_ENV} {}",
            target.path().display(),
            save_dir.display()
        ));
    }
    if target.path() == schedule_path {
        return Err(format!(
            "scheduled {label} path {} collides with {SCHEDULE_ENV}",
            target.path().display()
        ));
    }
    if !claimed_outputs.insert(output_key(target.path())) {
        return Err(format!(
            "duplicate output path across receipt/schedule: {}",
            target.path().display()
        ));
    }
    Ok(target)
}
