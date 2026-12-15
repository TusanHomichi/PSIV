//! Replay environment isolation, Godot argv construction, and receipt summary
//! formatting for `psiv-native-verify tape` (`#887`).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

use serde_json::Value;

use crate::godot::{GodotCommand, GodotCommandOptions, godot_command_for};
use crate::native_rss;
use crate::run_root::RunRoot;

use super::runner::{TapeError, TapeOutcome, TapeRunConfig, opt_path_utf8, path_utf8};

/// Borrowed inputs used to construct the sanitized replay environment.
pub struct ReplayEnvInputs<'a> {
    pub runtime_pack: &'a Path,
    pub saves: &'a Path,
    pub tape: &'a Path,
    pub source_save: Option<&'a Path>,
    pub expect_save: Option<&'a Path>,
    pub expect_written_save: Option<&'a Path>,
    pub expect_map: Option<i64>,
    pub expect_cell: Option<&'a str>,
    pub native_report: &'a Path,
    pub snapshot: &'a Path,
    pub capture: Option<&'a Path>,
    pub checkpoints: Option<&'a Path>,
    pub observations_file: Option<&'a Path>,
    pub observation_dir: &'a Path,
    pub stop_at: Option<i64>,
    pub rss_every: Option<i64>,
    pub probe_save: Option<(&'a Path, &'a str)>,
    pub drop_pad_at: Option<i64>,
}

/// Strip all inherited `PSIV_*` environment variables and populate only the
/// explicit replay variables expected by `tools/native/native_tape.gd`.
///
/// Returns `(effective_env, removed_inherited_psiv_keys)`.
pub fn build_replay_env(
    inherited: &BTreeMap<String, String>,
    inputs: &ReplayEnvInputs<'_>,
) -> Result<(BTreeMap<String, String>, Vec<String>), TapeError> {
    let mut removed_psiv_keys = Vec::new();
    let mut env = BTreeMap::new();
    for (key, value) in inherited {
        if key.starts_with("PSIV_") {
            removed_psiv_keys.push(key.clone());
        } else {
            env.insert(key.clone(), value.clone());
        }
    }

    let put = |map: &mut BTreeMap<String, String>, key: &str, value: String| {
        map.insert(key.to_owned(), value);
    };

    put(
        &mut env,
        "PSIV_RUNTIME_PACK",
        path_utf8(inputs.runtime_pack)?,
    );
    put(&mut env, "PSIV_SAVE_DIR", path_utf8(inputs.saves)?);
    put(&mut env, "PSIV_NATIVE_TAPE", "1".to_owned());
    put(&mut env, "PSIV_DEBUG_ROUTE", "1".to_owned());
    put(&mut env, "PSIV_TAPE_FILE", path_utf8(inputs.tape)?);
    put(
        &mut env,
        "PSIV_TAPE_SOURCE_SAVE",
        opt_path_utf8(inputs.source_save)?,
    );
    put(
        &mut env,
        "PSIV_TAPE_EXPECT_SAVE",
        opt_path_utf8(inputs.expect_save)?,
    );
    put(
        &mut env,
        "PSIV_TAPE_EXPECT_MAP",
        inputs.expect_map.map(|m| m.to_string()).unwrap_or_default(),
    );
    put(
        &mut env,
        "PSIV_TAPE_EXPECT_CELL",
        inputs.expect_cell.unwrap_or_default().to_owned(),
    );
    put(
        &mut env,
        "PSIV_TAPE_REQUIRE_SAVE_SLOT",
        if inputs.expect_written_save.is_some() {
            "0".to_owned()
        } else {
            String::new()
        },
    );
    put(
        &mut env,
        "PSIV_TAPE_REPORT",
        path_utf8(inputs.native_report)?,
    );
    put(
        &mut env,
        "PSIV_TAPE_SNAPSHOT_OUT",
        path_utf8(inputs.snapshot)?,
    );
    put(
        &mut env,
        "PSIV_TAPE_CAPTURE",
        opt_path_utf8(inputs.capture)?,
    );
    put(
        &mut env,
        "PSIV_TAPE_CHECKPOINTS",
        opt_path_utf8(inputs.checkpoints)?,
    );
    put(
        &mut env,
        "PSIV_TAPE_OBSERVATIONS",
        opt_path_utf8(inputs.observations_file)?,
    );
    put(
        &mut env,
        "PSIV_TAPE_OBSERVATION_DIR",
        path_utf8(inputs.observation_dir)?,
    );
    put(
        &mut env,
        "PSIV_TAPE_STOP_AT",
        inputs.stop_at.map(|v| v.to_string()).unwrap_or_default(),
    );
    put(
        &mut env,
        "PSIV_TAPE_RSS_EVERY",
        inputs.rss_every.map(|v| v.to_string()).unwrap_or_default(),
    );
    if let Some((probe_save, probe_sha)) = inputs.probe_save {
        put(
            &mut env,
            "PSIV_TAPE_PROBE_SLOT",
            native_rss::PROBE_SLOT.to_string(),
        );
        put(&mut env, "PSIV_TAPE_PROBE_SHA256", probe_sha.to_owned());
        put(&mut env, "PSIV_TAPE_PROBE_SAVE", path_utf8(probe_save)?);
        put(
            &mut env,
            "PSIV_TAPE_PROBE_RUN_SLOT",
            native_rss::RUN_SLOT_FILE.to_owned(),
        );
        put(
            &mut env,
            "PSIV_TAPE_PROBE_SETTLE",
            native_rss::PROBE_SETTLE_FRAMES.to_string(),
        );
        put(
            &mut env,
            "PSIV_TAPE_PROBE_SAMPLES",
            native_rss::PROBE_SAMPLES.to_string(),
        );
        put(
            &mut env,
            "PSIV_TAPE_PROBE_EVERY",
            native_rss::PROBE_SAMPLE_EVERY.to_string(),
        );
        put(
            &mut env,
            "PSIV_TAPE_PROBE_TIMEOUT",
            native_rss::PROBE_TIMEOUT_FRAMES.to_string(),
        );
    }
    put(&mut env, "LIBGL_ALWAYS_SOFTWARE", "1".to_owned());
    if let Some(drop_at) = inputs.drop_pad_at {
        put(&mut env, "PSIV_TAPE_DROP_AT", drop_at.to_string());
    }

    Ok((env, removed_psiv_keys))
}

/// Standard headless Godot flags shared by headless native verifiers.
pub(crate) const HEADLESS_GODOT_FLAGS: &[&str] = &[
    "--headless",
    "--disable-render-loop",
    "--audio-driver",
    "Dummy",
    "--fixed-fps",
    "60",
];

/// Construct the Godot (or `xvfb-run -a` + Godot) command bound to `run_root`.
pub(crate) fn build_tape_godot_command(
    run_root: &RunRoot,
    config: &TapeRunConfig,
    rendered: bool,
    godot_log: &Path,
    driver_script: &Path,
) -> Result<GodotCommand, TapeError> {
    let mut options = GodotCommandOptions::new();
    let flags: &[&str] = if rendered {
        let xvfb_run: OsString = config
            .xvfb_run_bin
            .as_ref()
            .map(|p| p.as_os_str().to_os_string())
            .unwrap_or_else(|| OsString::from("xvfb-run"));
        options = options.with_prefix([xvfb_run, OsString::from("-a")]);
        &[
            "--display-driver",
            "x11",
            "--rendering-method",
            "gl_compatibility",
            "--rendering-driver",
            "opengl3",
            "--audio-driver",
            "Dummy",
            "--fixed-fps",
            "60",
        ]
    } else {
        HEADLESS_GODOT_FLAGS
    };
    let mut all_args: Vec<OsString> = flags.iter().map(OsString::from).collect();
    all_args.push(OsString::from("--log-file"));
    all_args.push(godot_log.as_os_str().to_os_string());
    all_args.push(OsString::from("--script"));
    all_args.push(driver_script.as_os_str().to_os_string());
    options = options.with_args(all_args);

    godot_command_for(run_root, config.godot.clone(), &options)
        .map_err(|error| TapeError::Runtime(error.to_string()))
}

/// Format stdout summary lines matching `tools/verify_native_tape.py` lines 572-605.
#[must_use]
pub fn format_tape_summary(outcome: &TapeOutcome) -> Vec<String> {
    let mut lines = Vec::new();
    let receipt = &outcome.receipt;
    if let Some(rss) = &receipt.rss {
        if rss.get("static_available") == Some(&Value::Bool(false)) {
            lines.push(
                "native tape: release-template memory coverage: counted Rust heap, Godot \
                 objects and cache ceilings; Godot static bytes and orphan monitor unavailable; \
                 RSS is diagnostic only"
                    .to_owned(),
            );
        }
        if let Some(rust_heap) = rss.get("rust_heap") {
            let bracket = &rss["bracket"];
            let bracket_status = if bracket["pass"].as_bool() == Some(true) {
                "PASS"
            } else {
                "FAIL"
            };
            let bracket_detail = if bracket.get("static_growth_mb").is_some() {
                let residual = bracket["residual_growth_mb"]
                    .as_f64()
                    .map(|v| format!("{v:+}"))
                    .unwrap_or_else(|| json_scalar(&bracket["residual_growth_mb"]));
                format!(
                    "end probe over start: Godot static +{} MB, live Rust +{} MB \
                     (RSS residual {residual} MB, not judged), objects +{}",
                    json_scalar(&bracket["static_growth_mb"]),
                    json_scalar(&bracket["rust_live_growth_mb"]),
                    json_scalar(&bracket["object_growth"]),
                )
            } else {
                bracket["reason"]
                    .as_str()
                    .unwrap_or("bracket failed")
                    .to_owned()
            };
            lines.push(format!(
                "native tape: RSS bracket {bracket_status}; {bracket_detail}"
            ));

            let rss_status = if rss["pass"].as_bool() == Some(true) {
                "PASS"
            } else {
                "FAIL"
            };
            let static_outside = if rss["godot_static"]["outside_caches"].as_bool() == Some(true) {
                ", outside caches"
            } else {
                ""
            };
            let objects_outside = if rss["objects"]["outside_caches"].as_bool() == Some(true) {
                ", outside caches"
            } else {
                ""
            };
            let maps_judged = rss["maps"].as_object().map_or(0, |m| m.len());
            let maps_unjudged = rss["maps_unjudged"].as_object().map_or(0, |m| m.len());
            lines.push(format!(
                "native tape: RSS {rss_status}; frames {}..{}: live Rust heap +{} MB; \
                 field floors over {} frames: Godot static +{} MB (map {}{static_outside}), \
                 objects +{} (map {}{objects_outside}), drift {} MB and {} objects; \
                 widest coverage gap {} frames (reported; limit {}); bounds {} MB, {} objects; \
                 {maps_judged} maps judged, {maps_unjudged} unjudged; RSS {} -> {} MB",
                json_scalar(&rss["baseline_frame"]),
                json_scalar(&rss["last_frame"]),
                json_scalar(&rust_heap["growth_mb"]),
                json_scalar(&rss["floor_frames"]),
                json_scalar(&rss["godot_static"]["growth_mb"]),
                json_scalar(&rss["godot_static"]["worst_map"]),
                json_scalar(&rss["objects"]["growth"]),
                json_scalar(&rss["objects"]["worst_map"]),
                json_scalar(&rss["static_drift"]["drift_mb"]),
                json_scalar(&rss["object_drift"]["drift"]),
                json_scalar(&rss["coverage"]["widest_gap_frames"]),
                json_scalar(&rss["gap_limit_frames"]),
                json_scalar(&rss["bound_mb"]),
                json_scalar(&rss["object_bound"]),
                json_scalar(&rss["rss_mb"]["baseline"]),
                json_scalar(&rss["rss_mb"]["last"]),
            ));
        } else {
            let reason = rss["reason"].as_str().unwrap_or("RSS check failed");
            lines.push(format!("native tape: RSS FAIL; {reason}"));
        }
    }
    for issue in &receipt.evidence_errors {
        lines.push(format!("native tape: {issue}"));
    }
    for leak in &receipt.exit_leaks {
        lines.push(format!("native tape: Godot reported at exit: {leak}"));
    }
    let verdict = if receipt.pass { "PASS" } else { "FAIL" };
    lines.push(format!(
        "native tape: {verdict}; {:.2}s; receipt={}",
        outcome.elapsed_s,
        outcome.receipt_path.display()
    ));
    lines
}

fn json_scalar(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "None".to_owned(),
        other => other.to_string(),
    }
}
