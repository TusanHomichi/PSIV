//! Pure-Rust synthetic Godot and `psiv-campaign` fixtures backed by the
//! integration-test binary itself (`#887`).
//!
//! Shared replay fixtures use tiny POSIX `/bin/sh` stubs that
//! answer `--version`, install optional `SIG_IGN` when stubborn, and `exec`
//! this test binary with stdout redirected to `/dev/null` so `libtest` never
//! leaks into `godot-run.log`. Genuine Linux `/proc/<pid>/maps` verification
//! runs a pipe-backed process executing the staged `/bin/sh` copy at the run
//! root's `libpsiv_godot.so`.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use psiv_native_verify::native_rss;
use psiv_native_verify::route::fnv1a64;
use psiv_native_verify::sha256;
use serde_json::{Map, Value, json};

use crate::replay::godot::{
    self, flag_value, map_library, non_empty_env, sh_single_quote, signal_godot_ready,
    spawn_orphan_if_requested, write_atomic,
};
use crate::replay::readiness::{signal_ready_fifo, wait_for_file_ready};
use crate::{LAUNCH_TIMEOUT, write_executable};

const FAKE_GODOT_ACTIVE_ENV: &str = "PSIV_ROUTE_TEST_FAKE_GODOT";
const FAKE_GODOT_ARGS_ENV: &str = "PSIV_ROUTE_TEST_FAKE_GODOT_ARGS";
const FAKE_CAMPAIGN_ACTIVE_ENV: &str = "PSIV_ROUTE_TEST_FAKE_CAMPAIGN";
const FAKE_CAMPAIGN_ARGS_ENV: &str = "PSIV_ROUTE_TEST_FAKE_CAMPAIGN_ARGS";

pub(crate) fn write_fake_godot_stub(path: &Path, version_suffix: &str, preamble: &str) -> PathBuf {
    godot::write_fake_godot_stub(
        path,
        version_suffix,
        preamble,
        FAKE_GODOT_ACTIVE_ENV,
        FAKE_GODOT_ARGS_ENV,
    )
}

pub(crate) fn setup_fake_godot(dir: &Path) -> PathBuf {
    write_fake_godot_stub(&dir.join("bin/fake-godot"), "synthetic", "")
}

pub(crate) fn setup_fake_campaign(dir: &Path) -> PathBuf {
    let bin = dir.join("bin/fake-psiv-campaign");
    let self_exe = std::env::current_exe().expect("current test executable");
    let self_exe_q = sh_single_quote(&self_exe.to_string_lossy());
    let script = format!(
        "#!/bin/sh\n\
         set -eu\n\
         sep=\"$(printf '\\037')\"\n\
         joined=''\n\
         first=1\n\
         for arg in \"$@\"; do\n\
           if [ \"$first\" -eq 1 ]; then\n\
             joined=\"$arg\"\n\
             first=0\n\
           else\n\
             joined=\"${{joined}}${{sep}}${{arg}}\"\n\
           fi\n\
         done\n\
         if [ \"${{FAKE_CAMPAIGN_STUBBORN:-0}}\" = '1' ]; then\n\
           trap '' TERM INT HUP\n\
         fi\n\
         export {FAKE_CAMPAIGN_ACTIVE_ENV}='1'\n\
         export {FAKE_CAMPAIGN_ARGS_ENV}=\"$joined\"\n\
         exec {self_exe_q} --exact fake_campaign_helper --nocapture >/dev/null\n"
    );
    write_executable(&bin, &script);
    bin
}

fn decode_joined_args(env_key: &str) -> Vec<String> {
    let Some(raw) = std::env::var_os(env_key) else {
        return Vec::new();
    };
    if raw.is_empty() {
        return Vec::new();
    }
    raw.as_bytes()
        .split(|&b| b == 0x1f)
        .map(|slice| String::from_utf8_lossy(slice).into_owned())
        .collect()
}

struct ParsedTapeHeader {
    start_kind: String,
    frames_declared: u64,
    source_fnv_hex: String,
}

/// Derive `start_kind`, `frames_declared`, and `source_fnv_hex` directly from
/// `PSIV_TAPE_FILE`, matching `TapeFeed` (`rust/psiv-godot/src/tape_feed.rs`).
fn parse_tape_header(tape_path: &Path) -> ParsedTapeHeader {
    let text = fs::read_to_string(tape_path)
        .unwrap_or_else(|err| panic!("read PSIV_TAPE_FILE {}: {err}", tape_path.display()));
    let mut lines = text.lines();
    let header = lines.next().expect("tape version header");
    assert_eq!(header.trim(), "psiv-tape 1", "unsupported tape header");
    let start_line = lines.next().expect("tape start line").trim();
    let (start_kind, source_fnv_hex) = if start_line == "start new-game" {
        ("new-game".to_owned(), String::new())
    } else if let Some(hex) = start_line.strip_prefix("start save ") {
        let trimmed = hex.trim();
        assert_eq!(
            trimmed.len(),
            16,
            "expected 16-hex save FNV in {start_line:?}"
        );
        ("save".to_owned(), trimmed.to_owned())
    } else {
        panic!("unexpected tape start line: {start_line:?}");
    };
    let frames_line = lines.next().expect("tape frames line").trim();
    let frames_declared: u64 = frames_line
        .strip_prefix("frames ")
        .expect("frames header")
        .trim()
        .parse()
        .expect("numeric frames header");
    ParsedTapeHeader {
        start_kind,
        frames_declared,
        source_fnv_hex,
    }
}

fn read_self_vm_rss_kb() -> i64 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| {
                let rest = line.strip_prefix("VmRSS:")?;
                rest.split_whitespace().next()?.parse::<i64>().ok()
            })
        })
        .filter(|&kb| kb > 0)
        .expect("read positive VmRSS from /proc/self/status")
        .max(4096)
}

fn build_real_rss_samples(consumed: u64, every: u64, rss_kb: i64) -> Value {
    let count = consumed / every;
    let static_kb = rss_kb / 4;
    let rust_live_bytes = (rss_kb - static_kb) * 1024;
    let mut rows = Vec::with_capacity(count as usize);
    for idx in 1..=count {
        rows.push(json!({
            "frame": every * idx,
            "elapsed_ms": 1000 * idx,
            "rss_kb": rss_kb,
            "static_kb": static_kb,
            "rust_live_bytes": rust_live_bytes,
            "objects": 2800,
            "map": 19,
            "activity": "field",
        }));
    }
    Value::Array(rows)
}

fn build_real_rss_probes(rss_kb: i64) -> Value {
    let settle = native_rss::PROBE_SETTLE_FRAMES;
    let every = native_rss::PROBE_SAMPLE_EVERY;
    let count = native_rss::PROBE_SAMPLES;
    let static_kb = rss_kb / 4;
    let rust_live_bytes = (rss_kb - static_kb) * 1024;
    let caches = json!({
        "battle_command_tiles": {
            "entries": 0.0,
            "textures": 0.0,
            "nodes": 0.0,
            "other_objects": 0.0,
            "bytes": 0.0,
            "ceiling": 100.0,
        }
    });
    let samples: Vec<Value> = (0..count)
        .map(|i| {
            json!({
                "frame": settle + every * ((i + 1) as i64),
                "rss_kb": rss_kb,
                "rust_live_bytes": rust_live_bytes,
                "static_kb": static_kb,
                "objects": 2800,
                "orphan_nodes": 0,
                "nodes": 30,
                "caches": caches,
                "activity": "field",
                "map": 19,
            })
        })
        .collect();
    let half = json!({
        "settled": true,
        "frames_waited": settle + 2000,
        "objects_per_texture": 2,
        "orphan_monitor_alive": true,
        "samples": samples,
    });
    json!({
        "start": half,
        "end": half,
    })
}

fn valid_viewport_png() -> Vec<u8> {
    psiv_pack::png::encode_rgb(1280, 800, &vec![64; 1280 * 800 * 3])
        .expect("encode valid 1280x800 PNG")
}

fn collect_observations() -> Vec<Value> {
    let Some(obs_file) = non_empty_env("PSIV_TAPE_OBSERVATIONS") else {
        return Vec::new();
    };
    let obs_dir = PathBuf::from(
        std::env::var_os("PSIV_TAPE_OBSERVATION_DIR").expect("PSIV_TAPE_OBSERVATION_DIR"),
    );
    let reqs: Vec<Value> =
        serde_json::from_str(&fs::read_to_string(&obs_file).expect("read PSIV_TAPE_OBSERVATIONS"))
            .expect("parse PSIV_TAPE_OBSERVATIONS");
    let mut out = Vec::with_capacity(reqs.len());
    for req in reqs {
        let label = req["label"].as_str().expect("observation label");
        let mut item = Map::new();
        item.insert("label".to_owned(), Value::String(label.to_owned()));
        item.insert("frame".to_owned(), req["frame"].clone());
        item.insert("state".to_owned(), json!({ "map": 19, "cell": [12, 34] }));
        if req.get("capture").and_then(Value::as_bool) == Some(true) {
            let img = obs_dir.join(format!("{label}.png"));
            let data = valid_viewport_png();
            fs::write(&img, &data).expect("write observation PNG");
            item.insert(
                "capture".to_owned(),
                Value::String(img.display().to_string()),
            );
            item.insert(
                "capture_file_sha256".to_owned(),
                Value::String(sha256(&data)),
            );
        }
        out.push(Value::Object(item));
    }
    out
}

fn collect_checkpoints() -> (Vec<Value>, bool) {
    let Some(cp_file) = non_empty_env("PSIV_TAPE_CHECKPOINTS") else {
        return (Vec::new(), true);
    };
    let specs: Vec<Value> =
        serde_json::from_str(&fs::read_to_string(&cp_file).expect("read PSIV_TAPE_CHECKPOINTS"))
            .expect("parse PSIV_TAPE_CHECKPOINTS");
    let match_spec: Option<Vec<bool>> = non_empty_env("FAKE_CHECKPOINT_MATCHES")
        .map(|raw| raw.split(',').map(|tok| tok.trim() == "1").collect());
    let count = match_spec
        .as_ref()
        .map_or(specs.len(), |v| v.len().min(specs.len()));
    let mut all_ok = count == specs.len();
    let mut results = Vec::with_capacity(count);
    for (idx, spec) in specs.iter().take(count).enumerate() {
        let ok = match_spec.as_ref().is_none_or(|v| v[idx]);
        if !ok {
            all_ok = false;
        }
        let expect_save = spec["expect_save"]
            .as_str()
            .expect("checkpoint expect_save path");
        let snapshot_hash = if ok {
            sha256(&fs::read(expect_save).expect("read checkpoint expect_save"))
        } else {
            sha256(b"mismatched-checkpoint")
        };
        let mut entry = json!({
            "label": spec["label"],
            "frame": spec["frame"],
            "elapsed_ms": 100 * (idx as u64 + 1),
            "match": ok,
            "snapshot_sha256": snapshot_hash,
        });
        if !ok {
            entry["first_differing_byte"] = json!(44);
            entry["divergent_snapshot"] = json!(format!(
                "slot.divergence-{}",
                spec["label"].as_str().unwrap()
            ));
        }
        results.push(entry);
    }
    (results, all_ok)
}

pub(crate) fn run_fake_godot_helper_if_requested() {
    if std::env::var_os(FAKE_GODOT_ACTIVE_ENV).is_none() {
        return;
    }

    let argv = decode_joined_args(FAKE_GODOT_ARGS_ENV);
    let holder = map_library(&argv);

    let project = flag_value(&argv, "--path").map(PathBuf::from);
    if let Some(godot_log) = flag_value(&argv, "--log-file") {
        let leak = std::env::var("FAKE_GODOT_LOG_TEXT").unwrap_or_default();
        fs::write(godot_log, leak).expect("write godot log");
    }

    if let Some(env_dump) = non_empty_env("FAKE_ENV_DUMP") {
        let env_map: BTreeMap<String, String> = std::env::vars()
            .filter(|(k, _)| !matches!(k.as_str(), FAKE_GODOT_ACTIVE_ENV | FAKE_GODOT_ARGS_ENV))
            .collect();
        let payload = json!({
            "argv": argv,
            "env": env_map,
        });
        fs::write(env_dump, payload.to_string()).expect("write env dump");
    }

    if let Some(inv_log) = non_empty_env("FAKE_GODOT_INVOCATION_LOG") {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(inv_log)
            .expect("open invocation log");
        let pack = std::env::var("PSIV_RUNTIME_PACK").unwrap_or_default();
        let src = std::env::var("PSIV_TAPE_SOURCE_SAVE").unwrap_or_default();
        let lib_path = project
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.join("rust/target/debug/libpsiv_godot.so"));
        let lib = lib_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let pack_sha = (!pack.is_empty())
            .then(|| fs::read(Path::new(&pack).join("manifest.json")).ok())
            .flatten()
            .map(|bytes| sha256(&bytes))
            .unwrap_or_default();
        let lib_sha = lib_path
            .as_ref()
            .and_then(|p| fs::read(p).ok())
            .map(|bytes| sha256(&bytes))
            .unwrap_or_default();
        let _ = writeln!(
            f,
            "pack={pack}|src={src}|lib={lib}|pack_sha={pack_sha}|lib_sha={lib_sha}"
        );
    }

    let tape_path = PathBuf::from(std::env::var_os("PSIV_TAPE_FILE").expect("PSIV_TAPE_FILE"));
    let parsed_tape = parse_tape_header(&tape_path);
    let stop_at = non_empty_env("PSIV_TAPE_STOP_AT").map(|raw| {
        let limit: u64 = raw.parse().expect("parse PSIV_TAPE_STOP_AT");
        assert!(
            limit >= 1 && limit <= parsed_tape.frames_declared,
            "PSIV_TAPE_STOP_AT {limit} out of tape bounds {}",
            parsed_tape.frames_declared
        );
        limit
    });
    let consumed = stop_at.unwrap_or(parsed_tape.frames_declared);

    // Optional probe-slot copy verification when --rss-bound-mb is active.
    let probe_slot_active = non_empty_env("PSIV_TAPE_PROBE_SLOT").is_some();
    if let Some(probe_slot) = non_empty_env("PSIV_TAPE_PROBE_SLOT") {
        let slot_idx: u32 = probe_slot.parse().expect("numeric probe slot");
        let save_dir = PathBuf::from(std::env::var_os("PSIV_SAVE_DIR").expect("PSIV_SAVE_DIR"));
        let copied = save_dir.join(format!("slot_{}.sram", slot_idx + 1));
        let copied_bytes = fs::read(&copied)
            .unwrap_or_else(|err| panic!("missing probe save copy at {}: {err}", copied.display()));
        if let Some(expected_sha) = non_empty_env("PSIV_TAPE_PROBE_SHA256") {
            assert_eq!(
                sha256(&copied_bytes),
                expected_sha,
                "probe copy SHA mismatch"
            );
        }
    }

    // Source save verification for save-start tapes (matches native_tape.gd).
    let source_save = non_empty_env("PSIV_TAPE_SOURCE_SAVE");
    let source_bytes_len = match parsed_tape.start_kind.as_str() {
        "save" => {
            let src_path = source_save
                .as_deref()
                .expect("save-start tape requires PSIV_TAPE_SOURCE_SAVE");
            let src_bytes = fs::read(src_path).expect("read PSIV_TAPE_SOURCE_SAVE");
            let actual_fnv = format!("{:016x}", fnv1a64(&src_bytes));
            assert_eq!(
                actual_fnv, parsed_tape.source_fnv_hex,
                "source save FNV mismatch against tape header"
            );
            let save_dir = PathBuf::from(std::env::var_os("PSIV_SAVE_DIR").expect("PSIV_SAVE_DIR"));
            let target = save_dir.join("slot_1.sram");
            if !target.exists() {
                fs::write(&target, &src_bytes).expect("copy source save into isolated slot");
            }
            if std::env::var("FAKE_TOUCH_SOURCE_SAVE").as_deref() == Ok("1") {
                fs::write(src_path, b"tampered-source-save").expect("tamper source save");
            }
            Some(src_bytes.len())
        }
        "new-game" => {
            assert!(
                source_save.is_none(),
                "new-game tape must not set PSIV_TAPE_SOURCE_SAVE"
            );
            None
        }
        other => panic!("unexpected start_kind: {other}"),
    };

    // Optional live slot write (ordinary camp SAVE).
    if let Ok(live_bytes) = std::env::var("FAKE_WRITE_LIVE_SLOT") {
        let save_dir = PathBuf::from(std::env::var_os("PSIV_SAVE_DIR").expect("PSIV_SAVE_DIR"));
        let live_name =
            non_empty_env("PSIV_TAPE_PROBE_RUN_SLOT").unwrap_or_else(|| "slot_1.sram".to_owned());
        fs::write(save_dir.join(live_name), live_bytes.as_bytes()).expect("write live slot");
    }

    // Write snapshot matching expected save by default, or failing for a named chapter/bytes.
    let expect_save = non_empty_env("PSIV_TAPE_EXPECT_SAVE");
    let fail_chapter = non_empty_env("FAKE_FAIL_CHAPTER").unwrap_or_default();
    let expected_bytes = expect_save
        .as_deref()
        .filter(|path| Path::new(path).is_file())
        .map(|path| fs::read(path).expect("read PSIV_TAPE_EXPECT_SAVE"));
    let mut snap_bytes = if let Ok(custom) = std::env::var("FAKE_SNAPSHOT_BYTES") {
        custom.into_bytes()
    } else if let Some(bytes) = expected_bytes.as_ref() {
        bytes.clone()
    } else {
        b"synthetic-slot".to_vec()
    };
    if !fail_chapter.is_empty()
        && expect_save
            .as_deref()
            .is_some_and(|path| path.contains(&fail_chapter))
    {
        snap_bytes = b"mismatched-snapshot".to_vec();
    }
    let snapshot_out =
        PathBuf::from(std::env::var_os("PSIV_TAPE_SNAPSHOT_OUT").expect("PSIV_TAPE_SNAPSHOT_OUT"));
    fs::write(&snapshot_out, &snap_bytes).expect("write PSIV_TAPE_SNAPSHOT_OUT");

    let obs_results = collect_observations();
    let (cp_results, checkpoints_ok) = collect_checkpoints();

    let report_path =
        PathBuf::from(std::env::var_os("PSIV_TAPE_REPORT").expect("PSIV_TAPE_REPORT"));
    let report_mode = std::env::var("FAKE_REPORT_MODE").unwrap_or_else(|_| "normal".to_owned());
    if report_mode == "truncated" {
        fs::write(&report_path, r#"{"result": "pass", "partial": [1, "#)
            .expect("write truncated report");
    } else if let Ok(raw) = std::env::var("FAKE_RAW_REPORT") {
        fs::write(&report_path, raw).expect("write FAKE_RAW_REPORT");
    } else {
        let default_result = if checkpoints_ok { "pass" } else { "fail" };
        let result =
            std::env::var("FAKE_REPORT_RESULT").unwrap_or_else(|_| default_result.to_owned());
        let mut report = Map::new();
        report.insert("result".to_owned(), Value::String(result));
        report.insert("start_kind".to_owned(), json!(parsed_tape.start_kind));
        report.insert(
            "frames_declared".to_owned(),
            json!(parsed_tape.frames_declared.to_string()),
        );
        report.insert(
            "source_fnv_hex".to_owned(),
            json!(parsed_tape.source_fnv_hex),
        );
        if let Some(limit) = stop_at {
            report.insert("frames_limit".to_owned(), json!(limit));
        }
        report.insert("frames_consumed".to_owned(), json!(consumed));
        report.insert("post_stop_session_frames".to_owned(), json!(consumed));
        report.insert("snapshot_bytes".to_owned(), json!(snap_bytes.len()));
        if let Some(bytes) = expected_bytes.as_ref()
            && *bytes == snap_bytes
        {
            report.insert("snapshot_matches_chapter".to_owned(), json!(true));
        }
        report.insert(
            "endpoint".to_owned(),
            json!({ "map": 19, "cell": [12, 34] }),
        );
        if let Some(drop_raw) = non_empty_env("PSIV_TAPE_DROP_AT") {
            let drop_at: i64 = drop_raw.parse().expect("parse PSIV_TAPE_DROP_AT");
            report.insert("dropped_pad_at".to_owned(), json!(drop_at));
        }
        if let Some(src_len) = source_bytes_len {
            report.insert("source_hash_verified_before_copy".to_owned(), json!(true));
            report.insert("source_copied".to_owned(), json!(true));
            report.insert("source_bytes".to_owned(), json!(src_len));
        } else {
            report.insert("source_copied".to_owned(), json!(false));
        }
        let acks: Value = if let Some(acks_raw) = non_empty_env("FAKE_CAMP_SAVE_ACKS") {
            serde_json::from_str(&acks_raw).expect("parse FAKE_CAMP_SAVE_ACKS")
        } else {
            json!([0, 0, 0])
        };
        report.insert("camp_save_acks".to_owned(), acks);
        if !obs_results.is_empty() {
            report.insert("observations".to_owned(), Value::Array(obs_results));
        }
        if !cp_results.is_empty() {
            report.insert("checkpoints".to_owned(), Value::Array(cp_results));
        }
        let rss_every = non_empty_env("PSIV_TAPE_RSS_EVERY")
            .map(|raw| raw.parse::<u64>().expect("parse PSIV_TAPE_RSS_EVERY"));
        let real_rss_kb = if rss_every.is_some() || probe_slot_active {
            Some(read_self_vm_rss_kb())
        } else {
            None
        };
        if let Some(samples_raw) = non_empty_env("FAKE_RSS_SAMPLES") {
            report.insert(
                "rss_samples".to_owned(),
                serde_json::from_str(&samples_raw).expect("parse FAKE_RSS_SAMPLES"),
            );
        } else if let Some(every) = rss_every {
            report.insert(
                "rss_samples".to_owned(),
                build_real_rss_samples(consumed, every, real_rss_kb.unwrap()),
            );
        }
        if let Some(probes_raw) = non_empty_env("FAKE_RSS_PROBES") {
            report.insert(
                "rss_probes".to_owned(),
                serde_json::from_str(&probes_raw).expect("parse FAKE_RSS_PROBES"),
            );
        } else if probe_slot_active {
            report.insert(
                "rss_probes".to_owned(),
                build_real_rss_probes(real_rss_kb.unwrap()),
            );
        }
        if let Some(override_raw) = non_empty_env("FAKE_REPORT_OVERRIDE") {
            let overrides: Map<String, Value> =
                serde_json::from_str(&override_raw).expect("parse FAKE_REPORT_OVERRIDE");
            report.extend(overrides);
        }
        fs::write(&report_path, Value::Object(report).to_string()).expect("write native report");
    }

    spawn_orphan_if_requested();

    signal_godot_ready();

    if std::env::var("FAKE_HOLD_FOREVER").as_deref() == Ok("1") {
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    let hold_ms: u64 = std::env::var("FAKE_HOLD_MS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(250);
    if hold_ms > 0 {
        std::thread::sleep(Duration::from_millis(hold_ms));
    }

    if let Some(mut active) = holder {
        active.close();
    }
    let code: i32 = std::env::var("FAKE_EXIT_CODE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    std::process::exit(code);
}

pub(crate) fn run_fake_campaign_helper_if_requested() {
    if std::env::var_os(FAKE_CAMPAIGN_ACTIVE_ENV).is_none() {
        return;
    }
    let args = decode_joined_args(FAKE_CAMPAIGN_ARGS_ENV);
    if let Some(log_path) = non_empty_env("FAKE_CAMPAIGN_LOG") {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
            .expect("open campaign log");
        let _ = writeln!(f, "{}", args.join(" "));
    }

    if let Some(orphan_cmd) = non_empty_env("FAKE_CAMPAIGN_ORPHAN_CMD") {
        let status = Command::new("/bin/sh")
            .args(["-c", &orphan_cmd])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("spawn campaign orphan");
        assert!(status.success(), "campaign orphan spawn failed: {status}");
        if let Some(pid_file) = non_empty_env("FAKE_CAMPAIGN_ORPHAN_PID_FILE") {
            let path = PathBuf::from(pid_file);
            assert!(
                wait_for_file_ready(&path, LAUNCH_TIMEOUT),
                "campaign orphan pid file never appeared: {}",
                path.display()
            );
        }
    }

    let self_pid_line = format!("{}\n", std::process::id());
    if let Some(ready_fifo) = non_empty_env("FAKE_CAMPAIGN_READY_FIFO") {
        signal_ready_fifo(Path::new(&ready_fifo), &self_pid_line);
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }
    if let Some(ready) = non_empty_env("FAKE_CAMPAIGN_HOLD_READY") {
        write_atomic(Path::new(&ready), &self_pid_line);
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    let exit_code: i32 = std::env::var("FAKE_CAMPAIGN_EXIT_CODE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if exit_code != 0 {
        if let Ok(err) = std::env::var("FAKE_CAMPAIGN_STDERR") {
            eprintln!("{err}");
        }
        std::process::exit(exit_code);
    }

    assert_eq!(args.len(), 4, "expected save-probe-tape <save> <tape> 0");
    assert_eq!(args[0], "save-probe-tape");
    assert_eq!(args[3], "0");
    let save_bytes = fs::read(&args[1]).expect("read save for probe tape");
    let fnv = fnv1a64(&save_bytes);
    let tape_text = format!("psiv-tape 1\nstart save {fnv:016x}\nframes 0\npads\n");
    fs::write(&args[2], tape_text).expect("write probe.tape");
    if let Some(kind) = non_empty_env("FAKE_CAMPAIGN_SWAP") {
        let chapter = Path::new(&args[2]).parent().unwrap();
        let source_key = match chapter.file_name().unwrap().to_str().unwrap() {
            "00-academy" => std::process::exit(0),
            "01-holt" => "FAKE_CAMPAIGN_SWAP_ALT",
            "02-rune-dorin" => "FAKE_CAMPAIGN_SWAP_RESTORE",
            other => panic!("unexpected chapter {other}"),
        };
        let out = chapter.parent().and_then(Path::parent).unwrap();
        let target = out.join("run-root").join(match kind.as_str() {
            "library" => "rust/target/debug/libpsiv_godot.so",
            "pack" => "runtime-pack/manifest.json",
            other => panic!("unknown probe input {other}"),
        });
        // Never mutate linked checkout files. Replace only the named copy in
        // the route's private snapshot, between synchronous tape cuts.
        assert!(target.is_file());
        let tmp = target.with_extension("probe-swap");
        fs::copy(non_empty_env(source_key).unwrap(), &tmp).unwrap();
        fs::rename(tmp, target).unwrap();
    }
    std::process::exit(0);
}
