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
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use psiv_data::tape_replay::{
    CheckpointOutcome, ObservationOutcome, ReplayEndpoint, ReplayResult, TapeReplayReport,
    TapeReplayRequest, TapeStartKind,
};
use psiv_native_verify::sha256;
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const DEFAULT_ENDPOINT_MAP: u16 = 0x13;
const DEFAULT_ENDPOINT_CELL: [u16; 2] = [12, 34];
const DEFAULT_HANDOFF_TICK: u64 = 120;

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

    let mut observation_outcomes = Vec::with_capacity(request.observations.len());
    for obs in &request.observations {
        let mut state = Map::new();
        state.insert("map".to_owned(), json!(behavior.endpoint_map));
        state.insert("cell".to_owned(), json!(behavior.endpoint_cell));
        state.insert("tick".to_owned(), json!(DEFAULT_HANDOFF_TICK + obs.frame));
        state.insert("scene_active".to_owned(), json!(behavior.endpoint_scene));
        observation_outcomes.push(ObservationOutcome {
            label: obs.label.clone(),
            frame: obs.frame,
            state,
            capture: None,
            capture_file_sha256: None,
        });
    }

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
        graphics: None,
        dropped_pad_at: None,
    };

    if !behavior.skip_report {
        let report_path = out_dir.join("native.json");
        if let Some(raw) = &behavior.raw_report {
            fs::write(&report_path, raw).expect("write raw native.json");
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
            let mut encoded = serde_json::to_string_pretty(&value).expect("format native.json");
            encoded.push('\n');
            fs::write(&report_path, encoded).expect("write native.json");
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
