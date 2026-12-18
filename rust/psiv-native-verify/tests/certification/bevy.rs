#![cfg(unix)]
//! Hermetic tests and negative sentinels for the opt-in headless Bevy
//! (`live_planes`, software Vulkan) capture backend (`#885`, `#887`).
//!
//! Zero real Bevy, Godot, Xvfb, Vulkan, or private ROM inputs.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use psiv_native_verify::certification::{
    BEVY_HOST_ENV, BevyExecutionConfig, BevyLaunchRequest, CaptureBackendKind, CaptureTask,
    CertificationPlan, CertifyAction, CertifyFlags, CertifyReceipt, ExecutionError, LaunchTimeout,
    Pair, Recipe, Region, build_bevy_launch_env, capture_bevy_launch_group,
    capture_bevy_launch_group_cancellable, collect_git_provenance, execute_bevy_plan, group_tasks,
    parse_certify_args, validate_bevy_host_receipt, write_receipt,
};
use psiv_native_verify::sha256;
use psiv_pack::png::encode_rgb;
use serde_json::{Value, json};

use crate::cli::{BIN, write_executable};
use crate::env_of;

const RETAIL_W: usize = 320;
const RETAIL_H: usize = 224;

// Keep the fake host independent of the production encoder.
pub(super) fn game_state(tick: u64) -> String {
    json!({
        "tick": tick,
        "battle": null,
        "beam_draws": [],
        "cell": [10, 7],
        "characters": [],
        "cram": {"revision": 0, "live": false, "missing": [], "words": vec![0;64]},
        "event_flags": vec![0;64],
        "inventory": vec![0;40],
        "leader_sheet": 0,
        "main_frame_count": 33,
        "map": 16,
        "money": 200,
        "party": [0, 255, 255, 255, 255],
        "scene_active": false,
        "town_flags": vec![0;16],
        "visible_followers": 0
    })
    .to_string()
}

fn retail_pixels(base: [u8; 3]) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(RETAIL_W * RETAIL_H * 3);
    for _ in 0..(RETAIL_W * RETAIL_H) {
        pixels.extend_from_slice(&base);
    }
    pixels
}

fn retail_png_from_pixels(pixels: &[u8]) -> (Vec<u8>, String) {
    let png = encode_rgb(RETAIL_W as u32, RETAIL_H as u32, pixels).expect("encode 320x224 PNG");
    let rgb_hash = sha256(pixels);
    (png, rgb_hash)
}

pub(super) fn solid_retail_png(rgb: [u8; 3]) -> (Vec<u8>, String) {
    let pixels = retail_pixels(rgb);
    retail_png_from_pixels(&pixels)
}

fn set_pixel(pixels: &mut [u8], x: usize, y: usize, color: [u8; 3]) {
    let offset = (y * RETAIL_W + x) * 3;
    pixels[offset..offset + 3].copy_from_slice(&color);
}

fn valid_adapter_json() -> Value {
    json!({
        "name": "llvmpipe (LLVM 19.1.7, 256 bits)",
        "backend": "Vulkan",
        "device_type": "Cpu",
        "driver": "llvmpipe",
        "driver_info": "Mesa 25.0.0 (LLVM 19.1.7)"
    })
}

// The host refuses aliased destinations. macOS commonly supplies a TMPDIR
// under /var, which is a symlink, so pass the physical scratch directory.
pub(super) struct BevyScratch {
    _guard: psiv_testkit::TempDir,
    physical: PathBuf,
}

impl BevyScratch {
    pub(super) fn path(&self) -> &Path {
        &self.physical
    }
}

pub(super) fn setup_minimal_bevy_root(label: &str) -> (BevyScratch, PathBuf, PathBuf) {
    let guard = psiv_testkit::scratch_dir(label);
    let scratch = BevyScratch {
        physical: guard.path().canonicalize().unwrap(),
        _guard: guard,
    };
    let root = scratch.path().join("repo");
    // Deliberately NO godot/, NO .godot-version, NO libpsiv_godot.so, NO Xvfb, NO psiv-gate.
    let pack = scratch.path().join("pack-target");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&pack).unwrap();
    fs::write(pack.join("manifest.json"), b"{}\n").unwrap();
    symlink(&pack, root.join("runtime-pack")).unwrap();
    (scratch, root, fs::canonicalize(&pack).unwrap())
}

#[cfg(target_os = "linux")]
fn wait_for_marker(path: &Path, limit: Duration) -> bool {
    crate::replay::readiness::wait_for_file_ready(path, limit)
}

#[cfg(not(target_os = "linux"))]
fn wait_for_marker(path: &Path, limit: Duration) -> bool {
    let deadline = std::time::Instant::now() + limit;
    while std::time::Instant::now() < deadline {
        if path.is_file() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    path.is_file()
}

// Measure cancellation from its delivery, not while the preceding
// worker is still writing its fixtures or comparing a different pair.
pub(super) fn cancel_at_marker(
    path: &Path,
) -> (Arc<AtomicBool>, std::thread::JoinHandle<std::time::Instant>) {
    let signal = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&signal);
    let marker = path.to_owned();
    let worker = std::thread::spawn(move || {
        #[cfg(target_os = "linux")]
        let startup = crate::replay::LAUNCH_TIMEOUT;
        #[cfg(not(target_os = "linux"))]
        let startup = Duration::from_secs(30);
        let ready = wait_for_marker(&marker, startup);
        let sent = std::time::Instant::now();
        flag.store(true, Ordering::Release);
        assert!(ready, "worker never became ready at {}", marker.display());
        sent
    });
    (signal, worker)
}

#[test]
fn cli_parses_bevy_flags_and_rejects_invalid_combinations() {
    let args = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();

    // Bevy is the default certification backend.
    let CertifyAction::Run(default_parsed) = parse_certify_args(&args(&[])).unwrap() else {
        panic!("expected Run");
    };
    assert_eq!(default_parsed.backend, CaptureBackendKind::Bevy);
    assert_eq!(default_parsed.bevy_host, None);

    // The legacy Godot backend remains selectable explicitly.
    let CertifyAction::Run(godot_parsed) =
        parse_certify_args(&args(&["--backend", "godot"])).unwrap()
    else {
        panic!("expected Run");
    };
    assert_eq!(godot_parsed.backend, CaptureBackendKind::Godot);
    assert_eq!(godot_parsed.bevy_host, None);

    // --bevy-host alone uses the default Bevy backend.
    let CertifyAction::Run(default_host) =
        parse_certify_args(&args(&["--bevy-host", "/opt/psiv-bevy-host"])).unwrap()
    else {
        panic!("expected Run");
    };
    assert_eq!(default_host.backend, CaptureBackendKind::Bevy);
    assert_eq!(
        default_host.bevy_host,
        Some(PathBuf::from("/opt/psiv-bevy-host"))
    );

    // Explicit Bevy forms.
    for argv in [
        &[
            "--backend",
            "bevy",
            "--bevy-host",
            "/opt/psiv-bevy-host",
            "--no-build",
            "--jobs",
            "2",
            "--only",
            "title",
        ][..],
        &[
            "--backend=bevy",
            "--bevy-host=/opt/psiv-bevy-host",
            "--no-build",
            "--jobs=2",
            "--only=title",
        ][..],
    ] {
        let CertifyAction::Run(parsed) = parse_certify_args(&args(argv)).unwrap() else {
            panic!("expected Run for {argv:?}");
        };
        assert_eq!(parsed.backend, CaptureBackendKind::Bevy);
        assert_eq!(parsed.bevy_host, Some(PathBuf::from("/opt/psiv-bevy-host")));
        assert!(parsed.no_build);
        assert_eq!(parsed.jobs, Some(2));
        assert_eq!(parsed.only, vec!["title".to_owned()]);
    }

    // --list still works with --backend bevy.
    assert_eq!(
        parse_certify_args(&args(&["--backend", "bevy", "--list", "--only", "title"])),
        Ok(CertifyAction::List {
            only: vec!["title".to_owned()]
        })
    );

    // Invalid / conflicting combinations are refused.
    for (bad, expected_fragment) in [
        (&["--backend", "vulkan"][..], "invalid --backend"),
        (&["--backend", "bevy", "--backend", "bevy"][..], "duplicate"),
        (
            &[
                "--backend",
                "bevy",
                "--bevy-host",
                "/a",
                "--bevy-host",
                "/b",
            ][..],
            "duplicate",
        ),
        (
            &["--backend", "godot", "--bevy-host", "/a"][..],
            "--backend bevy",
        ),
        (
            &["--backend", "bevy", "--bevy-host", "/a", "--build"][..],
            "--build conflicts",
        ),
        (
            &[
                "--backend",
                "bevy",
                "--bevy-host",
                "/a",
                "--cargo-bin",
                "/c",
            ][..],
            "--cargo-bin conflicts",
        ),
        (
            &["--backend", "bevy", "--bevy-host", "/a", "--display", ":9"][..],
            "--display conflicts",
        ),
        (
            &["--backend", "bevy", "--bevy-host", "/a", "--xvfb-bin", "/x"][..],
            "--xvfb-bin conflicts",
        ),
        (
            &[
                "--backend",
                "bevy",
                "--bevy-host",
                "/a",
                "--exit-leaks-bin",
                "/e",
            ][..],
            "--exit-leaks-bin conflicts",
        ),
    ] {
        let error = parse_certify_args(&args(bad)).unwrap_err();
        assert!(
            error.contains(expected_fragment),
            "{bad:?}: expected {expected_fragment:?} in {error:?}"
        );
    }

    // --help advertises both opt-in flags.
    let help = Command::new(BIN)
        .args(["certify", "--help"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("--backend BACKEND"), "{stdout}");
    assert!(stdout.contains("--bevy-host PATH"), "{stdout}");
}

#[test]
fn bevy_cli_refuses_missing_host_non_executable_host_and_missing_pack() {
    let (scratch, root, _pack) = setup_minimal_bevy_root("certify-bevy-refusals");
    let receipt = scratch.path().join("receipt");

    // 1. Missing --bevy-host and unset PSIV_BEVY_HOST.
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "bevy",
            "--no-build",
            "--only",
            "title",
            "--root",
            root.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
        ])
        .env_remove(BEVY_HOST_ENV)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--bevy-host"));

    // 2. Non-executable --bevy-host file.
    let non_exec = scratch.path().join("not-exec");
    fs::write(&non_exec, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).unwrap();
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "bevy",
            "--bevy-host",
            non_exec.to_str().unwrap(),
            "--no-build",
            "--only",
            "title",
            "--root",
            root.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not an executable"));

    // 3. Valid executable host, but missing runtime-pack in --root.
    let exec_host = scratch.path().join("dummy-host");
    write_executable(&exec_host, "#!/bin/sh\nexit 0\n");
    let empty_root = scratch.path().join("no-pack-root");
    fs::create_dir_all(&empty_root).unwrap();
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "bevy",
            "--bevy-host",
            exec_host.to_str().unwrap(),
            "--no-build",
            "--only",
            "title",
            "--root",
            empty_root.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("missing runtime pack"));
}

#[test]
fn bevy_launch_env_strips_settings_display_and_unrelated_debug_inheritance() {
    let inherited = env_of(&[
        ("LANG", "C"),
        ("VK_ICD_FILENAMES", "/usr/share/vulkan/icd.d/lvp_icd.json"),
        ("PSIV_SETTINGS", "/caller/settings.json"),
        ("PSIV_DEBUG_SHOT", "/caller/shot.png"),
        ("PSIV_DEBUG_SHOT_FRAME", "77"),
        ("PSIV_DEBUG_SHOT_LAST", "1"),
        ("PSIV_DEBUG_STATE", "/caller/state.json"),
        ("PSIV_DEBUG_EVENT", "0x99"),
        ("PSIV_DEBUG_CAMP", "1"),
        ("PSIV_DEBUG_TITLE_SHOT", "1"),
        ("PSIV_DEBUG_SCENE_TICKS", "1"),
        ("PSIV_DEBUG_CUSTOM_LEAK", "yes"),
        ("PSIV_LOAD_SLOT", "2"),
        ("PSIV_NATIVE_TAPE", "/caller/tape"),
        ("PSIV_CAPTURE_SOURCE_SAVE", "/caller/source-save.sav"),
        ("PSIV_SAVE_DIR", "/caller/saves"),
        ("PSIV_RUNTIME_PACK", "/caller/pack"),
        ("PSIV_BEVY_HOST", "/caller/host"),
        ("DISPLAY", ":0"),
        ("WAYLAND_DISPLAY", "wayland-0"),
        ("XAUTHORITY", "/caller/Xauthority"),
        ("LIBGL_ALWAYS_SOFTWARE", "1"),
    ]);
    let group_env = env_of(&[
        ("PSIV_DEBUG_EVENT", "0x7D"),
        ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
        ("PSIV_DEBUG_RETAIL_PACE", "1"),
    ]);
    let built = build_bevy_launch_env(
        &inherited,
        &group_env,
        Path::new("/receipt/group-saves"),
        Path::new("/receipt/group-schedule.json"),
        Path::new("/repo/runtime-pack"),
    )
    .unwrap();

    assert_eq!(built["LANG"], "C");
    assert_eq!(
        built["VK_ICD_FILENAMES"],
        "/usr/share/vulkan/icd.d/lvp_icd.json"
    );
    assert_eq!(built["PSIV_SAVE_DIR"], "/receipt/group-saves");
    assert_eq!(
        built["PSIV_DEBUG_SHOT_SCHEDULE"],
        "/receipt/group-schedule.json"
    );
    assert_eq!(built["PSIV_RUNTIME_PACK"], "/repo/runtime-pack");
    assert_eq!(built["PSIV_DEBUG_EVENT"], "0x7D");
    assert_eq!(built["PSIV_DEBUG_AUTOCLOSE_SCENE"], "1");
    assert_eq!(built["PSIV_DEBUG_RETAIL_PACE"], "1");

    for stripped in [
        "PSIV_SETTINGS",
        "PSIV_DEBUG_SHOT",
        "PSIV_DEBUG_SHOT_FRAME",
        "PSIV_DEBUG_SHOT_LAST",
        "PSIV_DEBUG_STATE",
        "PSIV_DEBUG_CAMP",
        "PSIV_DEBUG_TITLE_SHOT",
        "PSIV_DEBUG_SCENE_TICKS",
        "PSIV_DEBUG_CUSTOM_LEAK",
        "PSIV_LOAD_SLOT",
        "PSIV_NATIVE_TAPE",
        "PSIV_CAPTURE_SOURCE_SAVE",
        "PSIV_BEVY_HOST",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
        "LIBGL_ALWAYS_SOFTWARE",
    ] {
        assert!(!built.contains_key(stripped), "{stripped} leaked into env");
    }

    // Relative paths are refused.
    assert!(
        build_bevy_launch_env(
            &inherited,
            &group_env,
            Path::new("rel-saves"),
            Path::new("/receipt/schedule.json"),
            Path::new("/repo/pack"),
        )
        .is_err()
    );
}

#[test]
fn bevy_receipt_validator_accepts_valid_and_rejects_every_negative_sentinel() {
    let scratch = psiv_testkit::scratch_dir("certify-bevy-receipt-sentinels");
    let receipt_dir = fs::canonicalize(scratch.path()).unwrap();

    let groups = group_tasks(&[
        CaptureTask {
            name: "pair-a".into(),
            env: env_of(&[("PSIV_DEBUG_EVENT", "0x7D")]),
            tick: 514,
        },
        CaptureTask {
            name: "pair-b".into(),
            env: env_of(&[("PSIV_DEBUG_EVENT", "0x7D")]),
            tick: 514,
        },
        CaptureTask {
            name: "pair-c".into(),
            env: env_of(&[("PSIV_DEBUG_EVENT", "0x7D")]),
            tick: 526,
        },
    ])
    .unwrap();
    let entries = groups[0].schedule_entries(&receipt_dir);
    let host_receipt = receipt_dir.join("pair-a-bevy-receipt.json");

    let (png_514, rgb_514) = solid_retail_png([12, 34, 56]);
    let (png_526, rgb_526) = solid_retail_png([78, 90, 12]);

    let reset_artifacts = || {
        for entry in &entries {
            let _ = fs::remove_file(&entry.shot);
            let _ = fs::remove_file(&entry.state);
        }
        let _ = fs::remove_file(&host_receipt);
        fs::write(&entries[0].shot, &png_514).unwrap();
        fs::write(&entries[1].shot, &png_514).unwrap();
        fs::write(&entries[2].shot, &png_526).unwrap();
        for entry in &entries {
            fs::write(&entry.state, game_state(entry.tick)).unwrap();
        }
    };

    let base_receipt = || {
        json!({
            "backend": "bevy",
            "path": "live_planes",
            "adapter": valid_adapter_json(),
            "captures": [
                {
                    "tick": 514,
                    "shot": entries[0].shot.to_str().unwrap(),
                    "state": entries[0].state.to_str().unwrap(),
                    "rgb_sha256": rgb_514,
                },
                {
                    "tick": 514,
                    "shot": entries[1].shot.to_str().unwrap(),
                    "state": entries[1].state.to_str().unwrap(),
                    "rgb_sha256": rgb_514,
                },
                {
                    "tick": 526,
                    "shot": entries[2].shot.to_str().unwrap(),
                    "state": entries[2].state.to_str().unwrap(),
                    "rgb_sha256": rgb_526,
                }
            ],
            "readbacks": 2
        })
    };

    // Baseline valid receipt passes (3 captures across 2 unique ticks -> 2 readbacks).
    reset_artifacts();
    fs::write(
        &host_receipt,
        serde_json::to_vec_pretty(&base_receipt()).unwrap(),
    )
    .unwrap();
    let valid = validate_bevy_host_receipt(&receipt_dir, &host_receipt, &groups[0]).unwrap();
    assert_eq!(valid.readbacks, 2);
    assert_eq!(valid.captures.len(), 3);
    assert_eq!(valid.captures[0].rgb_sha256, rgb_514);
    assert_eq!(valid.captures[2].rgb_sha256, rgb_526);

    // A single observed tick produces one state, even for two regions.
    let mut other: Value = serde_json::from_str(&game_state(514)).unwrap();
    other["map"] = json!(17);
    fs::write(&entries[1].state, other.to_string()).unwrap();
    let error = validate_bevy_host_receipt(&receipt_dir, &host_receipt, &groups[0]).unwrap_err();
    assert!(
        error.contains("same-tick") && error.contains("state"),
        "{error}"
    );
    fs::write(&entries[1].state, game_state(514)).unwrap();

    // Per kit adapter contract, driver and driver_info may be omitted or empty.
    let mut minimal_adapter = base_receipt();
    minimal_adapter["adapter"]
        .as_object_mut()
        .unwrap()
        .remove("driver");
    minimal_adapter["adapter"]
        .as_object_mut()
        .unwrap()
        .remove("driver_info");
    fs::write(
        &host_receipt,
        serde_json::to_vec_pretty(&minimal_adapter).unwrap(),
    )
    .unwrap();
    let minimal = validate_bevy_host_receipt(&receipt_dir, &host_receipt, &groups[0]).unwrap();
    assert!(minimal.adapter.driver.is_empty());
    assert!(minimal.adapter.driver_info.is_empty());

    // JSON schema & semantic negative sentinels.
    let png_514_file_sha = sha256(&png_514);
    let mut cases: Vec<(&str, Value)> = Vec::new();

    let mut extra_top = base_receipt();
    extra_top["extra"] = json!(true);
    cases.push(("unknown top-level field", extra_top));

    let mut extra_adapter = base_receipt();
    extra_adapter["adapter"]["extra"] = json!("nope");
    cases.push(("unknown adapter field", extra_adapter));

    let mut extra_capture = base_receipt();
    extra_capture["captures"][0]["extra"] = json!(1);
    cases.push(("unknown capture field", extra_capture));

    let mut wrong_backend = base_receipt();
    wrong_backend["backend"] = json!("godot");
    cases.push(("wrong backend", wrong_backend));

    let mut wrong_path = base_receipt();
    wrong_path["path"] = json!("strict_compose");
    cases.push(("strict_compose path refused", wrong_path));

    let mut wrong_adapter_backend = base_receipt();
    wrong_adapter_backend["adapter"]["backend"] = json!("Gl");
    cases.push(("non-Vulkan adapter", wrong_adapter_backend));

    let mut wrong_device_type = base_receipt();
    wrong_device_type["adapter"]["device_type"] = json!("DiscreteGpu");
    cases.push(("non-Cpu adapter", wrong_device_type));

    let mut empty_adapter_name = base_receipt();
    empty_adapter_name["adapter"]["name"] = json!("   ");
    cases.push(("empty adapter name", empty_adapter_name));

    let mut duplicate_readback = base_receipt();
    duplicate_readback["readbacks"] = json!(3);
    cases.push(("readbacks counts duplicate tick", duplicate_readback));

    let mut zero_readbacks = base_receipt();
    zero_readbacks["readbacks"] = json!(0);
    cases.push(("zero readbacks", zero_readbacks));

    let mut missing_capture = base_receipt();
    missing_capture["captures"].as_array_mut().unwrap().pop();
    cases.push(("missing capture entry", missing_capture));

    let mut wrong_tick = base_receipt();
    wrong_tick["captures"][0]["tick"] = json!(515);
    cases.push(("wrong tick", wrong_tick));

    let mut relative_shot = base_receipt();
    relative_shot["captures"][0]["shot"] = json!("pair-a-t514.png");
    cases.push(("relative shot path", relative_shot));

    let mut swapped_shots = base_receipt();
    let s0 = swapped_shots["captures"][0]["shot"].clone();
    let s1 = swapped_shots["captures"][1]["shot"].clone();
    swapped_shots["captures"][0]["shot"] = s1;
    swapped_shots["captures"][1]["shot"] = s0;
    cases.push(("swapped shot paths", swapped_shots));

    let mut relative_state = base_receipt();
    relative_state["captures"][0]["state"] = json!("pair-a-state.json");
    cases.push(("relative state path", relative_state));

    let mut file_sha_instead_of_rgb = base_receipt();
    file_sha_instead_of_rgb["captures"][0]["rgb_sha256"] = json!(png_514_file_sha);
    cases.push((
        "file sha256 instead of RGB24 sha256",
        file_sha_instead_of_rgb,
    ));

    let mut uppercase_sha = base_receipt();
    uppercase_sha["captures"][0]["rgb_sha256"] = json!(rgb_514.to_ascii_uppercase());
    cases.push(("uppercase rgb_sha256", uppercase_sha));

    for (label, bad_json) in cases {
        reset_artifacts();
        fs::write(&host_receipt, serde_json::to_vec_pretty(&bad_json).unwrap()).unwrap();
        assert!(
            validate_bevy_host_receipt(&receipt_dir, &host_receipt, &groups[0]).is_err(),
            "sentinel must fail: {label}"
        );
    }

    // Wrong dimensions (Godot-sized 1280x800 PNG) MUST fail even though psiv-compare can normalize it.
    reset_artifacts();
    let godot_pixels = vec![12u8; 1280 * 800 * 3];
    let godot_png = encode_rgb(1280, 800, &godot_pixels).unwrap();
    fs::write(&entries[0].shot, &godot_png).unwrap();
    let mut bad_dim_receipt = base_receipt();
    bad_dim_receipt["captures"][0]["rgb_sha256"] = json!(sha256(&godot_pixels));
    fs::write(
        &host_receipt,
        serde_json::to_vec_pretty(&bad_dim_receipt).unwrap(),
    )
    .unwrap();
    let err = validate_bevy_host_receipt(&receipt_dir, &host_receipt, &groups[0]).unwrap_err();
    assert!(err.contains("1280x800"), "{err}");

    // Same-tick captures with differing RGB24 pixels MUST fail.
    reset_artifacts();
    let (alt_png, alt_rgb) = solid_retail_png([99, 88, 77]);
    fs::write(&entries[1].shot, &alt_png).unwrap();
    let mut diff_same_tick = base_receipt();
    diff_same_tick["captures"][1]["rgb_sha256"] = json!(alt_rgb);
    fs::write(
        &host_receipt,
        serde_json::to_vec_pretty(&diff_same_tick).unwrap(),
    )
    .unwrap();
    let err = validate_bevy_host_receipt(&receipt_dir, &host_receipt, &groups[0]).unwrap_err();
    assert!(err.contains("same-tick"), "{err}");

    // Non-JSON state file MUST fail.
    reset_artifacts();
    fs::write(&entries[0].state, b"not-json").unwrap();
    fs::write(
        &host_receipt,
        serde_json::to_vec_pretty(&base_receipt()).unwrap(),
    )
    .unwrap();
    assert!(validate_bevy_host_receipt(&receipt_dir, &host_receipt, &groups[0]).is_err());

    // Symlinked shot, state, and host receipt MUST ALL fail.
    let target_dir = scratch.path().join("outside");
    fs::create_dir_all(&target_dir).unwrap();
    let outside_shot = target_dir.join("real.png");
    let outside_state = target_dir.join("real-state.json");
    let outside_receipt = target_dir.join("real-receipt.json");
    fs::write(&outside_shot, &png_514).unwrap();
    fs::write(&outside_state, game_state(514)).unwrap();
    fs::write(
        &outside_receipt,
        serde_json::to_vec_pretty(&base_receipt()).unwrap(),
    )
    .unwrap();

    // Symlinked shot.
    reset_artifacts();
    fs::remove_file(&entries[0].shot).unwrap();
    symlink(&outside_shot, &entries[0].shot).unwrap();
    fs::write(
        &host_receipt,
        serde_json::to_vec_pretty(&base_receipt()).unwrap(),
    )
    .unwrap();
    let err = validate_bevy_host_receipt(&receipt_dir, &host_receipt, &groups[0]).unwrap_err();
    assert!(err.contains("symlink"), "{err}");

    // Symlinked state.
    reset_artifacts();
    fs::remove_file(&entries[0].state).unwrap();
    symlink(&outside_state, &entries[0].state).unwrap();
    fs::write(
        &host_receipt,
        serde_json::to_vec_pretty(&base_receipt()).unwrap(),
    )
    .unwrap();
    let err = validate_bevy_host_receipt(&receipt_dir, &host_receipt, &groups[0]).unwrap_err();
    assert!(err.contains("symlink"), "{err}");

    // Symlinked host receipt.
    reset_artifacts();
    symlink(&outside_receipt, &host_receipt).unwrap();
    let err = validate_bevy_host_receipt(&receipt_dir, &host_receipt, &groups[0]).unwrap_err();
    assert!(err.contains("symlink"), "{err}");
}

mod auto_build;
mod evidence;
mod execution;
