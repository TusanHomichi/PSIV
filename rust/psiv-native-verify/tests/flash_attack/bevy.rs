//! Hermetic CLI, end-to-end admission, receipt provenance, and negative-control
//! tests for `psiv-native-verify flash-attack --backend bevy` (`#887`).

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use psiv_native_verify::certification::{
    BEVY_HOST_ENV, CaptureBackendKind, GATE_BINARY_ENV, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV,
    HEAVY_LOCK_SLOTS_ENV,
};
use psiv_native_verify::flash_attack::{
    DRIVER_RELATIVE_PATH, FlashAttackAction, parse_flash_attack_args,
};
use psiv_native_verify::run_root::sha256_file;
use psiv_native_verify::sha256;
use psiv_pack::png::encode_rgb;
use serde_json::{Value, json};

use crate::{FlashAttackFixture, read_receipt, write_executable};

const HELPER_ENV: &str = "FAKE_FLASH_BEVY_HELPER";
const ARGV_ENV: &str = "FAKE_FLASH_BEVY_ARGV";
const RETAIL_W: u32 = 320;
const RETAIL_H: u32 = 224;

fn sh_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn write_fake_bevy_host(path: &Path) -> PathBuf {
    let self_exe = std::env::current_exe().expect("current test executable");
    let self_exe_q = sh_single_quote(&self_exe.to_string_lossy());
    let script = format!(
        "#!/bin/sh\n\
         set -eu\n\
         sep=\"$(printf '\\037')\"\n\
         joined=\"$0\"\n\
         for arg in \"$@\"; do\n\
           joined=\"${{joined}}${{sep}}${{arg}}\"\n\
         done\n\
         export {HELPER_ENV}='1'\n\
         export {ARGV_ENV}=\"$joined\"\n\
         exec {self_exe_q} --exact fake_bevy_helper --nocapture >/dev/null\n"
    );
    write_executable(path, &script);
    path.to_path_buf()
}

fn decode_argv() -> Vec<String> {
    let raw = std::env::var_os(ARGV_ENV).expect("FAKE_FLASH_BEVY_ARGV");
    raw.as_bytes()
        .split(|b| *b == 0x1F)
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

fn flag_value<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    argv.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].as_str())
}

fn solid_rgb_png(r: u8, g: u8, b: u8) -> (Vec<u8>, String, String) {
    let mut pixels = Vec::with_capacity((RETAIL_W as usize) * (RETAIL_H as usize) * 3);
    for _ in 0..(RETAIL_W as usize) * (RETAIL_H as usize) {
        pixels.extend_from_slice(&[r, g, b]);
    }
    let png = encode_rgb(RETAIL_W, RETAIL_H, &pixels).expect("encode 320x224 RGB24 PNG");
    let rgb_sha = sha256(&pixels);
    let file_sha = sha256(&png);
    (png, rgb_sha, file_sha)
}

fn make_body(fighter: i64, enemy_id: i64, attack: Value, tint: [i64; 4]) -> Value {
    json!({
        "fighter": fighter,
        "enemy_id": enemy_id,
        "attack": attack,
        "attack_elapsed": Value::Null,
        "tint": tint,
        "children": 0,
    })
}

fn make_attack(tick: i64, fighter: i64, enemy_id: i64, kind: &str, tint: [i64; 4]) -> Value {
    json!({
        "tick": tick,
        "fighter": fighter,
        "enemy_id": enemy_id,
        "attack": kind,
        "tint": tint,
        "children": 0,
    })
}

/// Self-helper entrypoint invoked by `write_fake_bevy_host`.
pub(crate) fn run_fake_bevy_helper_if_requested() {
    if std::env::var_os(HELPER_ENV).is_none() {
        return;
    }

    let argv = decode_argv();
    let mode = std::env::var("FAKE_BEVY_MODE").unwrap_or_else(|_| "pass".to_owned());
    let pack = PathBuf::from(flag_value(&argv, "--pack").expect("--pack"));
    let scratch = PathBuf::from(flag_value(&argv, "--scratch").expect("--scratch"));
    let formation = flag_value(&argv, "--formation").expect("--formation");
    let attacks_wanted: usize = flag_value(&argv, "--attacks")
        .expect("--attacks")
        .parse()
        .expect("numeric --attacks");

    if let Some(trace_dir) = std::env::var_os("FAKE_BEVY_TRACE_DIR") {
        let trace_dir = PathBuf::from(trace_dir);
        fs::create_dir_all(&trace_dir).expect("create FAKE_BEVY_TRACE_DIR");
        let env: std::collections::BTreeMap<String, String> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .filter(|(k, _)| !matches!(k.as_str(), HELPER_ENV | ARGV_ENV))
            .collect();
        let payload = serde_json::to_string_pretty(&json!({
            "argv": argv,
            "env": env,
            "pack": pack,
            "scratch": scratch,
        }))
        .expect("serialize bevy trace");
        fs::write(trace_dir.join(format!("{formation}.json")), payload).expect("write bevy trace");
    }

    if mode == "timeout" {
        std::thread::sleep(std::time::Duration::from_secs(30));
        return;
    }

    if mode == "mutate-pack" {
        let manifest = pack.join("manifest.json");
        fs::write(&manifest, b"mutated runtime pack").expect("mutate runtime pack");
    }

    let out_dir = if mode == "symlink-case-dir" {
        scratch.with_file_name(format!(
            "{}-symlink-target",
            scratch.file_name().unwrap().to_string_lossy()
        ))
    } else {
        scratch.clone()
    };

    fs::create_dir_all(&out_dir).expect("create scratch dir");
    let saves = out_dir.join("saves");
    fs::create_dir(&saves).expect("create scratch/saves");
    fs::set_permissions(&saves, fs::Permissions::from_mode(0o700)).expect("chmod 0700 saves");
    if mode == "non-empty-saves" {
        fs::write(saves.join("slot_1.sram"), b"unexpected-save").expect("plant save");
    }

    let (idle_png, idle_rgb_sha, idle_file_sha) = solid_rgb_png(12, 24, 36);
    let (mut flash_png, flash_rgb_sha, mut flash_file_sha) = solid_rgb_png(255, 224, 224);
    if mode == "corrupt-flash-pixels" {
        let (bad_png, _, bad_file_sha) = solid_rgb_png(1, 2, 3);
        flash_png = bad_png;
        flash_file_sha = bad_file_sha;
    }

    fs::write(out_dir.join("idle.png"), &idle_png).expect("write idle.png");
    fs::write(out_dir.join("flash.png"), &flash_png).expect("write flash.png");
    fs::write(out_dir.join("final.png"), &idle_png).expect("write final.png");

    let enemy_id = if formation == "0x013" { 56 } else { 14 };
    let white = [255, 255, 255, 255];
    let pink = [255, 224, 224, 255];
    let idle = json!([
        make_body(6, enemy_id, Value::Null, white),
        make_body(7, enemy_id, Value::Null, white),
    ]);
    let mut attacks = Vec::new();
    for i in 0..attacks_wanted.max(3) {
        let tick = 100 + (i as i64) * 90;
        let fighter = if i % 2 == 0 { 6 } else { 7 };
        let kind = if mode == "sheet-attack" && i == 0 {
            "sheet"
        } else {
            "flash"
        };
        let tint = if mode == "untinted-flash" && i == 0 {
            white
        } else {
            pink
        };
        attacks.push(make_attack(tick, fighter, enemy_id, kind, tint));
    }

    let device_type = if mode == "discrete-gpu" {
        "DiscreteGpu"
    } else {
        "Cpu"
    };
    let mut report = json!({
        "host": "bevy",
        "formation": formation,
        "complete": true,
        "reason": "",
        "telemetry_flat": true,
        "adapter": {
            "name": "llvmpipe",
            "backend": "Vulkan",
            "device_type": device_type,
            "driver": "llvmpipe",
            "driver_info": "Mesa 26.1.8",
        },
        "idle": idle,
        "attacks": attacks,
        "final": idle,
        "captures": {
            "idle": {
                "label": "idle",
                "rgb_sha256": idle_rgb_sha,
                "capture_file_sha256": idle_file_sha,
            },
            "flash": {
                "label": "flash",
                "rgb_sha256": flash_rgb_sha,
                "capture_file_sha256": flash_file_sha,
            },
            "final": {
                "label": "final",
                "rgb_sha256": idle_rgb_sha,
                "capture_file_sha256": idle_file_sha,
            },
        },
    });
    if mode == "spoof-orphans" {
        report
            .as_object_mut()
            .unwrap()
            .insert("orphan_monitor_alive".to_owned(), json!(true));
    }

    fs::write(
        out_dir.join("report.json"),
        serde_json::to_vec_pretty(&report).expect("encode report.json"),
    )
    .expect("write report.json");
    if mode == "symlink-case-dir" {
        std::os::unix::fs::symlink(&out_dir, &scratch).expect("symlink case scratch");
    }
}

fn canonical_dir(path: &Path) -> PathBuf {
    fs::canonicalize(path).expect("canonicalize test directory")
}

fn bevy_base_command(fixture: &FlashAttackFixture) -> Command {
    let source = canonical_dir(&fixture.checkout.source);
    let home = canonical_dir(&fixture.checkout.home);
    let dir = canonical_dir(&fixture.checkout.dir);
    let mut cmd = Command::new(crate::BIN);
    cmd.arg("flash-attack")
        .arg("--root")
        .arg(&source)
        .arg("--gate-bin")
        .arg(&fixture.gate_bin)
        .arg("--backend")
        .arg("bevy")
        .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
        .env("HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", home.join("gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", &dir)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .env_remove(HEAVY_LOCK_CLASS_ENV)
        .env_remove(HEAVY_LOCK_SLOTS_ENV)
        .env_remove(GATE_BINARY_ENV)
        .env_remove(BEVY_HOST_ENV);
    cmd
}

fn bevy_command(fixture: &FlashAttackFixture, host: &Path) -> Command {
    let mut cmd = bevy_base_command(fixture);
    cmd.arg("--bevy-host").arg(host);
    cmd
}

#[test]
fn bevy_backend_cli_validation_enforces_flag_contracts() {
    let parsed = parse_flash_attack_args(&[
        "--backend".to_owned(),
        "bevy".to_owned(),
        "--bevy-host".to_owned(),
        "/tmp/psiv-bevy-preview".to_owned(),
    ])
    .expect("parse --backend bevy");
    let FlashAttackAction::Run(args) = parsed else {
        panic!("expected Run action");
    };
    assert_eq!(args.backend, CaptureBackendKind::Bevy);
    assert_eq!(
        args.bevy_host.as_deref(),
        Some(Path::new("/tmp/psiv-bevy-preview"))
    );

    let missing_backend = parse_flash_attack_args(&[
        "--bevy-host".to_owned(),
        "/tmp/psiv-bevy-preview".to_owned(),
    ])
    .expect_err("refuse --bevy-host on godot");
    assert!(missing_backend.contains("--bevy-host requires --backend bevy"));

    for bad in [
        vec!["--backend", "bevy", "--cargo-bin", "/bin/true"],
        vec!["--backend", "bevy", "--exit-leaks-bin", "/bin/true"],
        vec!["--backend", "unknown"],
        vec!["--backend", "bevy", "--backend", "godot"],
        vec!["--backend", "bevy", "--case", "receipt.json=12"],
        vec!["--backend", "bevy", "--case", "bevy-capture-in-progress=12"],
    ] {
        let vec_args: Vec<String> = bad.into_iter().map(str::to_owned).collect();
        assert!(parse_flash_attack_args(&vec_args).is_err(), "{vec_args:?}");
    }

    let help = Command::new(crate::BIN)
        .args(["flash-attack", "--help"])
        .output()
        .expect("flash-attack --help");
    assert!(help.status.success());
    let help_stdout = String::from_utf8_lossy(&help.stdout);
    assert!(help_stdout.contains("--backend NAME"), "{help_stdout}");
    assert!(help_stdout.contains("--bevy-host PATH"), "{help_stdout}");

    let fixture = FlashAttackFixture::new("flash-bevy-cli-preflight");
    let mut bare = bevy_base_command(&fixture);
    let out = bare.output().expect("missing bevy host");
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("requires --bevy-host"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!fixture.gate_log.exists());
}

#[test]
fn bevy_backend_healthy_run_strips_host_env_ignores_godot_and_records_provenance() {
    let fixture = FlashAttackFixture::new("flash-bevy-healthy");
    let scratch = canonical_dir(&fixture.checkout.dir);
    let fake_host = write_fake_bevy_host(&scratch.join("bin/fake-bevy"));

    // Remove Godot-only artifacts to prove --backend bevy never touches Godot or its driver.
    fs::remove_file(fixture.checkout.source.join(DRIVER_RELATIVE_PATH))
        .expect("remove native_flash_attack.gd");

    let trace_dir = scratch.join("bevy-traces");
    let receipt_dir = scratch.join("bevy-receipt");

    let mut cmd = bevy_command(&fixture, &fake_host);
    cmd.args(["--receipt-dir"])
        .arg(&receipt_dir)
        .env("FAKE_BEVY_TRACE_DIR", &trace_dir)
        .env("PSIV_SETTINGS", "/tmp/must-never-leak.json")
        .env("DISPLAY", ":99")
        .env("WGPU_BACKEND", "gl")
        .env("PSIV_GODOT", "/nonexistent/godot");

    let out = cmd.output().expect("run bevy flash-attack");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("flash attack: 2/2 cases pass"), "{stdout}");
    assert!(!fixture.cargo_log.exists());

    for form in ["0x012", "0x013"] {
        let trace: Value = serde_json::from_str(
            &fs::read_to_string(trace_dir.join(format!("{form}.json"))).expect("read bevy trace"),
        )
        .expect("parse bevy trace");
        let env = trace["env"].as_object().expect("env object");
        let leaked: BTreeSet<&str> = env
            .keys()
            .map(String::as_str)
            .filter(|k| {
                k.starts_with("PSIV_")
                    || k.starts_with("WGPU_")
                    || matches!(
                        *k,
                        "DISPLAY" | "WAYLAND_DISPLAY" | "XAUTHORITY" | "LIBGL_ALWAYS_SOFTWARE"
                    )
            })
            .collect();
        assert!(
            leaked.is_empty(),
            "leaked env keys into Bevy host: {leaked:?}"
        );
    }

    let receipt = read_receipt(&receipt_dir);
    assert_eq!(receipt["backend"], json!("bevy"));
    assert!(
        receipt.get("run_root").is_none(),
        "unexpected run_root: {receipt}"
    );
    let bevy = receipt["bevy"].as_object().expect("bevy provenance");
    assert_eq!(
        bevy.get("host_sha256"),
        Some(&json!(sha256_file(&fake_host).unwrap()))
    );
    assert_eq!(
        bevy.get("runtime_pack"),
        Some(&json!(
            canonical_dir(&fixture.checkout.default_pack_target())
                .to_str()
                .unwrap()
        ))
    );

    let cases = receipt["cases"].as_array().expect("cases");
    assert_eq!(cases.len(), 2);
    for case in cases {
        assert_eq!(case["pass"], json!(true));
        assert!(case["godot_exit"].is_null());
        assert_eq!(case["host_exit"], json!(0));
        let hashes = case["captures_sha256"]
            .as_object()
            .expect("captures_sha256");
        assert_eq!(hashes.len(), 3);
    }

    // Also verify PSIV_BEVY_HOST resolution works when --bevy-host is omitted.
    let env_receipt = scratch.join("bevy-env-receipt");
    let mut env_cmd = bevy_base_command(&fixture);
    env_cmd
        .args(["--case", "locusta=12", "--receipt-dir"])
        .arg(&env_receipt)
        .env(BEVY_HOST_ENV, &fake_host);
    let env_out = env_cmd.output().expect("run PSIV_BEVY_HOST");
    assert_eq!(env_out.status.code(), Some(0));
}

#[test]
fn bevy_backend_negative_controls_fail_closed() {
    let fixture = FlashAttackFixture::new("flash-bevy-negatives");
    let scratch = canonical_dir(&fixture.checkout.dir);
    let fake_host = write_fake_bevy_host(&scratch.join("bin/fake-bevy"));

    for (mode, expected_substr) in [
        (
            "corrupt-flash-pixels",
            "RGB24 hash disagrees with receipt for flash",
        ),
        ("discrete-gpu", "DiscreteGpu"),
        ("spoof-orphans", "orphan_monitor_alive"),
        ("non-empty-saves", "unexpected saves"),
        ("sheet-attack", "drew a sheet attack"),
        ("untinted-flash", "left the body untinted"),
        ("symlink-case-dir", "not a real directory"),
    ] {
        let receipt_dir = scratch.join(format!("neg-{mode}"));
        let mut cmd = bevy_command(&fixture, &fake_host);
        cmd.args(["--case", "locusta=12", "--receipt-dir"])
            .arg(&receipt_dir)
            .env("FAKE_BEVY_MODE", mode);
        let out = cmd.output().expect("run negative control");
        assert_eq!(out.status.code(), Some(1), "mode={mode}");
        let receipt = read_receipt(&receipt_dir);
        assert_eq!(receipt["cases"][0]["pass"], json!(false), "mode={mode}");
        if mode == "symlink-case-dir" {
            assert_eq!(receipt["cases"][0]["flash_attacks"], json!(0));
            assert!(receipt["cases"][0].get("captures_sha256").is_none());
        }
        let joined = receipt["cases"][0]["failures"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains(expected_substr), "mode={mode}: {joined}");
    }

    // Timeout case exits 1 and records 124 + timeout failure.
    let timeout_receipt = scratch.join("neg-timeout");
    let mut t_cmd = bevy_command(&fixture, &fake_host);
    t_cmd
        .args([
            "--case",
            "locusta=12",
            "--case-timeout",
            "1",
            "--receipt-dir",
        ])
        .arg(&timeout_receipt)
        .env("FAKE_BEVY_MODE", "timeout");
    let t_out = t_cmd.output().expect("run bevy timeout");
    assert_eq!(t_out.status.code(), Some(1));
    let t_receipt = read_receipt(&timeout_receipt);
    assert_eq!(t_receipt["cases"][0]["pass"], json!(false));
    assert_eq!(t_receipt["cases"][0]["host_exit"], json!(124));
    assert!(
        t_receipt["cases"][0]["failures"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str().is_some_and(|s| s.contains("timed out")))
    );

    // Mid-run runtime-pack mutation fails closed before publishing a passing receipt.
    let mut_receipt = scratch.join("neg-mutate-pack");
    let mut m_cmd = bevy_command(&fixture, &fake_host);
    m_cmd
        .args(["--case", "locusta=12", "--receipt-dir"])
        .arg(&mut_receipt)
        .env("FAKE_BEVY_MODE", "mutate-pack");
    let m_out = m_cmd.output().expect("run pack mutation");
    assert_eq!(m_out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&m_out.stderr).contains("runtime pack changed"),
        "{}",
        String::from_utf8_lossy(&m_out.stderr)
    );
    assert!(!mut_receipt.join("receipt.json").exists());

    // Symlinked ancestor in --receipt-dir is refused before touching disk.
    let linked_parent = scratch.join("receipt-parent-link");
    std::os::unix::fs::symlink(&scratch, &linked_parent).expect("symlink receipt parent");
    let linked_receipt = linked_parent.join("linked-receipt");
    let mut link_cmd = bevy_command(&fixture, &fake_host);
    link_cmd
        .args(["--case", "locusta=12", "--receipt-dir"])
        .arg(&linked_receipt);
    let link_out = link_cmd
        .output()
        .expect("run symlink receipt parent refusal");
    assert_eq!(link_out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&link_out.stderr)
            .contains("refusing symlink or non-directory in receipt path"),
        "{}",
        String::from_utf8_lossy(&link_out.stderr)
    );
    assert!(!scratch.join("linked-receipt").exists());
}

#[test]
fn bevy_backend_cancellation_preserves_partial_receipt() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use psiv_native_verify::certification::collect_git_provenance;
    use psiv_native_verify::flash_attack::{
        BevyFlashConfig, FlashAttackCase, run_bevy_flash_attack_cases,
    };

    let fixture = FlashAttackFixture::new("flash-bevy-cancel");
    let scratch = canonical_dir(&fixture.checkout.dir);
    let repo_root = canonical_dir(&fixture.checkout.source);
    let fake_host = write_fake_bevy_host(&scratch.join("bin/fake-bevy"));
    let receipt_dir = scratch.join("cancel-receipt");
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_after_first = Arc::clone(&cancel);

    let cases = vec![
        FlashAttackCase::new("locusta", 0x12),
        FlashAttackCase::new("sand-newt", 0x13),
    ];
    let provenance = collect_git_provenance(&repo_root);
    let config = BevyFlashConfig::new(&repo_root, &fake_host, repo_root.join("runtime-pack"))
        .with_cancel(cancel);

    let outcome = run_bevy_flash_attack_cases(&cases, &receipt_dir, provenance, &config, |v| {
        if v.case == "locusta" {
            cancel_after_first.store(true, Ordering::Release);
        }
    })
    .expect("cancellation should still publish partial receipt");

    assert!(outcome.interrupted.is_some());
    assert!(!outcome.all_passed());
    assert!(!receipt_dir.join("sand-newt").exists());
    assert!(!receipt_dir.join("sand-newt-run.log").exists());

    let receipt = read_receipt(&receipt_dir);
    assert_eq!(receipt["backend"], json!("bevy"));
    assert!(receipt["interrupted"].is_string(), "{receipt}");
    assert!(receipt["bevy"].is_object(), "{receipt}");
    let recorded = receipt["cases"].as_array().expect("cases");
    assert_eq!(recorded.len(), 1, "{receipt}");
    assert_eq!(recorded[0]["case"], json!("locusta"));
    assert_eq!(recorded[0]["pass"], json!(true));
}
