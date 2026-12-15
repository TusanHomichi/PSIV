//! Pure-Rust synthetic Godot fixture for `flash-attack` integration tests (`#887`).
//!
//! A minimal POSIX `/bin/sh` stub answers `--version`, prints any configured
//! `*-run.log` bytes, optionally installs `SIG_IGN` when `FAKE_STUBBORN=1`, and
//! `exec`s this compiled integration-test binary with stdout redirected to
//! `/dev/null` so `libtest`'s runner banner never leaks into `*-run.log`.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use psiv_native_verify::flash_attack::{DRIVER_RELATIVE_PATH, RECEIPTS_RELATIVE_PATH};
use psiv_native_verify::run_root::sha256_file;
use serde_json::{Value, json};

#[cfg(target_os = "linux")]
use crate::replay::godot::{
    flag_value, non_empty_env, signal_godot_ready, spawn_orphan_if_requested,
};
#[cfg(not(target_os = "linux"))]
use crate::{TEST_GODOT_VERSION, write_executable};

const HELPER_ENV: &str = "FAKE_FLASH_GODOT_HELPER";
const ARGV_ENV: &str = "FAKE_FLASH_GODOT_ARGV";

pub(crate) fn write_fake_godot_stub(path: &Path, version_suffix: &str, preamble: &str) -> PathBuf {
    let full_preamble = format!(
        "if [ -n \"${{FAKE_RUN_LOG_TEXT:-}}\" ]; then\n  printf '%s' \"$FAKE_RUN_LOG_TEXT\"\nfi\n{preamble}"
    );
    #[cfg(target_os = "linux")]
    {
        crate::replay::godot::write_fake_godot_stub(
            path,
            version_suffix,
            &full_preamble,
            HELPER_ENV,
            ARGV_ENV,
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        write_unix_fake_godot_stub(path, version_suffix, &full_preamble)
    }
}

#[cfg(not(target_os = "linux"))]
fn sh_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

#[cfg(not(target_os = "linux"))]
fn write_unix_fake_godot_stub(path: &Path, version_suffix: &str, preamble: &str) -> PathBuf {
    let self_exe = std::env::current_exe().expect("current test executable");
    let self_exe_q = sh_single_quote(&self_exe.to_string_lossy());
    let version_line = format!("{TEST_GODOT_VERSION}.stable.official.{version_suffix}");
    let version_q = sh_single_quote(&version_line);
    let script = format!(
        "#!/bin/sh\n\
         set -eu\n\
         if [ \"$#\" -eq 1 ] && [ \"$1\" = '--version' ]; then\n\
           printf '%s\\n' {version_q}\n\
           exit 0\n\
         fi\n\
         {preamble}\n\
         sep=\"$(printf '\\037')\"\n\
         joined=\"$0\"\n\
         for arg in \"$@\"; do\n\
           joined=\"${{joined}}${{sep}}${{arg}}\"\n\
         done\n\
         if [ \"${{FAKE_STUBBORN:-0}}\" = '1' ]; then\n\
           trap '' TERM INT HUP\n\
         fi\n\
         export {HELPER_ENV}='1'\n\
         export {ARGV_ENV}=\"$joined\"\n\
         exec {self_exe_q} --exact fake_godot_helper --nocapture >/dev/null\n"
    );
    write_executable(path, &script);
    path.to_path_buf()
}

pub(crate) fn setup_fake_godot(dir: &Path) -> PathBuf {
    write_fake_godot_stub(&dir.join("bin/fake-godot"), "fake", "")
}

/// Self-helper entrypoint invoked via `exec <test-bin> --exact fake_godot_helper --nocapture`.
pub(crate) fn run_fake_godot_helper_if_requested() {
    if std::env::var_os(HELPER_ENV).is_none() {
        return;
    }

    let argv = decode_argv();
    let formation = std::env::var("PSIV_DEBUG_BATTLE_FORMATION").unwrap_or_default();

    if let Some(godot_log) = flag_value(&argv, "--log-file") {
        let log_text = std::env::var("FAKE_GODOT_LOG_TEXT").unwrap_or_default();
        fs::write(godot_log, log_text).expect("write fake godot --log-file");
    }

    if let Some(trace_dir) = non_empty_env("FAKE_TRACE_DIR") {
        let trace_dir = PathBuf::from(trace_dir);
        fs::create_dir_all(&trace_dir).expect("create FAKE_TRACE_DIR");
        let env: BTreeMap<String, String> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .filter(|(k, _)| !matches!(k.as_str(), HELPER_ENV | ARGV_ENV))
            .collect();
        let driver_text = flag_value(&argv, "--script")
            .and_then(|p| fs::read_to_string(p).ok())
            .unwrap_or_default();
        let pack_manifest = non_empty_env("PSIV_RUNTIME_PACK")
            .and_then(|p| fs::read_to_string(Path::new(&p).join("manifest.json")).ok())
            .unwrap_or_default();
        let library_sha256 = flag_value(&argv, "--path")
            .and_then(|proj| {
                let lib = Path::new(proj)
                    .parent()?
                    .join("rust/target/debug/libpsiv_godot.so");
                sha256_file(&lib).ok()
            })
            .unwrap_or_default();
        let save_dir = PathBuf::from(std::env::var_os("PSIV_SAVE_DIR").expect("PSIV_SAVE_DIR"));
        let mut saves_before: Vec<String> = fs::read_dir(&save_dir)
            .expect("read PSIV_SAVE_DIR")
            .map(|entry| {
                entry
                    .expect("save dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        saves_before.sort();
        fs::write(save_dir.join("case-wrote.sram"), b"case-save").expect("write case save marker");

        let payload = serde_json::to_string_pretty(&json!({
            "argv": argv,
            "env": env,
            "driver_text": driver_text,
            "pack_manifest": pack_manifest,
            "library_sha256": library_sha256,
            "saves_before": saves_before,
        }))
        .expect("serialize trace");
        fs::write(
            trace_dir.join(format!("formation-{formation}.json")),
            payload,
        )
        .expect("write trace json");
    }

    if let Some(mutate_formation) = non_empty_env("FAKE_MUTATE_ON_FORMATION")
        && formation == mutate_formation
    {
        let checkout_root = PathBuf::from(
            std::env::var_os("FAKE_MUTATE_CHECKOUT_ROOT").expect("FAKE_MUTATE_CHECKOUT_ROOT"),
        );
        fs::write(
            checkout_root.join(DRIVER_RELATIVE_PATH),
            "# mutated driver mid-run\n",
        )
        .expect("mutate checkout driver");
        fs::write(
            checkout_root.join(RECEIPTS_RELATIVE_PATH),
            "{\"format_version\":1,\"receipts\":[{\"routine_offset\":\"0x999999\",\"enemy_ids\":[999]}]}\n",
        )
        .expect("mutate checkout receipts");
        fs::write(
            checkout_root.join("rust/target/debug/libpsiv_godot.so"),
            b"mutated library bytes",
        )
        .expect("mutate checkout library");
        let pack_link = checkout_root.join("runtime-pack");
        let v2_pack = checkout_root
            .parent()
            .expect("checkout parent")
            .join("packs/v2");
        fs::remove_file(&pack_link).expect("unlink checkout runtime-pack");
        std::os::unix::fs::symlink(&v2_pack, &pack_link).expect("relink runtime-pack to v2");
    }

    let report_mode = std::env::var("FAKE_REPORT_MODE").unwrap_or_else(|_| "pass".to_owned());
    let report_path =
        PathBuf::from(std::env::var_os("PSIV_FLASH_REPORT").expect("PSIV_FLASH_REPORT"));
    match report_mode.as_str() {
        "stale-next" if formation == "13" => {}
        "pass" | "stale-next" => {
            let enemy_id = match formation.as_str() {
                "13" => 56,
                _ => 14,
            };
            let report = passing_report_for(enemy_id);
            fs::write(
                &report_path,
                serde_json::to_string_pretty(&report).expect("encode passing report"),
            )
            .expect("write passing report");
            if report_mode == "stale-next" {
                fs::copy(
                    &report_path,
                    report_path.with_file_name("sand-newt-report.json"),
                )
                .expect("plant stale next report");
            }
        }
        "sheet" => {
            let report = sheet_report();
            fs::write(
                &report_path,
                serde_json::to_string_pretty(&report).expect("encode sheet report"),
            )
            .expect("write sheet report");
        }
        "truncated" => {
            fs::write(&report_path, r#"{"complete": true, "attacks": ["#)
                .expect("write truncated report");
        }
        "non_object" => {
            fs::write(&report_path, "[1, 2, 3]").expect("write non-object report");
        }
        "symlink" => {
            let target = report_path
                .parent()
                .expect("report parent")
                .join("real-target.json");
            let report = passing_report_for(14);
            fs::write(
                &target,
                serde_json::to_string_pretty(&report).expect("encode target report"),
            )
            .expect("write symlink target report");
            std::os::unix::fs::symlink(&target, &report_path).expect("create symlink report");
        }
        "none" => {}
        other => panic!("unsupported FAKE_REPORT_MODE: {other:?}"),
    }

    #[cfg(target_os = "linux")]
    spawn_orphan_if_requested();

    let grandchild = non_empty_env("FAKE_GRAND_PID_FILE").map(|grand_pid_file| {
        let path = PathBuf::from(grand_pid_file);
        let trap = if std::env::var("FAKE_STUBBORN").as_deref() == Ok("1") {
            "trap '' TERM INT HUP;"
        } else {
            ""
        };
        spawn_sh_sleeper(&path, trap)
    });

    signal_godot_ready();

    if let Some(mut child) = grandchild {
        let _ = child.wait();
    }

    if non_empty_env("FAKE_HOLD_FOREVER").is_some() {
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    let exit_code: i32 = std::env::var("FAKE_EXIT_CODE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    std::process::exit(exit_code);
}

fn passing_report_for(enemy_id: i64) -> Value {
    json!({
        "complete": true,
        "reason": "",
        "orphan_monitor_alive": true,
        "idle": [
            {"fighter": 6.0, "enemy_id": enemy_id as f64, "attack": null, "tint": [255.0, 255.0, 255.0, 255.0], "children": 0.0},
            {"fighter": 7.0, "enemy_id": enemy_id as f64, "attack": null, "tint": [255.0, 255.0, 255.0, 255.0], "children": 0.0}
        ],
        "attacks": [
            {"tick": 152, "fighter": 6, "enemy_id": enemy_id, "attack": "flash", "tint": [255, 224, 224, 255], "children": 0, "orphans": 0},
            {"tick": 224, "fighter": 7, "enemy_id": enemy_id, "attack": "flash", "tint": [255, 224, 224, 255], "children": 0, "orphans": 0},
            {"tick": 524, "fighter": 7, "enemy_id": enemy_id, "attack": "flash", "tint": [255, 224, 224, 255], "children": 0, "orphans": 0}
        ],
        "orphans_battle_start": 0,
        "orphans_max": 0,
        "orphans_end": 0,
        "final": [
            {"fighter": 6.0, "enemy_id": enemy_id as f64, "attack": null, "tint": [255.0, 255.0, 255.0, 255.0], "children": 0.0},
            {"fighter": 7.0, "enemy_id": enemy_id as f64, "attack": null, "tint": [255.0, 255.0, 255.0, 255.0], "children": 0.0}
        ]
    })
}

fn sheet_report() -> Value {
    let atk = json!({
        "tick": 188,
        "fighter": 6,
        "enemy_id": 10,
        "attack": "sheet",
        "tint": [255, 255, 255, 255],
        "children": 2,
        "orphans": 0
    });
    json!({
        "complete": true,
        "reason": "",
        "orphan_monitor_alive": true,
        "idle": [
            {"fighter": 6, "enemy_id": 10, "attack": null, "tint": [255, 255, 255, 255], "children": 0},
            {"fighter": 7, "enemy_id": 10, "attack": null, "tint": [255, 255, 255, 255], "children": 0}
        ],
        "attacks": [atk.clone(), atk.clone(), atk],
        "orphans_battle_start": 0,
        "orphans_max": 0,
        "orphans_end": 0,
        "final": [
            {"fighter": 6, "enemy_id": 10, "attack": null, "tint": [255, 255, 255, 255], "children": 0},
            {"fighter": 7, "enemy_id": 10, "attack": null, "tint": [255, 255, 255, 255], "children": 0}
        ]
    })
}

#[cfg(not(target_os = "linux"))]
fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

#[cfg(not(target_os = "linux"))]
fn flag_value<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    argv.get(1..)
        .unwrap_or_default()
        .windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
}

#[cfg(not(target_os = "linux"))]
fn signal_godot_ready() {
    if let Some(ready_file) = non_empty_env("FAKE_READY_FILE") {
        let path = Path::new(&ready_file);
        let mut tmp = path.as_os_str().to_os_string();
        tmp.push(".tmp");
        let tmp_path = PathBuf::from(tmp);
        fs::write(&tmp_path, format!("{}\n", std::process::id())).expect("write atomic temp file");
        fs::rename(&tmp_path, path).expect("rename atomic temp file");
    }
}

fn decode_argv() -> Vec<String> {
    let Some(raw) = std::env::var_os(ARGV_ENV) else {
        return Vec::new();
    };
    raw.as_bytes()
        .split(|&b| b == 0x1f)
        .map(|slice| String::from_utf8_lossy(slice).into_owned())
        .collect()
}

fn spawn_sh_sleeper(pid_file: &Path, trap_prefix: &str) -> Child {
    let script = format!(
        "{trap_prefix} printf '%s\\n' \"$$\" > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"; \
         printf '%s\\n' \"$$\"; exec >/dev/null; while true; do sleep 60; done"
    );
    let mut child = Command::new("/bin/sh")
        .args(["-c", &script, "_"])
        .arg(pid_file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn sleeper child");
    let stdout = child.stdout.take().expect("piped sleeper stdout");
    let mut line = String::new();
    BufReader::new(stdout)
        .read_line(&mut line)
        .expect("read sleeper ready pid");
    let _: u32 = line
        .trim()
        .parse()
        .unwrap_or_else(|err| panic!("parse sleeper pid {line:?}: {err}"));
    child
}
