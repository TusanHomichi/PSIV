#![cfg(unix)]
//! Hermetic supervision, `psiv-gate` admission, `PR_SET_PDEATHSIG` orphan
//! guard, sibling worker cancellation, cancellable `--compare-bin`, partial
//! interrupted receipts, and per-pair comparison error tests for the opt-in
//! headless Bevy certification backend (`#886`, `#887`).
//!
//! Zero real Bevy, Godot, Xvfb, Vulkan, or private ROM inputs.

#[cfg(target_os = "linux")]
mod linux;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use psiv_native_verify::certification::{
    BEVY_HOST_ENV, BEVY_LIVE_PLANES_PATH, BevyExecutionConfig, BevyExecutionOutcome,
    BevyLaunchRequest, BevyReceiptProvenance, CaptureBackendKind, CaptureTask, CertificationPlan,
    CertifyAction, CertifyArgs, CertifyFlags, CertifyReceipt, CompareBackend, GATE_BINARY_ENV,
    HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV, LaunchTimeout, Pair,
    PreparedPair, capture_bevy_launch_group, collect_git_provenance, evaluate_bevy_prepared_pairs,
    execute_bevy_plan, group_tasks, parse_certify_args, write_receipt,
};
use psiv_native_verify::sha256;
use psiv_pack::png::encode_rgb;
use serde_json::Value;

#[cfg(not(target_os = "linux"))]
use crate::cli::setup_fake_gate;
use crate::cli::{BIN, write_executable};
use crate::env_of;

#[cfg(target_os = "linux")]
pub(crate) use linux::{
    run_bevy_multi_capture_helper_if_requested, run_bevy_pdeathsig_owner_helper_if_requested,
};

const RETAIL_W: usize = 320;
const RETAIL_H: usize = 224;
const ADAPTER_JSON: &str = r#"{"name":"llvmpipe","backend":"Vulkan","device_type":"Cpu","driver":"llvmpipe","driver_info":"Mesa 25.0"}"#;

fn solid_retail_png(rgb: [u8; 3]) -> (Vec<u8>, String) {
    let mut pixels = Vec::with_capacity(RETAIL_W * RETAIL_H * 3);
    for _ in 0..(RETAIL_W * RETAIL_H) {
        pixels.extend_from_slice(&rgb);
    }
    let png = encode_rgb(RETAIL_W as u32, RETAIL_H as u32, &pixels).expect("encode 320x224 PNG");
    (png, sha256(&pixels))
}

fn setup_minimal_bevy_root(label: &str) -> (psiv_testkit::TempDir, PathBuf, PathBuf) {
    let scratch = psiv_testkit::scratch_dir(label);
    let root = scratch.path().join("repo");
    let pack = scratch.path().join("pack-target");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&pack).unwrap();
    fs::write(pack.join("manifest.json"), b"{}\n").unwrap();
    symlink(&pack, root.join("runtime-pack")).unwrap();
    (scratch, root, fs::canonicalize(&pack).unwrap())
}

fn write_oracle_frame(root: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

fn synth_pair<'a>(
    name: &'a str,
    env: &'a [(&'a str, &'a str)],
    tick: u64,
    oracle_frame: &'a str,
    oracle_sha256: &'a str,
) -> Pair<'a> {
    Pair {
        name,
        env,
        tick,
        oracle_frame,
        oracle_sha256,
        recipe: None,
    }
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn bevy_certify_cmd(root: &Path, receipt: &Path, extra: &[&str]) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.args(["certify", "--backend", "bevy"])
        .args(extra)
        .args([
            "--root",
            root.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
        ])
        .stdin(Stdio::null());
    cmd
}

fn publish_bevy_receipt(
    root: &Path,
    receipt_dir: &Path,
    host: PathBuf,
    pack: PathBuf,
    result: BevyExecutionOutcome,
    interrupted: Option<String>,
) -> PathBuf {
    let adapter = result.shared_adapter();
    let bevy = BevyReceiptProvenance {
        host,
        host_sha256: "0".repeat(64),
        pack_manifest_sha256: "0".repeat(64),
        runtime_pack: pack,
        path: BEVY_LIVE_PLANES_PATH.to_owned(),
        adapter,
        groups: result.group_provenance,
    };
    write_receipt(
        receipt_dir,
        &CertifyReceipt {
            backend: CaptureBackendKind::Bevy,
            git: collect_git_provenance(root),
            jobs: 1,
            launches: result.outcome.planned_launches,
            oracle_s: result.outcome.oracle_s,
            capture_s: result.outcome.capture_s,
            interrupted,
            run_root: None,
            bevy: Some(bevy),
            pairs: result.outcome.verdicts,
        },
    )
    .expect("write bevy receipt")
}

fn wait_until_dead(pid: u32, label: &str) {
    #[cfg(target_os = "linux")]
    crate::signal_helpers::assert_dead_soon(pid, label);
    #[cfg(not(target_os = "linux"))]
    let _ = (pid, label);
}

#[cfg(target_os = "linux")]
fn wait_for_marker(path: &Path, limit: Duration) -> bool {
    crate::replay::readiness::wait_for_file_ready(path, limit)
}

#[cfg(not(target_os = "linux"))]
fn wait_for_marker(path: &Path, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if path.is_file() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    path.is_file()
}

#[test]
fn bevy_cli_admission_uses_psiv_gate_lock_equivalent_to_godot_and_refuses_unheld_inner() {
    let args = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();

    // 1. --backend bevy accepts --gate-bin and internal lock handoff flags while
    //    preserving exact Godot-only conflict checks.
    let CertifyAction::Run(parsed) = parse_certify_args(&args(&[
        "--backend",
        "bevy",
        "--bevy-host",
        "/opt/psiv-bevy-host",
        "--gate-bin",
        "/opt/psiv-gate",
        "--internal-held-capture",
        "--internal-lock-nested",
    ]))
    .expect("bevy accepts gate and internal lock flags") else {
        panic!("expected Run");
    };
    assert_eq!(parsed.backend, CaptureBackendKind::Bevy);
    assert_eq!(parsed.gate_bin, Some(PathBuf::from("/opt/psiv-gate")));
    assert!(parsed.internal_held_capture && parsed.internal_lock_nested);

    for (flag, extra) in [
        ("--build", None),
        ("--cargo-bin", Some("/c")),
        ("--display", Some(":9")),
        ("--xvfb-bin", Some("/x")),
        ("--exit-leaks-bin", Some("/e")),
    ] {
        let mut argv = vec!["--backend", "bevy", "--bevy-host", "/a", flag];
        if let Some(val) = extra {
            argv.push(val);
        }
        let error = parse_certify_args(&args(&argv)).unwrap_err();
        assert!(
            error.contains(&format!("{flag} conflicts")),
            "{argv:?}: {error:?}"
        );
    }

    // 2. to_internal_capture_args keeps Godot default exact and forwards Bevy fields.
    let godot_inner = CertifyArgs::default().to_internal_capture_args(Path::new("/repo"), 2, false);
    assert!(
        !godot_inner
            .iter()
            .any(|arg| arg == "--backend" || arg == "--bevy-host")
    );
    let bevy_inner: Vec<String> = parsed
        .to_internal_capture_args(Path::new("/repo"), 2, true)
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    assert!(bevy_inner.windows(2).any(|p| p == ["--backend", "bevy"]));
    assert!(
        bevy_inner
            .windows(2)
            .any(|p| p == ["--bevy-host", "/opt/psiv-bevy-host"])
    );
    assert!(bevy_inner.contains(&"--internal-lock-nested".to_owned()));

    // 3. Outer CLI acquires psiv-gate lock (--class godot --slots <cap>), skips
    //    cargo extension build, and writes backend="bevy" certify.json.
    let (scratch, root, _pack) = setup_minimal_bevy_root("certify-bevy-gate-admission");
    let scratch_dir = fs::canonicalize(scratch.path()).unwrap();
    let lock_file = scratch_dir.join("heavy.lock");
    let gate_log = scratch_dir.join("gate.log");
    #[cfg(target_os = "linux")]
    let fake_gate = crate::replay::recording_gate(&scratch_dir, &gate_log, &lock_file);
    #[cfg(not(target_os = "linux"))]
    let fake_gate = setup_fake_gate(&scratch_dir, 2, &gate_log, &lock_file);
    let fake_host = scratch_dir.join("bin/fake-bevy-host");
    write_executable(&fake_host, "#!/bin/sh\nexit 0\n");
    let receipt_1 = scratch_dir.join("receipt-1");

    let out = bevy_certify_cmd(
        &root,
        &receipt_1,
        &[
            "--bevy-host",
            fake_host.to_str().unwrap(),
            "--no-oracle-regen",
            "--only",
            "meeting-rika",
            "camp-root",
            "battle-0x88",
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ],
    )
    .env("PSIV_HEAVY_LOCK", &lock_file)
    .env("PSIV_GODOT_SLOTS", "2")
    .env_remove("PSIV_LOCK_UNITS")
    .env_remove(GATE_BINARY_ENV)
    .env_remove(HEAVY_LOCK_HELD_ENV)
    .env_remove(HEAVY_LOCK_CLASS_ENV)
    .env_remove(HEAVY_LOCK_SLOTS_ENV)
    .output()
    .expect("run outer certify --backend bevy");
    assert_eq!(
        out.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    #[cfg(target_os = "linux")]
    crate::signal_helpers::assert_lock_released(&lock_file);
    let gate_calls = fs::read_to_string(&gate_log).unwrap();
    assert!(!gate_calls.contains("--class extension"), "{gate_calls}");
    assert!(
        gate_calls.contains("lock slots")
            && gate_calls.contains("lock run --class godot --slots 2 -- "),
        "{gate_calls}"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("backend bevy") && stdout.contains("holding godot"),
        "{stdout}"
    );
    let r1 = read_json(&receipt_1.join("certify.json"));
    assert_eq!(r1["backend"], "bevy");
    assert!(r1.get("run_root").is_none());
    assert_eq!(r1["jobs"], 2);
    assert_eq!(r1["launches"], 3);
    assert_eq!(r1["interrupted"], Value::Null);

    // 4. Nested godot lock clamps default workers and resolves relative PSIV_BEVY_HOST.
    let gate_log_2 = scratch_dir.join("gate-nested.log");
    #[cfg(target_os = "linux")]
    let holder = crate::replay::hold(&lock_file, "godot");
    #[cfg(target_os = "linux")]
    let fake_gate_2 = crate::replay::recording_gate(&scratch_dir, &gate_log_2, &lock_file);
    #[cfg(not(target_os = "linux"))]
    let fake_gate_2 = {
        fs::write(&lock_file, "").unwrap();
        setup_fake_gate(&scratch_dir, 4, &gate_log_2, &lock_file)
    };
    let receipt_2 = scratch_dir.join("receipt-nested");
    let out = bevy_certify_cmd(
        &root,
        &receipt_2,
        &["--no-oracle-regen", "--only", "meeting-rika", "camp-root"],
    )
    .current_dir(&scratch_dir)
    .env("PSIV_HEAVY_LOCK", &lock_file)
    // Slot locks are keyed by both capacity and index. Inherit the
    // capacity under which this parent actually reserved its one slot.
    .env(GATE_BINARY_ENV, &fake_gate_2)
    .env(BEVY_HOST_ENV, "bin/fake-bevy-host")
    .env(HEAVY_LOCK_HELD_ENV, &lock_file)
    .env(HEAVY_LOCK_CLASS_ENV, "godot")
    .env(HEAVY_LOCK_SLOTS_ENV, "1")
    .output()
    .expect("run nested certify --backend bevy");
    assert_eq!(
        out.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout_2 = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout_2.contains("on 1 worker(s), backend bevy")
            && stdout_2.contains("under the holder of godot"),
        "{stdout_2}"
    );
    let gate_calls_2 = fs::read_to_string(&gate_log_2).unwrap();
    assert!(
        gate_calls_2.contains("lock run --class godot --slots 1 -- "),
        "{gate_calls_2}"
    );
    #[cfg(target_os = "linux")]
    {
        assert!(gate_calls_2.contains("NESTED godot"), "{gate_calls_2}");
        assert!(crate::signal_helpers::is_lock_held(&lock_file));
        drop(holder);
        crate::signal_helpers::assert_lock_released(&lock_file);
    }
    let r2 = read_json(&receipt_2.join("certify.json"));
    assert_eq!(r2["jobs"], 1);
    assert_eq!(r2["bevy"]["host"], fake_host.to_string_lossy().as_ref());

    // 5. Direct --internal-held-capture without PSIV_HEAVY_LOCK_HELD is refused.
    let receipt_unheld = scratch_dir.join("receipt-unheld");
    let out = bevy_certify_cmd(
        &root,
        &receipt_unheld,
        &[
            "--internal-held-capture",
            "--bevy-host",
            fake_host.to_str().unwrap(),
            "--no-oracle-regen",
            "--only",
            "meeting-rika",
        ],
    )
    .env_remove(GATE_BINARY_ENV)
    .env_remove(HEAVY_LOCK_HELD_ENV)
    .output()
    .expect("run unheld internal bevy capture");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains(HEAVY_LOCK_HELD_ENV));
    assert!(!receipt_unheld.join("certify.json").exists());
}

#[test]
fn bevy_external_gate_rejects_noop_zero_exit_forged_receipt_and_stale_receipt() {
    let (scratch, root, _pack) = setup_minimal_bevy_root("certify-bevy-noop-gate");
    let scratch_dir = fs::canonicalize(scratch.path()).unwrap();
    let lock_file = scratch_dir.join("heavy.lock");
    let gate_log = scratch_dir.join("noop-gate.log");
    let host_ran = scratch_dir.join("host-ran");
    let fake_host = scratch_dir.join("bin/guard-bevy-host");
    write_executable(
        &fake_host,
        &format!("#!/bin/sh\n: > '{}'\nexit 0\n", host_ran.display()),
    );

    // 1. A zero-exit no-op gate that skips the worker and writes no receipt is refused (exit 2).
    let noop_gate = scratch_dir.join("bin/noop-gate");
    write_executable(
        &noop_gate,
        &format!(
            "#!/bin/sh\nset -eu\n\
             printf '%s\\n' \"$*\" >> '{log}'\n\
             if [ \"$#\" -eq 1 ]; then printf '%s\\n' '{lock}'; exit 0; fi\n\
             if [ \"${{2:-}}\" = 'slots' ]; then printf '1\\n'; exit 0; fi\n\
             exit 0\n",
            log = gate_log.display(),
            lock = lock_file.display(),
        ),
    );
    let receipt_noop = scratch_dir.join("receipt-noop");
    let out = bevy_certify_cmd(
        &root,
        &receipt_noop,
        &[
            "--bevy-host",
            fake_host.to_str().unwrap(),
            "--no-oracle-regen",
            "--only",
            "title",
            "--gate-bin",
            noop_gate.to_str().unwrap(),
        ],
    )
    .env_remove(GATE_BINARY_ENV)
    .env_remove(HEAVY_LOCK_HELD_ENV)
    .env_remove(HEAVY_LOCK_CLASS_ENV)
    .env_remove(HEAVY_LOCK_SLOTS_ENV)
    .output()
    .expect("run certify --backend bevy with noop gate");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(
        stderr.contains("certify: refused,") && stderr.contains("worker"),
        "stderr: {stderr}"
    );
    assert!(!receipt_noop.join("certify.json").exists());
    assert!(!host_ran.exists());

    // 2. A zero-exit no-op gate that plants a passing certify.json without running the worker
    //    is still refused because the bound worker completion proof is absent.
    let receipt_forged = scratch_dir.join("receipt-forged");
    let forged_gate = scratch_dir.join("bin/forged-gate");
    write_executable(
        &forged_gate,
        &format!(
            "#!/bin/sh\nset -eu\n\
             if [ \"$#\" -eq 1 ]; then printf '%s\\n' '{lock}'; exit 0; fi\n\
             if [ \"${{2:-}}\" = 'slots' ]; then printf '1\\n'; exit 0; fi\n\
             mkdir -p '{dir}'\n\
             printf '{{\"backend\":\"bevy\",\"interrupted\":null,\"pairs\":[{{\"pair\":\"title\",\"pass\":true}}]}}\\n' > '{dir}/certify.json'\n\
             exit 0\n",
            lock = lock_file.display(),
            dir = receipt_forged.display(),
        ),
    );
    let out = bevy_certify_cmd(
        &root,
        &receipt_forged,
        &[
            "--bevy-host",
            fake_host.to_str().unwrap(),
            "--no-oracle-regen",
            "--only",
            "title",
            "--gate-bin",
            forged_gate.to_str().unwrap(),
        ],
    )
    .env_remove(GATE_BINARY_ENV)
    .env_remove(HEAVY_LOCK_HELD_ENV)
    .env_remove(HEAVY_LOCK_CLASS_ENV)
    .env_remove(HEAVY_LOCK_SLOTS_ENV)
    .output()
    .expect("run certify --backend bevy with forged-receipt gate");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(
        stderr.contains("certify: refused,") && stderr.contains("worker"),
        "stderr: {stderr}"
    );
    assert!(receipt_forged.join("certify.json").is_file());
    assert!(!host_ran.exists());

    // 3. A pre-existing certify.json is refused before external lock run starts.
    let _ = fs::remove_file(&gate_log);
    let receipt_stale = scratch_dir.join("receipt-stale");
    fs::create_dir_all(&receipt_stale).unwrap();
    let stale_file = receipt_stale.join("certify.json");
    fs::write(&stale_file, "stale-protected\n").unwrap();
    let out = bevy_certify_cmd(
        &root,
        &receipt_stale,
        &[
            "--bevy-host",
            fake_host.to_str().unwrap(),
            "--no-oracle-regen",
            "--only",
            "title",
            "--gate-bin",
            noop_gate.to_str().unwrap(),
        ],
    )
    .env_remove(GATE_BINARY_ENV)
    .env_remove(HEAVY_LOCK_HELD_ENV)
    .env_remove(HEAVY_LOCK_CLASS_ENV)
    .env_remove(HEAVY_LOCK_SLOTS_ENV)
    .output()
    .expect("run certify --backend bevy against pre-existing certify.json");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(stderr.contains("already exists"), "stderr: {stderr}");
    assert_eq!(
        fs::read_to_string(&stale_file).unwrap(),
        "stale-protected\n"
    );
    let calls = fs::read_to_string(&gate_log).unwrap();
    assert!(calls.contains("lock slots"), "{calls}");
    assert!(!calls.contains("lock run"), "{calls}");
}

#[test]
fn bevy_worker_error_cancels_in_flight_sibling_promptly_and_preserves_root_cause() {
    let (scratch, root, pack) = setup_minimal_bevy_root("certify-bevy-sibling-cancel");
    let (oracle_png, _) = solid_retail_png([24, 48, 72]);
    let oracle_sha = sha256(&oracle_png);
    let oracle_rel = "expected/frame_100.png";
    write_oracle_frame(&root, oracle_rel, &oracle_png);

    let receipt = scratch.path().join("receipt");
    fs::create_dir_all(&receipt).unwrap();
    fs::write(receipt.join("fail-b-bevy-receipt.json"), b"{}\n").unwrap();

    let slow_pid_file = scratch.path().join("slow-sibling.pid");
    let slow_host = scratch.path().join("bin/slow-sibling-host");
    write_executable(
        &slow_host,
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$$\" > '{p}.tmp'; mv '{p}.tmp' '{p}'\nexec sleep 30\n",
            p = slow_pid_file.display(),
        ),
    );

    let (e_slow, e_fail) = (
        [("PSIV_DEBUG_EVENT", "0x7D")],
        [("PSIV_DEBUG_EVENT", "0x30")],
    );
    let plan = CertificationPlan::from_pairs(
        vec![
            synth_pair("slow-a", &e_slow, 200, oracle_rel, &oracle_sha),
            synth_pair("fail-b", &e_fail, 100, oracle_rel, &oracle_sha),
        ],
        CertifyFlags::bundled().unwrap(),
    )
    .unwrap();
    let cfg = BevyExecutionConfig::new(&root, &receipt, &slow_host, &pack, 2)
        .with_launch_timeout(LaunchTimeout::Fixed(Duration::from_secs(30)))
        .with_inherited_env(env_of(&[(
            "PATH",
            &std::env::var("PATH").unwrap_or_default(),
        )]));

    let started = Instant::now();
    let result = execute_bevy_plan(&plan, &cfg).expect("pool returns partial outcome");
    assert!(started.elapsed() < Duration::from_secs(5));
    let reason = result
        .outcome
        .interrupted
        .as_deref()
        .expect("interrupted reason");
    assert!(reason.contains("already exists"), "{reason:?}");
    if let Ok(text) = fs::read_to_string(&slow_pid_file)
        && let Ok(pid) = text.trim().parse::<u32>()
    {
        wait_until_dead(pid, "cancelled sibling Bevy host");
    }
}

#[test]
fn bevy_compare_command_cancellation_terminates_helper_and_preserves_partial_receipt() {
    let state_100 = crate::bevy::game_state(100);
    let state_200 = crate::bevy::game_state(200);
    let (scratch, root, pack) = setup_minimal_bevy_root("certify-bevy-compare-cancel");
    let (oracle_png, oracle_rgb) = solid_retail_png([30, 60, 90]);
    let oracle_sha = sha256(&oracle_png);
    let oracle_rel = "expected/frame_200.png";
    write_oracle_frame(&root, oracle_rel, &oracle_png);
    let fixture = scratch.path().join("fixture.png");
    fs::write(&fixture, &oracle_png).unwrap();

    let fast_host = scratch.path().join("bin/fast-bevy-host");
    write_executable(
        &fast_host,
        &format!(
            "#!/bin/sh\nset -eu\nreceipt_out=\"$2\"; dir=\"$(dirname \"$receipt_out\")\"\n\
             if [ \"${{PSIV_DEBUG_EVENT:-}}\" = '0x7D' ]; then name='cmp-first'; tick=200; else name='cmp-second'; tick=100; fi\n\
             cp '{src}' \"$dir/${{name}}-t${{tick}}.png\"\n\
             if [ \"$tick\" = 200 ]; then printf '%s\\n' '{state_200}'; else printf '%s\\n' '{state_100}'; fi > \"$dir/${{name}}-state.json\"\n\
             printf '{{\"backend\":\"bevy\",\"path\":\"live_planes\",\"adapter\":{ADAPTER_JSON},\"captures\":[{{\"tick\":%s,\"shot\":\"%s\",\"state\":\"%s\",\"rgb_sha256\":\"{oracle_rgb}\"}}],\"readbacks\":1}}\\n' \\\n\
               \"$tick\" \"$dir/${{name}}-t${{tick}}.png\" \"$dir/${{name}}-state.json\" > \"$receipt_out\"\n",
            src = fixture.display(),
        ),
    );

    let cmp_pid_file = scratch.path().join("compare-second.pid");
    let fake_compare = scratch.path().join("bin/slow-compare");
    write_executable(
        &fake_compare,
        &format!(
            "#!/bin/sh\nset -eu\ncase \"$1\" in\n  *cmp-first-t200.png) echo 'godot=320x224 normalized=320x224 oracle=320x224 rmse=0.000000'; exit 0 ;;\n  *) printf '%s\\n' \"$$\" > '{p}.tmp'; mv '{p}.tmp' '{p}'; exec sleep 30 ;;\nesac\n",
            p = cmp_pid_file.display(),
        ),
    );

    let (e1, e2) = (
        [("PSIV_DEBUG_EVENT", "0x7D")],
        [("PSIV_DEBUG_EVENT", "0x30")],
    );
    let plan = CertificationPlan::from_pairs(
        vec![
            synth_pair("cmp-first", &e1, 200, oracle_rel, &oracle_sha),
            synth_pair("cmp-second", &e2, 100, oracle_rel, &oracle_sha),
        ],
        CertifyFlags::bundled().unwrap(),
    )
    .unwrap();

    let cancel = Arc::new(AtomicBool::new(false));
    let (cancel_bg, pid_bg) = (Arc::clone(&cancel), cmp_pid_file.clone());
    let watcher = std::thread::spawn(move || {
        if wait_for_marker(&pid_bg, Duration::from_secs(5)) {
            cancel_bg.store(true, Ordering::Release);
        }
    });

    let receipt_dir = scratch.path().join("receipt-cmp-cancel");
    let cfg = BevyExecutionConfig::new(&root, &receipt_dir, &fast_host, &pack, 1)
        .with_compare(CompareBackend::Command(fake_compare))
        .with_inherited_env(env_of(&[(
            "PATH",
            &std::env::var("PATH").unwrap_or_default(),
        )]))
        .with_cancel(cancel);

    let started = Instant::now();
    let result =
        execute_bevy_plan(&plan, &cfg).expect("interrupted compare preserves partial outcome");
    watcher.join().unwrap();

    assert!(started.elapsed() < Duration::from_secs(5));
    let cmp_pid: u32 = fs::read_to_string(&cmp_pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    wait_until_dead(cmp_pid, "cancelled external compare helper");
    assert!(
        result
            .outcome
            .interrupted
            .as_deref()
            .is_some_and(|m| m.contains("interrupted"))
    );
    assert!(
        result.outcome.verdicts[0].pass
            && result.outcome.verdicts[0].rmse.as_deref() == Some("0.000000")
    );
    assert!(!result.outcome.verdicts[1].pass);
    assert!(
        result.outcome.verdicts[1]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("interrupted"))
    );

    let interrupted = result.outcome.interrupted.clone();
    let receipt_path =
        publish_bevy_receipt(&root, &receipt_dir, fast_host, pack, result, interrupted);
    let json = read_json(&receipt_path);
    assert!(json["interrupted"].is_string());
    assert_eq!(json["pairs"][0]["pass"], true);
    assert_eq!(json["pairs"][1]["pass"], false);
}

#[test]
fn bevy_evaluation_maps_pair_io_and_compare_errors_to_per_pair_failures_and_labels_bevy() {
    let state_100 = crate::bevy::game_state(100);
    let state_120 = crate::bevy::game_state(120);
    let state_140 = crate::bevy::game_state(140);
    let (scratch, root, pack) = setup_minimal_bevy_root("certify-bevy-pair-errors");
    let (oracle_png, oracle_rgb) = solid_retail_png([18, 54, 90]);
    let oracle_sha = sha256(&oracle_png);
    let oracle_rel = "expected/frame_300.png";
    let oracle_path = write_oracle_frame(&root, oracle_rel, &oracle_png);
    let fixture = scratch.path().join("fixture.png");
    fs::write(&fixture, &oracle_png).unwrap();

    let host = scratch.path().join("bin/three-pair-host");
    write_executable(
        &host,
        &format!(
            "#!/bin/sh\nset -eu\nreceipt_out=\"$2\"; dir=\"$(dirname \"$receipt_out\")\"\n\
             cp '{src}' \"$dir/pair-a-t100.png\"; cp '{src}' \"$dir/pair-b-t120.png\"; cp '{src}' \"$dir/pair-c-t140.png\"\n\
             printf '%s\\n' '{state_100}' > \"$dir/pair-a-state.json\"\n\
             printf '%s\\n' '{state_120}' > \"$dir/pair-b-state.json\"\n\
             printf '%s\\n' '{state_140}' > \"$dir/pair-c-state.json\"\n\
             cat > \"$receipt_out\" <<EOF\n\
             {{\"backend\":\"bevy\",\"path\":\"live_planes\",\"adapter\":{ADAPTER_JSON},\"captures\":[{{\"tick\":100,\"shot\":\"$dir/pair-a-t100.png\",\"state\":\"$dir/pair-a-state.json\",\"rgb_sha256\":\"{oracle_rgb}\"}},{{\"tick\":120,\"shot\":\"$dir/pair-b-t120.png\",\"state\":\"$dir/pair-b-state.json\",\"rgb_sha256\":\"{oracle_rgb}\"}},{{\"tick\":140,\"shot\":\"$dir/pair-c-t140.png\",\"state\":\"$dir/pair-c-state.json\",\"rgb_sha256\":\"{oracle_rgb}\"}}],\"readbacks\":3}}\n\
             EOF\n",
            src = fixture.display(),
        ),
    );

    let shared_env = env_of(&[("PSIV_DEBUG_EVENT", "0x7D")]);
    let groups = group_tasks(&[
        CaptureTask {
            name: "pair-a".into(),
            env: shared_env.clone(),
            tick: 100,
        },
        CaptureTask {
            name: "pair-b".into(),
            env: shared_env.clone(),
            tick: 120,
        },
        CaptureTask {
            name: "pair-c".into(),
            env: shared_env,
            tick: 140,
        },
    ])
    .unwrap();
    let launch_out = capture_bevy_launch_group(&BevyLaunchRequest {
        group: &groups[0],
        bevy_host: &host,
        runtime_pack: &pack,
        receipt: &scratch.path().join("receipt-eval"),
        inherited_env: &env_of(&[("PATH", &std::env::var("PATH").unwrap_or_default())]),
        timeout: LaunchTimeout::Fixed(Duration::from_secs(5)),
    })
    .expect("capture 3-pair group");

    let env_slice = [("PSIV_DEBUG_EVENT", "0x7D")];
    let pairs = [
        synth_pair("pair-a", &env_slice, 100, oracle_rel, &oracle_sha),
        synth_pair("pair-b", &env_slice, 120, oracle_rel, &oracle_sha),
        synth_pair("pair-c", &env_slice, 140, oracle_rel, &oracle_sha),
    ];
    let prepared: Vec<PreparedPair<'_>> = pairs
        .iter()
        .map(|pair| PreparedPair {
            pair,
            oracle_path: Some(oracle_path.clone()),
            oracle_error: None,
        })
        .collect();

    // Corrupt/remove pair-a and replace pair-c with a directory AFTER receipt validation.
    let shot_a = launch_out.captures["pair-a"].shot.clone();
    let shot_c = launch_out.captures["pair-c"].shot.clone();
    fs::remove_file(&shot_a).unwrap();
    fs::remove_file(&shot_c).unwrap();
    fs::create_dir(&shot_c).unwrap();

    // 1. In-process evaluation keeps unaffected pair-b passing and labels `bevy=`.
    let verdicts =
        evaluate_bevy_prepared_pairs(&prepared, &launch_out.captures, &CompareBackend::InProcess)
            .expect("per-pair shot errors must not abort evaluation");
    assert!(!verdicts[0].pass && verdicts[0].error.is_some());
    assert!(verdicts[1].pass && verdicts[1].rmse.as_deref() == Some("0.000000"));
    assert!(
        verdicts[1]
            .compare
            .as_deref()
            .is_some_and(|l| l.starts_with("bevy=320x224 "))
    );
    assert!(!verdicts[2].pass && verdicts[2].error.is_some());

    // 2. ExecutionError::Compare from a missing binary stays per-pair.
    let cmp_err = evaluate_bevy_prepared_pairs(
        &prepared,
        &launch_out.captures,
        &CompareBackend::Command(scratch.path().join("bin/missing-compare")),
    )
    .expect("external compare spawn failure must be per-pair");
    assert!(!cmp_err[1].pass);
    assert!(
        cmp_err[1]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("cannot start"))
    );

    // 3. External compare non-zero exit on pair-a still allows pair-b to pass.
    fs::write(&shot_a, &oracle_png).unwrap();
    let flaky_cmp = scratch.path().join("bin/flaky-compare");
    write_executable(
        &flaky_cmp,
        "#!/bin/sh\nset -eu\ncase \"$1\" in\n  *pair-a-t100.png) echo 'boom' >&2; exit 7 ;;\n  *) echo 'godot=320x224 normalized=320x224 oracle=320x224 rmse=0.000000'; exit 0 ;;\nesac\n",
    );
    let mixed = evaluate_bevy_prepared_pairs(
        &prepared,
        &launch_out.captures,
        &CompareBackend::Command(flaky_cmp),
    )
    .expect("mixed compare exit statuses stay per-pair");
    assert!(!mixed[0].pass && mixed[0].rmse.is_none());
    assert!(
        mixed[0]
            .compare
            .as_deref()
            .is_some_and(|l| l.contains("exited 7"))
    );
    assert!(mixed[1].pass && mixed[1].rmse.as_deref() == Some("0.000000"));
}
