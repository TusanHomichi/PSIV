//! Zero-ROM Linux CLI integration tests for
//! `psiv-native-verify alarm --backend bevy DIR`.

use std::fs;
use std::path::{Path, PathBuf};

use psiv_native_verify::alarm::{
    AlarmDirection, BLUE, GREEN, OUTPUT_FILE, REFERENCE_FILE, stage_label,
};
use psiv_native_verify::sha256;
use psiv_pack::png::{decode as decode_png, encode_rgb};
use serde_json::{Value, json};

use crate::fake_host::HostBehavior;
use crate::{BevyTapeFixture, assert_failed_evidence_receipt, assert_lock_released, read_receipt};

use super::presentation_helpers::{run_cli, solid_rgb_png, write_rgb_png};
use super::{
    RETAIL_H, RETAIL_W, expand_tape, insert_text_chunk, read_json, run_passing_bevy_tape,
    solid_rgb_bytes, write_observations_manifest,
};

const ALARM_TAPE_FRAMES: usize = 68;
const ALARM_FIRST_FRAME: u64 = 4;

fn alarm_stage_color(phase: i64, stage: u8) -> [u8; 3] {
    let level = if phase == 1 {
        usize::from(stage).min(7)
    } else {
        7_usize.saturating_sub(usize::from(stage))
    };
    [238_u8, GREEN[level], BLUE[level]]
}

fn alarm_requests(frame_offset: Option<(usize, i64)>) -> Value {
    let mut rows = Vec::with_capacity(16);
    for (phase, direction) in [(0_i64, AlarmDirection::Out), (1_i64, AlarmDirection::In)] {
        for stage in 1_u8..=8 {
            let idx = (phase * 8 + i64::from(stage) - 1) as usize;
            let base = ALARM_FIRST_FRAME as i64 + (idx as i64) * 4;
            let delta = frame_offset
                .filter(|(target, _)| *target == idx)
                .map_or(0, |(_, shift)| shift);
            let frame = u64::try_from(base + delta).expect("positive alarm frame");
            rows.push(json!({
                "frame": frame,
                "label": stage_label(direction, stage),
                "capture": true,
            }));
        }
    }
    Value::Array(rows)
}

fn alarm_stage_pngs(
    pixel_override: Option<(usize, [u8; 3])>,
) -> Vec<(usize, Vec<u8>, Option<String>)> {
    let mut out = Vec::with_capacity(16);
    for (phase, _direction) in [(0_i64, AlarmDirection::Out), (1_i64, AlarmDirection::In)] {
        for stage in 1_u8..=8 {
            let idx = (phase * 8 + i64::from(stage) - 1) as usize;
            let mut rgb = solid_rgb_bytes(RETAIL_W, RETAIL_H, alarm_stage_color(phase, stage));
            if let Some((target, pixel)) = pixel_override
                && target == idx
            {
                rgb[..3].copy_from_slice(&pixel);
            }
            let rgb_sha = sha256(&rgb);
            let png = encode_rgb(RETAIL_W, RETAIL_H, &rgb).expect("encode 320x224 alarm PNG");
            out.push((idx, png, Some(rgb_sha)));
        }
    }
    out
}

fn blank_alarm_pngs() -> Vec<(usize, Vec<u8>, Option<String>)> {
    let rgb = solid_rgb_bytes(RETAIL_W, RETAIL_H, [0, 0, 0]);
    let rgb_sha = sha256(&rgb);
    let png = solid_rgb_png(RETAIL_W, RETAIL_H, [0, 0, 0]);
    (0..16)
        .map(|idx| (idx, png.clone(), Some(rgb_sha.clone())))
        .collect()
}

fn build_passing_alarm_run(
    fixture: &BevyTapeFixture,
    tape_sha: &str,
    name: &str,
    frame_offset: Option<(usize, i64)>,
    pngs: Vec<(usize, Vec<u8>, Option<String>)>,
) -> PathBuf {
    let obs = write_observations_manifest(
        &fixture.checkout.dir,
        &format!("obs-alarm-{name}.json"),
        tape_sha,
        alarm_requests(frame_offset),
    );
    let behavior = HostBehavior {
        replace_observation_pngs: pngs,
        ..HostBehavior::default()
    };
    run_passing_bevy_tape(fixture, name, &behavior, &obs)
}

#[track_caller]
fn assert_alarm_hard_rejected(dir: &Path, case: &str) {
    let output_path = dir.join(OUTPUT_FILE);
    let _ = fs::remove_file(&output_path);
    let output = run_cli(&["alarm", "--backend", "bevy", dir.to_str().unwrap()]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "case={case}: expected exit 1\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        !stderr.trim().is_empty(),
        "case={case}: expected diagnostic on stderr\nstdout:\n{stdout}"
    );
    assert!(
        !output_path.exists(),
        "case={case}: must not write {} on refusal or integrity failure",
        output_path.display()
    );
}

#[test]
fn alarm_bevy_passes_on_exact_four_tick_sequence_and_writes_verdict() {
    let fixture = BevyTapeFixture::new("bevy-alarm-pass");
    let tape_sha = expand_tape(&fixture, ALARM_TAPE_FRAMES);
    let out = build_passing_alarm_run(&fixture, &tape_sha, "pass", None, alarm_stage_pngs(None));

    let receipt = read_receipt(&out);
    assert_eq!(
        receipt["evidence"]["graphics"]["captures"]
            .as_array()
            .unwrap()
            .len(),
        16
    );
    assert_eq!(receipt["evidence"]["graphics"]["readbacks"], json!(16));

    let pass = run_cli(&["alarm", "--backend", "bevy", out.to_str().unwrap()]);
    let stdout = String::from_utf8_lossy(&pass.stdout);
    let stderr = String::from_utf8_lossy(&pass.stderr);
    assert_eq!(
        pass.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );

    let output_path = out.join(OUTPUT_FILE);
    assert!(
        stdout.contains(&format!(
            "Alarm pixels and cadence: PASS ({})",
            output_path.display()
        )),
        "stdout:\n{stdout}"
    );

    let report = read_json(&output_path);
    assert_eq!(report["reference"], json!(REFERENCE_FILE));
    assert_eq!(report["complete"], json!(true));
    let frames = report["frames"].as_array().expect("alarm frames array");
    assert_eq!(frames.len(), 16);
    for frame in frames {
        assert_eq!(frame["pixels_different"], json!(0), "frame={frame}");
        assert_eq!(frame["red_pixels_different"], json!(0), "frame={frame}");
        assert_eq!(frame["tick_error"], json!(0), "frame={frame}");
    }
    assert_eq!(
        report["stage_ticks"]["alarm-out-1"],
        json!(ALARM_FIRST_FRAME)
    );
    assert_eq!(
        report["stage_ticks"]["alarm-in-8"],
        json!(ALARM_FIRST_FRAME + 15 * 4)
    );

    // Inline `--backend=bevy` form produces the same passing verdict.
    fs::remove_file(&output_path).expect("remove prior alarm-pixels.json");
    let inline = run_cli(&["alarm", "--backend=bevy", out.to_str().unwrap()]);
    assert_eq!(
        inline.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&inline.stdout),
        String::from_utf8_lossy(&inline.stderr),
    );
    assert_eq!(read_json(&output_path), report);
}

#[test]
fn alarm_bevy_rejects_wrong_cadence_wrong_pixels_and_blank_captures_through_passing_receipts() {
    let fixture = BevyTapeFixture::new("bevy-alarm-domain-neg");
    let tape_sha = expand_tape(&fixture, ALARM_TAPE_FRAMES);

    // 1. One frame off the four-frame cadence through a genuine passing tape receipt.
    let bad_cadence_out = build_passing_alarm_run(
        &fixture,
        &tape_sha,
        "bad-cadence",
        Some((1, 1)),
        alarm_stage_pngs(None),
    );
    let cadence = run_cli(&[
        "alarm",
        "--backend",
        "bevy",
        bad_cadence_out.to_str().unwrap(),
    ]);
    assert_eq!(
        cadence.status.code(),
        Some(1),
        "stderr={}",
        String::from_utf8_lossy(&cadence.stderr)
    );
    assert!(
        String::from_utf8_lossy(&cadence.stdout).contains("Alarm pixels and cadence: FAIL"),
        "stdout={}",
        String::from_utf8_lossy(&cadence.stdout)
    );
    let cadence_report = read_json(&bad_cadence_out.join(OUTPUT_FILE));
    assert_eq!(cadence_report["complete"], json!(false));
    assert_eq!(cadence_report["frames"][1]["tick_error"], json!(1));
    assert_eq!(cadence_report["frames"][1]["pixels_different"], json!(0));

    // 2. Altered pixel (red + green + blue) through a genuine passing tape receipt.
    let bad_rgb_out = build_passing_alarm_run(
        &fixture,
        &tape_sha,
        "bad-rgb",
        None,
        alarm_stage_pngs(Some((0, [0, 0, 0]))),
    );
    let bad_rgb = run_cli(&["alarm", "--backend", "bevy", bad_rgb_out.to_str().unwrap()]);
    assert_eq!(bad_rgb.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_rgb.stdout).contains("Alarm pixels and cadence: FAIL"),
        "stdout={}",
        String::from_utf8_lossy(&bad_rgb.stdout)
    );
    let rgb_report = read_json(&bad_rgb_out.join(OUTPUT_FILE));
    assert_eq!(rgb_report["complete"], json!(false));
    assert_eq!(rgb_report["frames"][0]["pixels_different"], json!(1));
    assert_eq!(rgb_report["frames"][0]["red_pixels_different"], json!(1));

    // 3. Altered pixel (green only) through a genuine passing tape receipt.
    let bad_green_out = build_passing_alarm_run(
        &fixture,
        &tape_sha,
        "bad-green",
        None,
        alarm_stage_pngs(Some((0, [238, GREEN[5], BLUE[6]]))),
    );
    let bad_green = run_cli(&[
        "alarm",
        "--backend",
        "bevy",
        bad_green_out.to_str().unwrap(),
    ]);
    assert_eq!(bad_green.status.code(), Some(1));
    let green_report = read_json(&bad_green_out.join(OUTPUT_FILE));
    assert_eq!(green_report["complete"], json!(false));
    assert_eq!(green_report["frames"][0]["pixels_different"], json!(1));
    assert_eq!(green_report["frames"][0]["red_pixels_different"], json!(0));

    // 4. All-black captures cannot prove a palette ramp and fail before writing output.
    let blank_out = build_passing_alarm_run(&fixture, &tape_sha, "blank", None, blank_alarm_pngs());
    assert_alarm_hard_rejected(&blank_out, "blank-alarm-captures");
}

#[test]
fn alarm_bevy_rejects_post_verification_file_tampering() {
    let fixture = BevyTapeFixture::new("bevy-alarm-tamper-neg");
    let tape_sha = expand_tape(&fixture, ALARM_TAPE_FRAMES);
    let out = build_passing_alarm_run(&fixture, &tape_sha, "tamper", None, alarm_stage_pngs(None));

    // Baseline passes before tampering.
    let baseline = run_cli(&["alarm", "--backend", "bevy", out.to_str().unwrap()]);
    assert_eq!(baseline.status.code(), Some(0));

    let shot_path = out.join("native/observations/alarm-out-1.png");
    let orig_png = fs::read(&shot_path).expect("read original alarm-out-1.png");
    let orig_decoded = decode_png(&orig_png).expect("decode original alarm-out-1.png");

    // 1. Switched PNG with identical RGB24 pixels but distinct file hash.
    let same_pixels_png = insert_text_chunk(&orig_png, b"tamper\0post-verify");
    assert_ne!(sha256(&orig_png), sha256(&same_pixels_png));
    assert_eq!(
        decode_png(&same_pixels_png)
            .expect("decode tEXt PNG")
            .pixels,
        orig_decoded.pixels
    );
    fs::write(&shot_path, &same_pixels_png).expect("write same-pixel switched PNG");
    assert_alarm_hard_rejected(&out, "switched-png-same-pixels-different-hash");

    // 2. Switched PNG with different pixels and file hash must fail before writing verdict.
    fs::write(&shot_path, solid_rgb_png(RETAIL_W, RETAIL_H, [1, 2, 3]))
        .expect("write different-pixel switched PNG");
    assert_alarm_hard_rejected(&out, "switched-png-different-pixels");
    fs::write(&shot_path, &orig_png).expect("restore original alarm-out-1.png");

    // 3. Modified native/native.json file hash after verification.
    let native_path = out.join("native/native.json");
    let orig_native = fs::read(&native_path).expect("read original native.json");
    let mut mutated_native = orig_native.clone();
    mutated_native.push(b'\n');
    fs::write(&native_path, &mutated_native).expect("write modified native.json");
    assert_alarm_hard_rejected(&out, "modified-native-json-hash");
    fs::write(&native_path, &orig_native).expect("restore original native.json");

    // 4. Modified request.json file hash after verification.
    let request_path = out.join("request.json");
    let orig_request = fs::read(&request_path).expect("read original request.json");
    let mut mutated_request = orig_request.clone();
    mutated_request.push(b'\n');
    fs::write(&request_path, &mutated_request).expect("write modified request.json");
    assert_alarm_hard_rejected(&out, "modified-request-json-hash");
    fs::write(&request_path, &orig_request).expect("restore original request.json");

    // Restored directory passes again.
    let restored = run_cli(&["alarm", "--backend", "bevy", out.to_str().unwrap()]);
    assert_eq!(restored.status.code(), Some(0));
}

#[test]
fn alarm_bevy_rejects_missing_failing_forged_and_godot_layout_receipts() {
    let fixture = BevyTapeFixture::new("bevy-alarm-receipt-neg");
    let tape_sha = expand_tape(&fixture, ALARM_TAPE_FRAMES);

    // 1. Real failing Bevy tape receipt (host exits 1 despite writing valid alarm PNGs).
    let fail_obs = write_observations_manifest(
        &fixture.checkout.dir,
        "obs-alarm-failing-host.json",
        &tape_sha,
        alarm_requests(None),
    );
    let (fail_host, _) = fixture.write_host(
        "alarm-host-fail",
        &HostBehavior {
            replace_observation_pngs: alarm_stage_pngs(None),
            exit_code: 1,
            ..HostBehavior::default()
        },
    );
    let (fail_run, fail_out) = fixture.run_bevy(
        "out-alarm-host-fail",
        &fail_host,
        &["--observations", fail_obs.to_str().unwrap()],
        &[],
    );
    assert_failed_evidence_receipt(&fail_run, &fail_out, "alarm-host-exit-1");
    assert_lock_released(&fixture.lock_file);
    assert_alarm_hard_rejected(&fail_out, "failing-tape-receipt");

    // 2. Missing receipt.json and forged backend receipt on an otherwise valid run.
    let out = build_passing_alarm_run(
        &fixture,
        &tape_sha,
        "missing-receipt",
        None,
        alarm_stage_pngs(None),
    );
    let receipt_path = out.join("receipt.json");
    let orig_receipt = fs::read(&receipt_path).expect("read original receipt.json");
    fs::remove_file(&receipt_path).expect("remove receipt.json");
    assert_alarm_hard_rejected(&out, "missing-receipt");

    // Even when the host report and the PNG agree, require the independent verifier's
    // file digest. Matching only the host's two hashes lets this substitution pass.
    let mut wrong_digest: Value = serde_json::from_slice(&orig_receipt).unwrap();
    let digest =
        &mut wrong_digest["evidence"]["files"]["native/observations/alarm-out-1.png"]["sha256"];
    assert_eq!(digest.as_str().unwrap().len(), 64);
    *digest = json!("f".repeat(64));
    fs::write(&receipt_path, serde_json::to_vec(&wrong_digest).unwrap()).unwrap();
    assert_alarm_hard_rejected(&out, "wrong-verifier-digest");

    let mut wrong_backend: Value = serde_json::from_slice(&orig_receipt).unwrap();
    wrong_backend["backend"] = json!("godot");
    fs::write(
        &receipt_path,
        serde_json::to_string_pretty(&wrong_backend).unwrap(),
    )
    .expect("write non-bevy receipt");
    assert_alarm_hard_rejected(&out, "non-bevy-receipt");

    // 3. Valid Godot-layout alarm directory (no Bevy receipt or native/ subdir).
    let godot_dir = fixture.checkout.dir.join("godot-alarm-dir");
    let shots_dir = godot_dir.join("observations");
    fs::create_dir_all(&shots_dir).expect("create godot alarm observations dir");
    let mut rows = Vec::with_capacity(16);
    for (phase, direction) in [(0_i64, AlarmDirection::Out), (1_i64, AlarmDirection::In)] {
        for stage in 1_u8..=8 {
            let label = stage_label(direction, stage);
            let pixel = alarm_stage_color(phase, stage);
            write_rgb_png(&shots_dir.join(format!("{label}.png")), 1, 1, &pixel);
            rows.push(json!({
                "label": label,
                "frame": ALARM_FIRST_FRAME as i64 + (phase * 8 + i64::from(stage) - 1) * 4,
                "state": {},
            }));
        }
    }
    fs::write(
        godot_dir.join("native.json"),
        serde_json::to_string(&json!({"observations": rows})).unwrap(),
    )
    .expect("write godot alarm native.json");

    // 3. Default backend (Bevy) also rejects a Godot-layout alarm directory.
    let godot_pass = run_cli(&["alarm", godot_dir.to_str().unwrap()]);
    assert_eq!(godot_pass.status.code(), Some(1));
    assert_alarm_hard_rejected(&godot_dir, "godot-layout-dir-rejected-by-bevy");
}

#[test]
fn alarm_rejects_replay_directory_links_with_or_without_trailing_separators() {
    use std::os::unix::fs::symlink;

    let fixture = BevyTapeFixture::new("bevy-alarm-directory-link");
    let tape_sha = expand_tape(&fixture, ALARM_TAPE_FRAMES);
    let out = build_passing_alarm_run(
        &fixture,
        &tape_sha,
        "link-check",
        None,
        alarm_stage_pngs(None),
    );
    let alias = out.with_file_name("linked-output");
    symlink(&out, &alias).unwrap();
    for suffix in ["", "/", "/.", "/./"] {
        let path = format!("{}{suffix}", alias.display());
        let output = run_cli(&["alarm", "--backend", "bevy", &path]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(1),
            "accepted {path}\nstderr:\n{stderr}"
        );
        assert!(
            stderr.contains("expected a real replay directory"),
            "path={path}: expected a real replay directory diagnostic\nstderr:\n{stderr}"
        );
        assert!(!out.join(OUTPUT_FILE).exists());
    }
    let baseline = run_cli(&["alarm", "--backend", "bevy", out.to_str().unwrap()]);
    assert_eq!(baseline.status.code(), Some(0));
}
