//! Portable request validation and atomic artifact/report publication over
//! [`super::run_tape_replay_detailed`], [`PathBoundary`], [`FreshFileTarget`],
//! [`TapeSequencer`], and [`psiv_frame::harness::observed_debug_state`].
//!
//! CLI / verifier contract:
//! - `--request ABS_JSON` (`psiv_data::tape_replay::TapeReplayRequest`, strict
//!   `deny_unknown_fields`),
//! - `--out ABS_EXISTING_EMPTY_PRIVATE_DIR` (pre-created empty `0700` output
//!   directory disjoint from `PSIV_RUNTIME_PACK` and `PSIV_SAVE_DIR`),
//! - `PSIV_RUNTIME_PACK` (read-only mounted pack),
//! - `PSIV_SAVE_DIR` (separate pre-created empty `0700` save directory),
//! - `PSIV_SETTINGS` absent.
//!
//! Publishes `checkpoint-{index}.sram` (zero-based, per ordered checkpoint),
//! `slot_1.snapshot.sram`, and strict portable `native.json`
//! (`psiv_data::tape_replay::TapeReplayReport`) via atomic non-replacing
//! writes. Explicit capture requests also publish paused live-plane PNGs.

mod shots;
#[cfg(test)]
mod tests;

use shots::Shots;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use psiv_core::RETAIL_SLOT_COUNT;
use psiv_data::tape_replay::{
    CheckpointOutcome, CheckpointSpec, ObservationOutcome, ObservationRequest, ReplayEndpoint,
    ReplayResult, TapeReplayReport, TapeReplayRequest, TapeStartKind, validate_checkpoints,
    validate_observation_requests,
};
use psiv_frame::harness::{
    DEFAULT_POST_STOP_CHECKS, TapeReplayConfig, TapeSequencer, TapeSummary, campaign_observation,
    observed_debug_state,
};
use psiv_frame::presenter::PresentationState;
use psiv_runtime::tape::{Tape, TapeStart};
use psiv_runtime::{Pad, Session};
use serde_json::{Map, Value};

use crate::isolation::{
    FreshFileTarget, MountedPack, PathBoundary, SaveInput, path_utf8, paths_overlap,
    read_regular_non_symlink_bytes, read_regular_non_symlink_string, sha256_hex,
};

use super::{
    SourceSaveProof, TapeCheckpoint, TapeFinish, inputs::PreparedIsolation,
    run_tape_replay_detailed,
};

const SETTINGS_ENV: &str = "PSIV_SETTINGS";
const RUNTIME_PACK_ENV: &str = "PSIV_RUNTIME_PACK";
const SAVE_DIR_ENV: &str = "PSIV_SAVE_DIR";
const NATIVE_REPORT_FILE: &str = "native.json";
const SNAPSHOT_FILE: &str = "slot_1.snapshot.sram";

/// Validates `--request`, `--out`, and the current process environment, runs
/// the scheduled Bevy tape replay, and publishes `native.json`,
/// `slot_1.snapshot.sram`, and per-checkpoint `checkpoint-{index}.sram`.
///
/// # Errors
///
/// Fails closed with zero writes on invalid environment, path-boundary,
/// request-schema, tape, checkpoint, or observation preflight checks (including
/// any conflicting observation filenames). On replay, checkpoint, or final-snapshot
/// mismatches, preserves actual bytes and publishes a failing `native.json`
/// before returning `Err`.
pub fn run_tape_replay_from_env(
    request_path: &Path,
    out_dir: &Path,
) -> Result<TapeReplayReport, String> {
    run_tape_replay_request(request_path, out_dir, |name| std::env::var_os(name))
}

/// Like [`run_tape_replay_from_env`], reading environment variables from an
/// explicit `env_lookup` closure instead of process globals.
///
/// # Errors
///
/// Same fail-closed guarantees as [`run_tape_replay_from_env`].
pub fn run_tape_replay_request<F>(
    request_path: &Path,
    out_dir: &Path,
    env_lookup: F,
) -> Result<TapeReplayReport, String>
where
    F: FnMut(&str) -> Option<OsString>,
{
    let (plan, sequencer) = prepare_request_plan(request_path, out_dir, env_lookup)?;
    execute_request_plan(&plan, sequencer)
}

struct PlannedCheckpoint {
    index: usize,
    spec: CheckpointSpec,
    expected: SaveInput,
    output_target: FreshFileTarget,
}

struct ReplayRequestPlan {
    out_boundary: PathBoundary,
    save_boundary: PathBoundary,
    request_file: PathBuf,
    request_sha256: String,
    tape_path: PathBuf,
    tape_utf8: String,
    tape_sha256: String,
    start: TapeStart,
    source_save: Option<SaveInput>,
    expect_save: Option<SaveInput>,
    checkpoints: Vec<PlannedCheckpoint>,
    observations: Vec<ObservationRequest>,
    watch_frames: Vec<u64>,
    native_json_target: FreshFileTarget,
    snapshot_target: FreshFileTarget,
}

struct ReplayJournal {
    shots: Option<Shots>,
    next_checkpoint: usize,
    next_observation: usize,
    checkpoints: Vec<CheckpointOutcome>,
    observations: Vec<ObservationOutcome>,
    snapshot_bytes: Option<usize>,
    snapshot_matches_chapter: Option<bool>,
    final_endpoint: Option<ReplayEndpoint>,
    final_camp_save_acks: Option<[u64; RETAIL_SLOT_COUNT]>,
}

impl ReplayJournal {
    fn new(checkpoint_cap: usize, observation_cap: usize) -> Self {
        Self {
            shots: None,
            next_checkpoint: 0,
            next_observation: 0,
            checkpoints: Vec::with_capacity(checkpoint_cap),
            observations: Vec::with_capacity(observation_cap),
            snapshot_bytes: None,
            snapshot_matches_chapter: None,
            final_endpoint: None,
            final_camp_save_acks: None,
        }
    }
}

struct ReportTelemetry<'a> {
    summary: TapeSummary,
    source_save: Option<&'a SourceSaveProof>,
    camp_save_acks: Option<[u64; RETAIL_SLOT_COUNT]>,
    endpoint: Option<ReplayEndpoint>,
}

fn prepare_request_plan<F>(
    request_path: &Path,
    out_dir: &Path,
    mut env_lookup: F,
) -> Result<(ReplayRequestPlan, TapeSequencer), String>
where
    F: FnMut(&str) -> Option<OsString>,
{
    if env_lookup(SETTINGS_ENV).is_some() {
        return Err(format!(
            "{SETTINGS_ENV} must be absent for neutral tape replay"
        ));
    }

    let raw_pack = require_non_empty_env(&mut env_lookup, RUNTIME_PACK_ENV)?;
    let raw_save_dir = require_non_empty_env(&mut env_lookup, SAVE_DIR_ENV)?;

    for (path, label) in [
        (request_path, "--request path"),
        (out_dir, "--out directory"),
        (Path::new(&raw_pack), RUNTIME_PACK_ENV),
        (Path::new(&raw_save_dir), SAVE_DIR_ENV),
    ] {
        require_absolute(path, label)?;
    }

    let pack = MountedPack::open(Path::new(&raw_pack), RUNTIME_PACK_ENV)?;
    let out_boundary = PathBoundary::open_private_empty_dir(
        pack.clone(),
        out_dir,
        "--out directory",
        RUNTIME_PACK_ENV,
    )?;
    let save_boundary = PathBoundary::open_private_empty_dir(
        pack,
        Path::new(&raw_save_dir),
        SAVE_DIR_ENV,
        RUNTIME_PACK_ENV,
    )?;
    if paths_overlap(out_boundary.dir(), save_boundary.dir()) {
        return Err(format!(
            "--out directory {} must be disjoint from {SAVE_DIR_ENV} {}",
            out_boundary.dir().display(),
            save_boundary.dir().display()
        ));
    }

    let request_file = validate_input_file(
        &out_boundary,
        save_boundary.dir(),
        request_path,
        "--request",
    )?;
    let request_text = read_regular_non_symlink_string(&request_file, "--request")?;
    let request: TapeReplayRequest = serde_json::from_str(&request_text)
        .map_err(|e| format!("invalid --request JSON ({}): {e}", request_file.display()))?;

    let tape_path = validate_input_file(
        &out_boundary,
        save_boundary.dir(),
        &request.tape,
        "request tape",
    )?;
    let tape_utf8 = path_utf8(&tape_path, "request tape")?;
    let tape_bytes = read_regular_non_symlink_bytes(&tape_path, "request tape")?;
    let tape_sha256 = sha256_hex(&tape_bytes);
    let tape_text = String::from_utf8(tape_bytes).map_err(|e| {
        format!(
            "request tape ({}) is not valid UTF-8: {e}",
            tape_path.display()
        )
    })?;
    let tape = Tape::parse(&tape_text)
        .map_err(|e| format!("invalid request tape ({}): {e}", tape_path.display()))?;

    let replay_config = TapeReplayConfig {
        stop_at: request.stop_at,
        drop_pad_at: request.drop_pad_at,
        require_save_slot: request.require_save_slot,
        post_stop_checks: DEFAULT_POST_STOP_CHECKS,
    };
    let start = tape.start.clone();
    let sequencer = TapeSequencer::new(tape, replay_config)
        .map_err(|e| format!("invalid tape replay config: {e}"))?;
    let expected_frames = sequencer.summary().expected_frames;

    let source_save = match (&start, &request.from_save) {
        (TapeStart::NewGame, None) => None,
        (TapeStart::NewGame, Some(path)) => {
            return Err(format!(
                "new-game tape must not supply from_save: {}",
                path.display()
            ));
        }
        (TapeStart::Save { .. }, None) => {
            return Err("save-start tape requires from_save".to_owned());
        }
        (TapeStart::Save { .. }, Some(path)) => Some(load_expected_save(
            &out_boundary,
            save_boundary.dir(),
            path,
            "from_save",
        )?),
    };

    let expect_save = match &request.expect_save {
        Some(path) => Some(load_expected_save(
            &out_boundary,
            save_boundary.dir(),
            path,
            "expect_save",
        )?),
        None => None,
    };

    let checkpoints = plan_checkpoints(
        &out_boundary,
        save_boundary.dir(),
        request.checkpoints,
        expected_frames,
    )?;
    let observations = validate_observations(request.observations, expected_frames)?;

    let mut watch_set = BTreeSet::new();
    for cp in &checkpoints {
        watch_set.insert(cp.spec.frame);
    }
    for obs in &observations {
        watch_set.insert(obs.frame);
    }
    let watch_frames: Vec<u64> = watch_set.into_iter().collect();

    let native_json_path = out_boundary.child_path(NATIVE_REPORT_FILE)?;
    let native_json_target =
        out_boundary.validate_fresh_canonical_child(&native_json_path, NATIVE_REPORT_FILE)?;
    let snapshot_path = out_boundary.child_path(SNAPSHOT_FILE)?;
    let snapshot_target =
        out_boundary.validate_fresh_canonical_child(&snapshot_path, SNAPSHOT_FILE)?;

    Ok((
        ReplayRequestPlan {
            out_boundary,
            save_boundary,
            request_file,
            request_sha256: sha256_hex(request_text.as_bytes()),
            tape_path,
            tape_utf8,
            tape_sha256,
            start,
            source_save,
            expect_save,
            checkpoints,
            observations,
            watch_frames,
            native_json_target,
            snapshot_target,
        },
        sequencer,
    ))
}

fn execute_request_plan(
    plan: &ReplayRequestPlan,
    sequencer: TapeSequencer,
) -> Result<TapeReplayReport, String> {
    plan.out_boundary
        .verify_private_empty_dir("--out directory")?;
    plan.save_boundary.verify_private_empty_dir(SAVE_DIR_ENV)?;
    verify_inputs_untouched(plan)?;
    let inputs =
        PreparedIsolation::for_request(&plan.save_boundary, &plan.start, plan.source_save.as_ref());
    let journal = RefCell::new(ReplayJournal::new(
        plan.checkpoints.len(),
        plan.observations.len(),
    ));
    let run_result = run_tape_replay_detailed(
        sequencer,
        super::Watches {
            frames: &plan.watch_frames,
            observations: &plan.observations,
        },
        inputs,
        |cp, pixels| handle_watch_frame(plan, &mut journal.borrow_mut(), cp, pixels),
        |fin| handle_finish(plan, &mut journal.borrow_mut(), fin),
    );
    let journal = journal.into_inner();
    // A changed input also invalidates a diagnostic report. Preserve the
    // replay error on stderr without attributing output to unverified bytes.
    if let Err(changed) = verify_inputs_untouched(plan) {
        return Err(match run_result {
            Ok(_) => changed,
            Err(failure) => format!("{} ({changed})", failure.error),
        });
    }

    plan.out_boundary.verify_private_dir("--out")?;
    if let Some(shots) = &journal.shots {
        shots.verify(&journal.observations)?;
    }
    match run_result {
        Ok(outcome) => {
            let report = build_report(
                plan,
                ReplayResult::Pass,
                None,
                ReportTelemetry {
                    summary: outcome.summary,
                    source_save: outcome.source_save.as_ref(),
                    camp_save_acks: Some(outcome.camp_save_acks),
                    endpoint: Some(outcome.endpoint),
                },
                journal,
            );
            publish_report(&plan.native_json_target, &report)?;
            Ok(report)
        }
        Err(failure) => {
            let error_message = failure.error.to_string();
            let summary = failure.summary;
            let camp_save_acks = journal.final_camp_save_acks.or(summary.camp_save_acks);
            let endpoint = journal.final_endpoint.or(failure.endpoint);
            let report = build_report(
                plan,
                ReplayResult::Fail,
                Some(error_message.clone()),
                ReportTelemetry {
                    summary,
                    source_save: failure.source_save.as_ref(),
                    camp_save_acks,
                    endpoint,
                },
                journal,
            );
            if let Err(pub_err) = publish_report(&plan.native_json_target, &report) {
                return Err(format!(
                    "{error_message} (additionally failed to publish {NATIVE_REPORT_FILE}: {pub_err})"
                ));
            }
            Err(error_message)
        }
    }
}

fn handle_watch_frame(
    plan: &ReplayRequestPlan,
    journal: &mut ReplayJournal,
    cp: &TapeCheckpoint<'_>,
    pixels: Option<&super::graphics::Readback>,
) -> Result<(), String> {
    let mut handled = false;

    if let Some(cp_plan) = plan.checkpoints.get(journal.next_checkpoint)
        && cp_plan.spec.frame == cp.frame
    {
        handled = true;
        journal.next_checkpoint += 1;
        cp_plan.output_target.write_atomic_new(cp.slot_0_bytes)?;

        let expected = &cp_plan.expected.bytes;
        let matched = cp.slot_0_bytes == expected.as_slice();
        let (first_diff, divergent_snapshot) = if matched {
            (None, None)
        } else {
            let diff = first_differing_byte(cp.slot_0_bytes, expected);
            let dump_path = path_utf8(cp_plan.output_target.path(), "checkpoint snapshot")?;
            (Some(diff), Some(dump_path))
        };
        journal.checkpoints.push(CheckpointOutcome {
            label: cp_plan.spec.label.clone(),
            frame: cp.frame,
            elapsed_ms: cp.elapsed_ms,
            snapshot_bytes: cp.slot_0_bytes.len(),
            expected_bytes: expected.len(),
            snapshot_sha256: cp.slot_0_sha256.to_owned(),
            matched,
            first_differing_byte: first_diff,
            divergent_snapshot,
        });
        if let Some(diff) = first_diff {
            return Err(format!(
                "checkpoint[{}] {:?} at frame {} differed from {} (actual {} bytes, expected {} bytes, first differing byte {diff})",
                cp_plan.index,
                cp_plan.spec.label,
                cp.frame,
                cp_plan.expected.path.display(),
                cp.slot_0_bytes.len(),
                expected.len()
            ));
        }
    }

    if plan
        .observations
        .get(journal.next_observation)
        .is_some_and(|obs| obs.frame == cp.frame)
    {
        handled = true;
        let state = capture_observation_state(cp.session, cp.presenter, cp.shell_tick, cp.frame)?;
        while let Some(obs_req) = plan.observations.get(journal.next_observation)
            && obs_req.frame == cp.frame
        {
            let mut row = ObservationOutcome {
                label: obs_req.label.clone(),
                frame: cp.frame,
                state: state.clone(),
                capture: None,
                capture_file_sha256: None,
            };
            if obs_req.capture == Some(true) {
                let pixels = pixels.ok_or("no readback for rendered observation")?;
                let shots = match &mut journal.shots {
                    Some(shots) => shots,
                    None => journal.shots.insert(Shots::start(plan, pixels)?),
                };
                shots.write(&mut row, cp.shell_tick, pixels)?;
            }
            journal.observations.push(row);
            journal.next_observation += 1;
        }
    }

    if !handled {
        return Err(format!(
            "unexpected watch callback at frame {} with no pending checkpoint or observation",
            cp.frame
        ));
    }
    Ok(())
}

fn handle_finish(
    plan: &ReplayRequestPlan,
    journal: &mut ReplayJournal,
    fin: &TapeFinish<'_>,
) -> Result<(), String> {
    if journal.next_checkpoint != plan.checkpoints.len() {
        return Err(format!(
            "replay finished after {} of {} declared checkpoints",
            journal.next_checkpoint,
            plan.checkpoints.len()
        ));
    }
    if journal.next_observation != plan.observations.len() {
        return Err(format!(
            "replay finished after {} of {} declared observations",
            journal.next_observation,
            plan.observations.len()
        ));
    }
    if fin.slot_0_bytes.is_empty() {
        return Err("final read-only slot snapshot was empty".to_owned());
    }

    plan.snapshot_target.write_atomic_new(fin.slot_0_bytes)?;
    journal.snapshot_bytes = Some(fin.slot_0_bytes.len());
    journal.final_endpoint = Some(fin.endpoint);
    journal.final_camp_save_acks = Some(fin.camp_save_acks);

    if let Some(expected) = &plan.expect_save {
        if fin.slot_0_bytes == expected.bytes.as_slice() {
            journal.snapshot_matches_chapter = Some(true);
        } else {
            let diff = first_differing_byte(fin.slot_0_bytes, &expected.bytes);
            journal.snapshot_matches_chapter = Some(false);
            return Err(format!(
                "final {SNAPSHOT_FILE} differed from {} (actual {} bytes, expected {} bytes, first differing byte {diff})",
                expected.path.display(),
                fin.slot_0_bytes.len(),
                expected.bytes.len()
            ));
        }
    }
    Ok(())
}

fn plan_checkpoints(
    out_boundary: &PathBoundary,
    save_dir: &Path,
    specs: Vec<CheckpointSpec>,
    expected_frames: u64,
) -> Result<Vec<PlannedCheckpoint>, String> {
    if specs.is_empty() {
        return Ok(Vec::new());
    }
    validate_checkpoints(&specs).map_err(|e| format!("invalid checkpoints: {e}"))?;
    let mut planned = Vec::with_capacity(specs.len());
    for (index, spec) in specs.into_iter().enumerate() {
        if spec.frame > expected_frames {
            return Err(format!(
                "checkpoint[{index}] {:?} frame {} exceeds replay frame count {expected_frames}",
                spec.label, spec.frame
            ));
        }
        let expected = load_expected_save(
            out_boundary,
            save_dir,
            &spec.expect_save,
            &format!("checkpoint[{index}] expect_save"),
        )?;
        let output_name = format!("checkpoint-{index}.sram");
        let output_path = out_boundary.child_path(&output_name)?;
        let output_target =
            out_boundary.validate_fresh_canonical_child(&output_path, &output_name)?;
        planned.push(PlannedCheckpoint {
            index,
            spec,
            expected,
            output_target,
        });
    }
    Ok(planned)
}

fn validate_observations(
    requests: Vec<ObservationRequest>,
    expected_frames: u64,
) -> Result<Vec<ObservationRequest>, String> {
    if requests.is_empty() {
        return Ok(Vec::new());
    }
    validate_observation_requests(&requests).map_err(|e| format!("invalid observations: {e}"))?;
    let mut names = BTreeSet::new();
    for obs in &requests {
        if obs.frame > expected_frames {
            return Err(format!(
                "observation {:?} frame {} exceeds replay frame count {expected_frames}",
                obs.label, obs.frame
            ));
        }
        if obs.capture == Some(true) && !names.insert(obs.label.to_ascii_lowercase()) {
            return Err(format!(
                "observation {:?} collides with another graphics capture",
                obs.label
            ));
        }
    }
    Ok(requests)
}

fn capture_observation_state(
    session: &Session,
    presenter: &PresentationState,
    shell_tick: u64,
    frame: u64,
) -> Result<Map<String, Value>, String> {
    let observed = observed_debug_state(session, presenter)
        .ok_or_else(|| format!("no observed gameplay state at frame {frame}"))?;
    if observed.tick != shell_tick {
        return Err(format!(
            "observation tick {} != shell tick {shell_tick} at frame {frame}",
            observed.tick
        ));
    }
    let Value::Object(host) = serde_json::to_value(observed)
        .map_err(|e| format!("cannot serialize observation at frame {frame}: {e}"))?
    else {
        return Err(format!("state at frame {frame} is not a JSON object"));
    };
    campaign_observation(session, presenter, host)
        .map_err(|error| format!("{error} at frame {frame}"))
}

fn build_report(
    plan: &ReplayRequestPlan,
    result: ReplayResult,
    error: Option<String>,
    telemetry: ReportTelemetry<'_>,
    journal: ReplayJournal,
) -> TapeReplayReport {
    let (start_kind, source_fnv_hex) = match &plan.start {
        TapeStart::NewGame => (TapeStartKind::NewGame, String::new()),
        TapeStart::Save { hash } => (TapeStartKind::Save, format!("{hash:016x}")),
    };
    let (source_hash_verified_before_copy, source_copied, source_bytes) =
        match telemetry.source_save {
            Some(proof) => (
                Some(proof.verified_before_copy),
                true,
                Some(proof.bytes_len),
            ),
            None => (None, false, None),
        };
    let summary = telemetry.summary;
    let endpoint = telemetry.endpoint;
    let endpoint_line =
        endpoint.map(|ep| format!("map {} cell [{}, {}]", ep.map, ep.cell[0], ep.cell[1]));
    let checkpoints_declared = (!plan.checkpoints.is_empty()).then_some(plan.checkpoints.len());
    let checkpoints = (!journal.checkpoints.is_empty()).then_some(journal.checkpoints);
    let observations = (!journal.observations.is_empty()).then_some(journal.observations);

    TapeReplayReport {
        tape: plan.tape_utf8.clone(),
        result,
        error,
        start_kind: Some(start_kind),
        frames_declared: Some(summary.frames_declared),
        frames_limit: summary.frames_limit,
        frames_consumed: Some(summary.frames_consumed),
        source_fnv_hex: Some(source_fnv_hex),
        source_hash_verified_before_copy,
        source_copied,
        source_bytes,
        title_input_edges: (summary.title_input_edges > 0).then_some(summary.title_input_edges),
        title_handoff_shell_tick: summary.title_handoff_shell_tick,
        first_gameplay_shell_tick: summary.first_gameplay_shell_tick,
        first_gameplay_session_frame: summary.first_gameplay_session_frame,
        first_pad: summary.first_pad.map(Pad::bits),
        last_pad: summary.last_pad.map(Pad::bits),
        stop_shell_tick: summary.stop_shell_tick,
        post_stop_callbacks_checked: summary.post_stop_callbacks_checked,
        post_stop_session_frames: summary.post_stop_session_frames,
        camp_save_acks: telemetry.camp_save_acks,
        snapshot_bytes: journal.snapshot_bytes,
        snapshot_matches_chapter: journal.snapshot_matches_chapter,
        endpoint,
        endpoint_line,
        checkpoints_declared,
        checkpoints,
        observations,
        graphics: journal.shots.map(Shots::into_receipt),
        dropped_pad_at: summary.dropped_pad_at,
    }
}

fn publish_report(target: &FreshFileTarget, report: &TapeReplayReport) -> Result<(), String> {
    let mut json = serde_json::to_vec_pretty(report).map_err(|e| {
        format!(
            "cannot serialize replay report {}: {e}",
            target.path().display()
        )
    })?;
    json.push(b'\n');
    target.write_atomic_new(&json)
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

fn require_absolute(path: &Path, label: &str) -> Result<(), String> {
    if path.is_absolute() {
        return Ok(());
    }
    Err(format!("{label} must be absolute: {}", path.display()))
}

fn validate_input_file(
    out_boundary: &PathBoundary,
    save_dir: &Path,
    raw_path: &Path,
    label: &str,
) -> Result<PathBuf, String> {
    require_absolute(raw_path, label)?;
    let canonical = out_boundary.validate_existing_regular_file(raw_path, label)?;
    if paths_overlap(&canonical, out_boundary.dir()) {
        return Err(format!(
            "{label} {} overlaps --out directory {}",
            canonical.display(),
            out_boundary.dir().display()
        ));
    }
    if paths_overlap(&canonical, save_dir) {
        return Err(format!(
            "{label} {} overlaps {SAVE_DIR_ENV} {}",
            canonical.display(),
            save_dir.display()
        ));
    }
    Ok(canonical)
}

fn load_expected_save(
    out_boundary: &PathBoundary,
    save_dir: &Path,
    raw_path: &Path,
    label: &str,
) -> Result<SaveInput, String> {
    let path = validate_input_file(out_boundary, save_dir, raw_path, label)?;
    SaveInput::read(path, label)
}

fn verify_inputs_untouched(plan: &ReplayRequestPlan) -> Result<(), String> {
    plan.save_boundary.pack().verify_untouched()?;
    verify_file_sha256(&plan.request_file, &plan.request_sha256, "--request")?;
    if let Some(source) = &plan.source_save {
        verify_file_sha256(&source.path, &source.sha256, "from_save")?;
    }
    verify_file_sha256(&plan.tape_path, &plan.tape_sha256, "request tape")?;
    if let Some(expect) = &plan.expect_save {
        verify_file_sha256(&expect.path, &expect.sha256, "expect_save")?;
    }
    for cp in &plan.checkpoints {
        verify_file_sha256(
            &cp.expected.path,
            &cp.expected.sha256,
            &format!("checkpoint[{}] expect_save", cp.index),
        )?;
    }
    Ok(())
}

fn verify_file_sha256(path: &Path, expected_sha256: &str, label: &str) -> Result<(), String> {
    let bytes = read_regular_non_symlink_bytes(path, label)?;
    let actual = sha256_hex(&bytes);
    if actual != expected_sha256 {
        return Err(format!(
            "{label} {} was modified during replay: expected sha256 {expected_sha256}, got {actual}",
            path.display()
        ));
    }
    Ok(())
}

fn first_differing_byte(actual: &[u8], expected: &[u8]) -> u64 {
    let index = actual
        .iter()
        .zip(expected.iter())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| actual.len().min(expected.len()));
    u64::try_from(index).unwrap_or(u64::MAX)
}
