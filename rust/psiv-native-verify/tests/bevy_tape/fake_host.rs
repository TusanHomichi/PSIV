//! Pure-Rust synthetic Bevy tape host backed by the integration-test binary
//! itself (`#887`).
//!
//! Each generated `--bevy-host` executable is a tiny `/bin/sh` wrapper that
//! uses only shell builtins and an absolute `exec` path so it functions even
//! if the verifier clears `PATH` and every non-essential environment variable.
//! The helper records the exact `argv`, incoming `PSIV_*` and display keys,
//! and pre-created `--out` / `PSIV_SAVE_DIR` directory states before decoding
//! `psiv_data::tape_replay::TapeReplayRequest` and emitting a real
//! `psiv_data::tape_replay::TapeReplayReport` with configurable negative-control
//! mutations.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use psiv_data::capture::{
    BEVY_BACKEND_NAME, BEVY_LIVE_PLANES_PATH, BEVY_REQUIRED_ADAPTER_BACKEND,
    BEVY_REQUIRED_ADAPTER_DEVICE_TYPE, BevyAdapterReceipt, CaptureEntryReceipt, CaptureReceipt,
};
use psiv_data::tape_replay::{
    CheckpointOutcome, ObservationOutcome, ReplayEndpoint, ReplayResult, TapeReplayReport,
    TapeReplayRequest, TapeStartKind,
};
use psiv_native_verify::sha256;
use psiv_pack::png::encode_rgb;
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const DEFAULT_ENDPOINT_MAP: u16 = 0x13;
const DEFAULT_ENDPOINT_CELL: [u16; 2] = [12, 34];
const DEFAULT_HANDOFF_TICK: u64 = 120;
const RETAIL_WIDTH: u32 = 320;
const RETAIL_HEIGHT: u32 = 224;

const HELPER_ENV: &str = "_BEVY_TEST_HOST_HELPER";
const CFG_ENV: &str = "_BEVY_TEST_HOST_CFG";
const RECORD_ENV: &str = "_BEVY_TEST_HOST_RECORD";
const ARGV_ENV: &str = "_BEVY_TEST_HOST_ARGV";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HostBehavior {
    pub snapshot_bytes: Option<Vec<u8>>,
    pub skip_snapshot: bool,
    pub truncate_snapshot_to: Option<usize>,
    pub symlink_snapshot_target: Option<PathBuf>,
    pub write_live_slot: Option<Vec<u8>>,
    pub camp_save_acks: Option<[u64; 3]>,
    pub endpoint_map: u16,
    pub endpoint_cell: [u16; 2],
    pub endpoint_scene: bool,
    pub skip_checkpoint_indices: Vec<usize>,
    pub swap_checkpoint: Option<(usize, Vec<u8>)>,
    pub truncate_checkpoint: Option<(usize, usize)>,
    pub symlink_checkpoint: Option<(usize, PathBuf)>,
    pub skip_report: bool,
    pub raw_report: Option<String>,
    pub report_patch: Option<Map<String, Value>>,
    pub remove_report_keys: Vec<String>,
    pub mutate_paths: Vec<PathBuf>,
    #[serde(default)]
    pub write_files: Vec<(PathBuf, Vec<u8>)>,
    #[serde(default)]
    pub invocation_log: Option<PathBuf>,
    #[serde(default)]
    pub fail_from_save_substring: Option<String>,
    #[serde(default)]
    pub report_mismatch_checkpoint: Option<usize>,
    #[serde(default)]
    pub omit_checkpoints_from: Option<usize>,
    #[serde(default)]
    pub symlink_observations_dir: Option<PathBuf>,
    #[serde(default)]
    pub plant_observation_files: Vec<(String, Vec<u8>)>,
    #[serde(default)]
    pub symlink_observation_png: Option<(usize, PathBuf)>,
    #[serde(default)]
    pub substitute_observation_png: Option<(usize, Vec<u8>)>,
    #[serde(default)]
    pub replace_observation_pngs: Vec<(usize, Vec<u8>, Option<String>)>,
    #[serde(default)]
    pub truncate_observation_png: Option<(usize, usize)>,
    #[serde(default)]
    pub redirect_observations_root: Option<PathBuf>,
    #[serde(default)]
    pub distinct_same_frame_captures: bool,
    #[serde(default)]
    pub graphics_source_save: Option<psiv_data::capture::CaptureSave>,
    #[serde(default)]
    pub drop_last_graphics_capture: bool,
    #[serde(default)]
    pub duplicate_last_graphics_capture: bool,
    #[serde(default)]
    pub report_pointer_patches: Vec<(String, Value)>,
    #[serde(default)]
    pub observation_state_extras: BTreeMap<String, Map<String, Value>>,
    pub exit_code: i32,
}

impl Default for HostBehavior {
    fn default() -> Self {
        Self {
            snapshot_bytes: None,
            skip_snapshot: false,
            truncate_snapshot_to: None,
            symlink_snapshot_target: None,
            write_live_slot: None,
            camp_save_acks: None,
            endpoint_map: DEFAULT_ENDPOINT_MAP,
            endpoint_cell: DEFAULT_ENDPOINT_CELL,
            endpoint_scene: false,
            skip_checkpoint_indices: Vec::new(),
            swap_checkpoint: None,
            truncate_checkpoint: None,
            symlink_checkpoint: None,
            skip_report: false,
            raw_report: None,
            report_patch: None,
            remove_report_keys: Vec::new(),
            mutate_paths: Vec::new(),
            write_files: Vec::new(),
            invocation_log: None,
            fail_from_save_substring: None,
            report_mismatch_checkpoint: None,
            omit_checkpoints_from: None,
            symlink_observations_dir: None,
            plant_observation_files: Vec::new(),
            symlink_observation_png: None,
            substitute_observation_png: None,
            replace_observation_pngs: Vec::new(),
            truncate_observation_png: None,
            redirect_observations_root: None,
            distinct_same_frame_captures: false,
            graphics_source_save: None,
            drop_last_graphics_capture: false,
            duplicate_last_graphics_capture: false,
            report_pointer_patches: Vec::new(),
            observation_state_extras: BTreeMap::new(),
            exit_code: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HostInvocationRecord {
    #[serde(default)]
    pub pid: u32,
    pub argv: Vec<String>,
    pub psiv_env: BTreeMap<String, String>,
    pub display_env: Option<String>,
    pub wayland_display_env: Option<String>,
    pub out_dir_was_empty: Option<bool>,
    pub out_dir_mode: Option<u32>,
    pub save_dir_was_empty: Option<bool>,
    pub save_dir_mode: Option<u32>,
}

pub(crate) fn write_fake_bevy_host(
    dir: &Path,
    name: &str,
    behavior: &HostBehavior,
) -> (PathBuf, PathBuf) {
    let cfg_path = dir.join(format!("host-{name}.cfg.json"));
    let record_path = dir.join(format!("host-{name}.record.json"));
    let bin_path = dir.join(format!("bin/fake-bevy-{name}"));

    fs::write(
        &cfg_path,
        serde_json::to_string_pretty(behavior).expect("serialize HostBehavior"),
    )
    .expect("write HostBehavior");

    let self_exe = std::env::current_exe().expect("current test executable");
    let script = format!(
        "#!/bin/sh\n\
         set -eu\n\
         sep='\x1f'\n\
         joined=\"$0\"\n\
         for arg in \"$@\"; do\n\
           joined=\"${{joined}}${{sep}}${{arg}}\"\n\
         done\n\
         export {HELPER_ENV}='1'\n\
         export {CFG_ENV}={cfg}\n\
         export {RECORD_ENV}={record}\n\
         export {ARGV_ENV}=\"$joined\"\n\
         exec {exe} --exact fake_bevy_host_helper --nocapture >/dev/null\n",
        cfg = sh_single_quote(&cfg_path.to_string_lossy()),
        record = sh_single_quote(&record_path.to_string_lossy()),
        exe = sh_single_quote(&self_exe.to_string_lossy()),
    );
    write_executable(&bin_path, &script);
    (bin_path, record_path)
}

pub(crate) fn run_if_requested() {
    if std::env::var_os(HELPER_ENV).is_none() {
        return;
    }

    let argv = decode_argv();
    let cfg_path = PathBuf::from(std::env::var_os(CFG_ENV).expect("missing host cfg env"));
    let record_path = PathBuf::from(std::env::var_os(RECORD_ENV).expect("missing host record env"));

    let behavior: HostBehavior =
        serde_json::from_str(&fs::read_to_string(&cfg_path).expect("read host cfg"))
            .expect("parse host cfg");

    let psiv_env: BTreeMap<String, String> = std::env::vars()
        .filter(|(k, _)| k.starts_with("PSIV_"))
        .collect();
    let display_env = std::env::var("DISPLAY").ok();
    let wayland_display_env = std::env::var("WAYLAND_DISPLAY").ok();

    let request_path = flag_value(&argv, "--request").map(PathBuf::from);
    let out_dir = flag_value(&argv, "--out").map(PathBuf::from);
    let save_dir = psiv_env.get("PSIV_SAVE_DIR").map(PathBuf::from);

    let (out_dir_was_empty, out_dir_mode) = out_dir
        .as_deref()
        .and_then(inspect_dir)
        .map_or((None, None), |(empty, mode)| (Some(empty), Some(mode)));
    let (save_dir_was_empty, save_dir_mode) = save_dir
        .as_deref()
        .and_then(inspect_dir)
        .map_or((None, None), |(empty, mode)| (Some(empty), Some(mode)));

    let record = HostInvocationRecord {
        pid: std::process::id(),
        argv: argv.clone(),
        psiv_env,
        display_env,
        wayland_display_env,
        out_dir_was_empty,
        out_dir_mode,
        save_dir_was_empty,
        save_dir_mode,
    };
    fs::write(
        &record_path,
        serde_json::to_string_pretty(&record).expect("serialize HostInvocationRecord"),
    )
    .expect("write HostInvocationRecord");
    if let Some(log_path) = &behavior.invocation_log {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
            .expect("open HostInvocationRecord log");
        let line = serde_json::to_string(&record).expect("serialize HostInvocationRecord line");
        writeln!(file, "{line}").expect("append HostInvocationRecord line");
    }

    let request_path = request_path.expect("host invoked without --request");
    let out_dir = out_dir.expect("host invoked without --out");
    let save_dir = save_dir.expect("host invoked without PSIV_SAVE_DIR");

    let req_text = fs::read_to_string(&request_path).expect("read --request JSON");
    let request: TapeReplayRequest =
        serde_json::from_str(&req_text).expect("parse strict TapeReplayRequest");

    let tape_canon = fs::canonicalize(&request.tape).expect("canonicalize request tape");
    let tape_utf8 = tape_canon
        .to_str()
        .expect("UTF-8 canonical tape path")
        .to_owned();
    let tape_text = fs::read_to_string(&tape_canon).expect("read request tape");
    let tape = Tape::parse(&tape_text).expect("parse request tape");
    let frames_declared = tape.pads.len() as u64;
    let target_frames = request.stop_at.unwrap_or(frames_declared);

    let (start_kind, source_fnv_hex, source_hash_verified_before_copy, source_copied, source_bytes) =
        match &tape.start {
            TapeStart::NewGame => (TapeStartKind::NewGame, String::new(), None, false, None),
            TapeStart::Save { hash } => {
                let src_path = request
                    .from_save
                    .as_ref()
                    .expect("save-start request requires from_save");
                let bytes = fs::read(src_path).expect("read from_save");
                assert_eq!(fnv1a64(&bytes), *hash, "source save FNV mismatch");
                if behavior.write_live_slot.is_none() {
                    fs::write(save_dir.join("slot_1.sram"), &bytes)
                        .expect("copy source save into PSIV_SAVE_DIR");
                }
                (
                    TapeStartKind::Save,
                    format!("{hash:016x}"),
                    Some(true),
                    true,
                    Some(bytes.len()),
                )
            }
        };

    if let Some(live_bytes) = &behavior.write_live_slot {
        fs::write(save_dir.join("slot_1.sram"), live_bytes).expect("write live slot_1.sram");
    }

    let mut checkpoint_outcomes = Vec::with_capacity(request.checkpoints.len());
    for (index, spec) in request.checkpoints.iter().enumerate() {
        if let Some(omit_from) = behavior.omit_checkpoints_from
            && index >= omit_from
        {
            break;
        }
        let expected = fs::read(&spec.expect_save).expect("read checkpoint expect_save");
        let expected_sha = sha256(&expected);
        let cp_path = out_dir.join(format!("checkpoint-{index}.sram"));
        if behavior.report_mismatch_checkpoint == Some(index) {
            let wrong = b"mismatched-checkpoint-bytes";
            if !behavior.skip_checkpoint_indices.contains(&index) {
                fs::write(&cp_path, wrong).expect("write mismatched checkpoint file");
            }
            checkpoint_outcomes.push(CheckpointOutcome {
                label: spec.label.clone(),
                frame: spec.frame,
                elapsed_ms: (index as u64 + 1) * 100,
                snapshot_bytes: wrong.len(),
                expected_bytes: expected.len(),
                snapshot_sha256: sha256(wrong),
                matched: false,
                first_differing_byte: Some(44),
                divergent_snapshot: Some(format!("slot.divergence-{}", spec.label)),
            });
            continue;
        }
        if !behavior.skip_checkpoint_indices.contains(&index) {
            if let Some((sym_idx, target)) = &behavior.symlink_checkpoint
                && *sym_idx == index
            {
                symlink(target, &cp_path).expect("symlink checkpoint file");
            } else if let Some((swap_idx, bytes)) = &behavior.swap_checkpoint
                && *swap_idx == index
            {
                fs::write(&cp_path, bytes).expect("write swapped checkpoint file");
            } else if let Some((trunc_idx, len)) = behavior.truncate_checkpoint
                && trunc_idx == index
            {
                fs::write(&cp_path, &expected[..len.min(expected.len())])
                    .expect("write truncated checkpoint file");
            } else {
                fs::write(&cp_path, &expected).expect("write checkpoint file");
            }
        }
        checkpoint_outcomes.push(CheckpointOutcome {
            label: spec.label.clone(),
            frame: spec.frame,
            elapsed_ms: (index as u64 + 1) * 100,
            snapshot_bytes: expected.len(),
            expected_bytes: expected.len(),
            snapshot_sha256: expected_sha,
            matched: true,
            first_differing_byte: None,
            divergent_snapshot: None,
        });
    }

    let has_captures = request
        .observations
        .iter()
        .any(|obs| obs.capture == Some(true));

    // The real host publishes paths below a canonical output root.
    let physical = out_dir.canonicalize().expect("resolve the host output");
    let graphics_root = behavior
        .redirect_observations_root
        .as_deref()
        .unwrap_or(&physical);
    let observations_dir = graphics_root.join("observations");
    if let Some(redirect) = &behavior.redirect_observations_root
        && (has_captures || behavior.symlink_observations_dir.is_some())
    {
        fs::create_dir_all(redirect).expect("create redirected observations root");
    }
    if let Some(target) = &behavior.symlink_observations_dir {
        fs::create_dir_all(target).expect("create symlinked observations target dir");
        symlink(target, &observations_dir).expect("symlink observations dir");
    } else if has_captures {
        create_private_dir(&observations_dir);
    }

    let state_report_str = graphics_root
        .join("native.json")
        .to_str()
        .expect("UTF-8 native.json path")
        .to_owned();

    let mut observation_outcomes = Vec::with_capacity(request.observations.len());
    let mut capture_records = Vec::new();
    let mut readbacks: u64 = 0;
    let mut last_capture: Option<(u64, Vec<u8>, String)> = None;
    let mut capture_index: usize = 0;

    for obs in &request.observations {
        let tick = DEFAULT_HANDOFF_TICK + obs.frame;
        let mut state = Map::new();
        state.insert("map".to_owned(), json!(behavior.endpoint_map));
        state.insert("cell".to_owned(), json!(behavior.endpoint_cell));
        state.insert("tick".to_owned(), json!(tick));
        state.insert("scene_active".to_owned(), json!(behavior.endpoint_scene));
        if let Some(extras) = behavior.observation_state_extras.get(&obs.label) {
            for (key, value) in extras {
                state.insert(key.clone(), value.clone());
            }
        }

        let (capture, capture_file_sha256) = if obs.capture == Some(true) {
            let idx = capture_index;
            capture_index += 1;

            let (mut png_bytes, mut rgb_sha) = match &last_capture {
                Some((prev_frame, prev_png, prev_rgb_sha))
                    if *prev_frame == obs.frame && !behavior.distinct_same_frame_captures =>
                {
                    (prev_png.clone(), prev_rgb_sha.clone())
                }
                _ => {
                    let is_same_frame = last_capture
                        .as_ref()
                        .is_some_and(|(prev_frame, _, _)| *prev_frame == obs.frame);
                    if !is_same_frame {
                        readbacks += 1;
                    }
                    let variant = if behavior.distinct_same_frame_captures {
                        idx
                    } else {
                        0
                    };
                    let rgb = render_frame_rgb(obs.frame, variant);
                    let rgb_sha = sha256(&rgb);
                    let png = encode_rgb(RETAIL_WIDTH, RETAIL_HEIGHT, &rgb)
                        .expect("encode 320x224 RGB24 PNG");
                    last_capture = Some((obs.frame, png.clone(), rgb_sha.clone()));
                    (png, rgb_sha)
                }
            };

            let shot_path = observations_dir.join(format!("{}.png", obs.label));
            let shot_str = shot_path
                .to_str()
                .expect("UTF-8 observation shot path")
                .to_owned();

            let mut file_sha = sha256(&png_bytes);
            if let Some((sym_idx, target)) = &behavior.symlink_observation_png
                && *sym_idx == idx
            {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).expect("create symlink png parent");
                }
                fs::write(target, &png_bytes).expect("write symlink target png");
                symlink(target, &shot_path).expect("symlink observation png");
            } else if let Some((sub_idx, replacement)) = &behavior.substitute_observation_png
                && *sub_idx == idx
            {
                fs::write(&shot_path, replacement).expect("write substituted observation png");
            } else if let Some((_, replacement, new_rgb_sha)) = behavior
                .replace_observation_pngs
                .iter()
                .find(|(rep_idx, _, _)| *rep_idx == idx)
            {
                png_bytes = replacement.clone();
                file_sha = sha256(&png_bytes);
                if let Some(rgb) = new_rgb_sha {
                    rgb_sha = rgb.clone();
                }
                fs::write(&shot_path, &png_bytes).expect("write replaced observation png");
            } else if let Some((trunc_idx, len)) = behavior.truncate_observation_png
                && trunc_idx == idx
            {
                png_bytes.truncate(len.min(png_bytes.len()));
                file_sha = sha256(&png_bytes);
                fs::write(&shot_path, &png_bytes).expect("write truncated observation png");
            } else {
                fs::write(&shot_path, &png_bytes).expect("write observation png");
            }

            capture_records.push(CaptureEntryReceipt {
                tick,
                shot: shot_str.clone(),
                state: Some(state_report_str.clone()),
                rgb_sha256: rgb_sha,
            });
            (Some(shot_str), Some(file_sha))
        } else {
            (None, None)
        };

        observation_outcomes.push(ObservationOutcome {
            label: obs.label.clone(),
            frame: obs.frame,
            state,
            capture,
            capture_file_sha256,
        });
    }

    if !behavior.plant_observation_files.is_empty() {
        let local_obs_dir = out_dir.join("observations");
        if !local_obs_dir.exists() {
            create_private_dir(&local_obs_dir);
        }
        for (name, bytes) in &behavior.plant_observation_files {
            fs::write(local_obs_dir.join(name), bytes).expect("plant observation file");
        }
    }

    let graphics = if has_captures {
        if behavior.drop_last_graphics_capture {
            capture_records.pop();
        }
        if behavior.duplicate_last_graphics_capture
            && let Some(last) = capture_records.last().cloned()
        {
            capture_records.push(last);
        }
        Some(CaptureReceipt {
            backend: BEVY_BACKEND_NAME.to_owned(),
            path: BEVY_LIVE_PLANES_PATH.to_owned(),
            adapter: default_bevy_adapter(),
            source_save: behavior.graphics_source_save.clone(),
            captures: capture_records,
            readbacks,
        })
    } else {
        None
    };

    let expected_snap_bytes = request
        .expect_save
        .as_ref()
        .map(|p| fs::read(p).expect("read expect_save"));
    let mut snap_bytes = if let Some(custom) = &behavior.snapshot_bytes {
        custom.clone()
    } else if let Some(expected) = &expected_snap_bytes {
        expected.clone()
    } else if let Some(src) = &request.from_save {
        fs::read(src).expect("read from_save for snapshot")
    } else {
        b"synthetic-default-slot-snapshot!".to_vec()
    };
    if let Some(needle) = &behavior.fail_from_save_substring
        && request
            .from_save
            .as_deref()
            .and_then(Path::to_str)
            .is_some_and(|path| path.contains(needle.as_str()))
    {
        snap_bytes = b"mismatched-continue-snapshot".to_vec();
    }
    let reported_snapshot_len = expected_snap_bytes
        .as_ref()
        .map_or(snap_bytes.len(), Vec::len);

    let snapshot_path = out_dir.join("slot_1.snapshot.sram");
    if !behavior.skip_snapshot {
        if let Some(target) = &behavior.symlink_snapshot_target {
            symlink(target, &snapshot_path).expect("symlink snapshot file");
        } else if let Some(len) = behavior.truncate_snapshot_to {
            fs::write(&snapshot_path, &snap_bytes[..len.min(snap_bytes.len())])
                .expect("write truncated snapshot");
        } else {
            fs::write(&snapshot_path, &snap_bytes).expect("write snapshot");
        }
    }

    for path in &behavior.mutate_paths {
        fs::write(path, b"mutated-during-replay").expect("mutate input file during replay");
    }
    for (path, bytes) in &behavior.write_files {
        fs::write(path, bytes).expect("write configured host file");
    }

    let (
        first_gameplay_shell_tick,
        first_gameplay_session_frame,
        first_pad,
        last_pad,
        stop_shell_tick,
    ) = if target_frames == 0 {
        (None, None, None, None, None)
    } else {
        (
            Some(DEFAULT_HANDOFF_TICK + 1),
            Some(1),
            tape.pads.first().copied(),
            tape.pads.get((target_frames - 1) as usize).copied(),
            Some(DEFAULT_HANDOFF_TICK + target_frames),
        )
    };

    let camp_save_acks = behavior.camp_save_acks.unwrap_or_else(|| {
        if behavior.write_live_slot.is_some() || request.require_save_slot == Some(0) {
            [1, 0, 0]
        } else {
            [0, 0, 0]
        }
    });

    let endpoint = ReplayEndpoint {
        map: behavior.endpoint_map,
        cell: behavior.endpoint_cell,
        title: false,
        scene: behavior.endpoint_scene,
    };
    let endpoint_line = format!(
        "map {} cell [{}, {}]",
        endpoint.map, endpoint.cell[0], endpoint.cell[1]
    );

    let report = TapeReplayReport {
        tape: tape_utf8,
        result: ReplayResult::Pass,
        error: None,
        start_kind: Some(start_kind),
        frames_declared: Some(frames_declared),
        frames_limit: request.stop_at,
        frames_consumed: Some(target_frames),
        source_fnv_hex: Some(source_fnv_hex),
        source_hash_verified_before_copy,
        source_copied,
        source_bytes,
        title_input_edges: Some(4),
        title_handoff_shell_tick: Some(DEFAULT_HANDOFF_TICK),
        first_gameplay_shell_tick,
        first_gameplay_session_frame,
        first_pad,
        last_pad,
        stop_shell_tick,
        post_stop_callbacks_checked: Some(2),
        post_stop_session_frames: Some(target_frames),
        camp_save_acks: Some(camp_save_acks),
        snapshot_bytes: Some(reported_snapshot_len),
        snapshot_matches_chapter: request.expect_save.as_ref().map(|_| true),
        endpoint: Some(endpoint),
        endpoint_line: Some(endpoint_line),
        checkpoints_declared: (!request.checkpoints.is_empty())
            .then_some(request.checkpoints.len()),
        checkpoints: (!checkpoint_outcomes.is_empty()).then_some(checkpoint_outcomes),
        observations: (!observation_outcomes.is_empty()).then_some(observation_outcomes),
        graphics,
        dropped_pad_at: None,
    };

    if !behavior.skip_report {
        let report_path = out_dir.join("native.json");
        let encoded = if let Some(raw) = &behavior.raw_report {
            raw.clone()
        } else {
            let mut value = serde_json::to_value(&report).expect("encode TapeReplayReport");
            let obj = value.as_object_mut().expect("report JSON object");
            for key in &behavior.remove_report_keys {
                obj.remove(key);
            }
            if let Some(patch) = &behavior.report_patch {
                for (k, v) in patch {
                    obj.insert(k.clone(), v.clone());
                }
            }
            for (pointer, replacement) in &behavior.report_pointer_patches {
                let slot = value
                    .pointer_mut(pointer)
                    .unwrap_or_else(|| panic!("report pointer {pointer:?} not found"));
                *slot = replacement.clone();
            }
            let mut encoded = serde_json::to_string_pretty(&value).expect("format native.json");
            encoded.push('\n');
            encoded
        };
        fs::write(&report_path, &encoded).expect("write native.json");
        if let Some(redirect) = &behavior.redirect_observations_root {
            fs::write(redirect.join("native.json"), &encoded)
                .expect("write redirected native.json");
        }
    }

    std::process::exit(behavior.exit_code);
}

fn decode_argv() -> Vec<String> {
    let Some(raw) = std::env::var_os(ARGV_ENV) else {
        return Vec::new();
    };
    let full: Vec<String> = raw
        .as_bytes()
        .split(|&b| b == 0x1f)
        .map(|slice| String::from_utf8_lossy(slice).into_owned())
        .collect();
    full.get(1..).unwrap_or_default().to_vec()
}

fn flag_value<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    argv.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
}

fn inspect_dir(path: &Path) -> Option<(bool, u32)> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_dir() {
        return None;
    }
    let empty = fs::read_dir(path).ok()?.next().is_none();
    Some((empty, meta.permissions().mode() & 0o777))
}

fn sh_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn write_executable(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fake host parent dir");
    }
    fs::write(path, body).expect("write fake host script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x fake host");
}

fn create_private_dir(path: &Path) {
    fs::DirBuilder::new()
        .mode(0o700)
        .create(path)
        .expect("create private 0700 directory");
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .expect("chmod 0700 private directory");
}

fn default_bevy_adapter() -> BevyAdapterReceipt {
    BevyAdapterReceipt {
        name: "llvmpipe (LLVM 19.1.7, 256 bits)".to_owned(),
        backend: BEVY_REQUIRED_ADAPTER_BACKEND.to_owned(),
        device_type: BEVY_REQUIRED_ADAPTER_DEVICE_TYPE.to_owned(),
        driver: "llvmpipe".to_owned(),
        driver_info: "Mesa 25.0.0 (LLVM 19.1.7)".to_owned(),
    }
}

pub(crate) fn render_frame_rgb(frame: u64, variant: usize) -> Vec<u8> {
    let seed = frame.wrapping_add((variant as u64).wrapping_mul(17));
    let color = [
        ((seed.wrapping_mul(37).wrapping_add(19)) & 0xff) as u8,
        ((seed.wrapping_mul(73).wrapping_add(41)) & 0xff) as u8,
        ((seed.wrapping_mul(113).wrapping_add(83)) & 0xff) as u8,
    ];
    let pixel_count = (RETAIL_WIDTH as usize) * (RETAIL_HEIGHT as usize);
    let mut pixels = Vec::with_capacity(pixel_count * 3);
    for _ in 0..pixel_count {
        pixels.extend_from_slice(&color);
    }
    pixels
}
