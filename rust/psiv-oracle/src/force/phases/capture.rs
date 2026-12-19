//! The capture phase: preview, optional durable calibration, trim, capture, verify.
//!
//! Direct port of `capture_phase` in `rust/psiv-oracle/src/force/phases/`.

use std::fs;
use std::path::Path;

use crate::fixture::Log;
use crate::force::capture::{Capture, battle_shape, cap_rounds, matches, read_capture};
use crate::force::draw::Draw;
use crate::force::durable::{self, Durable};
use crate::force::errors::ForceError;
use crate::force::pack::{FieldLayout, Pack, to_fixture_map};
use crate::force::phases::PlanFacts;
use crate::force::runs::{GROUPS, OracleRequest, OracleRunner, read_rows, sha256};
use crate::force::selectors::Selector;
use crate::tape::{TAIL_FRAMES, emit_tape, tape_frames, trim_tape};

/// Inputs to [`capture_phase`].
pub struct CaptureParams<'a> {
    pub plan: &'a PlanFacts,
    pub specs: &'a mut Vec<String>,
    pub draw: &'a Draw,
    pub pack: &'a Pack,
    pub selector: &'a Selector,
    pub formation: i64,
    pub max_rounds: i64,
    pub has_party_script: bool,
    pub layout: &'a FieldLayout,
    pub durable: Option<&'a mut Durable>,
    pub ram_map_tsv: &'a Path,
    pub runner: &'a dyn OracleRunner,
}

fn build_request(
    plan: &PlanFacts,
    tape: &Path,
    out_dir: &Path,
    specs: &[String],
    default_ram_map: &Path,
    dump_ram: Option<(i64, std::path::PathBuf)>,
) -> OracleRequest {
    OracleRequest {
        tape: tape.to_path_buf(),
        out_dir: out_dir.to_path_buf(),
        stem: plan.stem.clone(),
        patches: specs.to_vec(),
        groups: plan
            .run_options
            .groups
            .clone()
            .unwrap_or_else(|| GROUPS.to_owned()),
        ram_map: plan
            .run_options
            .ram_map
            .clone()
            .unwrap_or_else(|| default_ram_map.to_path_buf()),
        dump_ram,
    }
}

/// Preview, trim, capture, and byte-compare the re-run.
pub fn capture_phase(params: CaptureParams<'_>) -> Result<(Capture, i32), ForceError> {
    let CaptureParams {
        plan,
        specs,
        draw,
        pack,
        selector,
        formation,
        max_rounds,
        has_party_script,
        layout,
        mut durable,
        ram_map_tsv,
        runner,
    } = params;
    let is_vehicle = selector.kind == "vehicle";
    let preview_req = build_request(
        plan,
        &plan.full_tape,
        &plan.out.join("preview"),
        specs,
        ram_map_tsv,
        None,
    );
    let preview = runner.run(&preview_req)?;
    let mut preview_status = preview.status;
    if preview.status != 0 {
        eprintln!(
            "note: the untrimmed preview run ended with exit {} (post-battle game-over sequence); \
             the trimmed capture is the evidence",
            preview.status
        );
    }
    let mut preview_rows = read_rows(&preview.log)?;
    let mut preview_capture = read_capture(&preview, draw.frame, is_vehicle, Some(&preview_rows))?;
    battle_shape(&mut preview_capture, &preview_rows, layout)?;

    if let Some(d) = durable.as_deref_mut()
        && d.frame != preview_capture.start_frame
    {
        println!(
            "durable: estimated f{}, forced preview measures f{}; calibrating the HP patch",
            d.frame, preview_capture.start_frame
        );
        *specs = durable::align_to_capture(d, specs, layout, preview_capture.start_frame)?;
        let cal_req = build_request(
            plan,
            &plan.full_tape,
            &plan.out.join("preview-calibrated"),
            specs,
            ram_map_tsv,
            None,
        );
        let cal = runner.run(&cal_req)?;
        preview_status = cal.status;
        preview_rows = read_rows(&cal.log)?;
        preview_capture = read_capture(&cal, draw.frame, is_vehicle, Some(&preview_rows))?;
        battle_shape(&mut preview_capture, &preview_rows, layout)?;
        let cal_log = Log::new(preview_rows.clone(), to_fixture_map(layout))?;
        durable::verify(d, &cal_log, preview_capture.start_frame)?;
    }

    cap_rounds(&mut preview_capture, max_rounds)?;
    let window = preview_capture.window;
    if !matches(&preview_capture, pack, formation) {
        return Err(ForceError(format!(
            "the capture built {:?}, not formation {formation} ({:?}); the seed patch missed",
            preview_capture.enemies,
            pack.enemies_of(formation)
        )));
    }
    let enemies_summary: Vec<String> = preview_capture
        .enemies
        .iter()
        .map(|e| format!("({}, {}, {})", e.slot, e.id, e.maxhp))
        .collect();
    println!(
        "capture: f{}-{}, outcome {}, enemies [{}]",
        window.0,
        window.1,
        preview_capture.outcome,
        enemies_summary.join(", ")
    );
    let abilities_summary = if preview_capture.abilities.is_empty() {
        "none".to_owned()
    } else {
        preview_capture
            .abilities
            .iter()
            .map(|(k, v)| format!("{k} at f{v}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    println!("         abilities used: {abilities_summary}");
    if preview_capture.outcome == "unfinished" {
        return Err(ForceError(
            "the battle had not ended when the tape ran out; re-run with more --repeats".to_owned(),
        ));
    }

    let mut trim_to = window.1 + TAIL_FRAMES;
    if preview_capture.truncated() {
        trim_to = preview_capture.round_frames[max_rounds as usize];
        println!(
            "cap: round {max_rounds} ends at f{}; the tape stops at f{trim_to}, where round {}'s queue is built",
            preview_capture.cut_frame.unwrap_or(0),
            max_rounds + 1
        );
    }
    trim_to = trim_to.min(tape_frames(&plan.steps));
    fs::write(
        &plan.tape,
        emit_tape(&trim_tape(&plan.steps, trim_to), &plan.header),
    )
    .map_err(|err| ForceError(format!("writing {}: {err}", plan.tape.display())))?;

    let (cap_dump, ver_dump) = if has_party_script {
        let cap_raw = plan.out.join("capture").join("start-state.bin");
        let ver_raw = plan.out.join("verify").join("start-state.bin");
        let cap_abs = std::path::absolute(&cap_raw)
            .map_err(|err| ForceError(format!("resolving {}: {err}", cap_raw.display())))?;
        let ver_abs = std::path::absolute(&ver_raw)
            .map_err(|err| ForceError(format!("resolving {}: {err}", ver_raw.display())))?;
        (
            Some((preview_capture.start_frame, cap_abs)),
            Some((preview_capture.start_frame, ver_abs)),
        )
    } else {
        (None, None)
    };
    let capture_req = build_request(
        plan,
        &plan.tape,
        &plan.out.join("capture"),
        specs,
        ram_map_tsv,
        cap_dump,
    );
    let verify_req = build_request(
        plan,
        &plan.tape,
        &plan.out.join("verify"),
        specs,
        ram_map_tsv,
        ver_dump,
    );
    let capture = runner.run(&capture_req)?;
    let rerun = runner.run(&verify_req)?;
    for (label, run) in [("capture", &capture), ("verify", &rerun)] {
        if run.status != 0 {
            return Err(ForceError(format!(
                "the {label} run failed (exit {}):\n{}",
                run.status,
                run.stderr.trim()
            )));
        }
    }
    let final_rows = read_rows(&capture.log)?;
    let mut final_cap = read_capture(&capture, draw.frame, is_vehicle, Some(&final_rows))?;
    battle_shape(&mut final_cap, &final_rows, layout)?;
    cap_rounds(&mut final_cap, max_rounds)?;

    let expected_end = if preview_capture.truncated() {
        trim_to
    } else {
        window.1
    };
    if final_cap.window.0 != window.0 || final_cap.window.1 != expected_end {
        return Err(ForceError(format!(
            "trimming the tape moved the battle, {window:?} -> {:?} (the tape ends at f{trim_to})",
            final_cap.window
        )));
    }
    if final_cap.outcome != preview_capture.outcome
        || final_cap.cut_frame != preview_capture.cut_frame
    {
        let final_cut = if final_cap.truncated() {
            format!(" to f{}", final_cap.cut_frame.unwrap_or(0))
        } else {
            String::new()
        };
        let prev_cut = if preview_capture.truncated() {
            format!(" to f{}", preview_capture.cut_frame.unwrap_or(0))
        } else {
            String::new()
        };
        return Err(ForceError(format!(
            "the trimmed capture reads {}{final_cut}, but the untrimmed preview reads {}{prev_cut}",
            final_cap.outcome, preview_capture.outcome
        )));
    }
    if !matches(&final_cap, pack, formation) {
        return Err(ForceError(format!(
            "the trimmed capture built {:?}, not {:?}",
            final_cap.enemies,
            pack.enemies_of(formation)
        )));
    }
    if let Some(d) = durable.as_deref() {
        let final_log = Log::new(final_rows, to_fixture_map(layout))?;
        durable::verify(d, &final_log, final_cap.start_frame)?;
        println!(
            "durable: verified at f{} - {} read {}",
            final_cap.start_frame,
            d.cells.join(", "),
            d.hp
        );
    }
    if final_cap.log_sha256 != sha256(&rerun.log)?
        || final_cap.trace_sha256 != sha256(&rerun.trace)?
    {
        return Err(ForceError(
            "two runs of the same tape and patches differ".to_owned(),
        ));
    }
    if has_party_script {
        let cap_state = plan.out.join("capture").join("start-state.bin");
        let ver_state = plan.out.join("verify").join("start-state.bin");
        if sha256(&cap_state)? != sha256(&ver_state)? {
            return Err(ForceError(
                "two stock-host start-state observations differ".to_owned(),
            ));
        }
    }
    Ok((final_cap, preview_status))
}
