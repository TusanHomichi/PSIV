//! Hermetic Linux zero-ROM CLI integration tests for rendered observation
//! captures (`--observations` with `capture: true`) on
//! `psiv-native-verify tape --backend bevy`.
//!
//! Covers verified array and SHA-pinned manifest observation captures,
//! same-frame shared readbacks, retained `evidence.files` and
//! `evidence.graphics` receipts, default no-graphics behavior on state-only
//! observations, and post-launch evidence negative controls.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use psiv_data::capture::{
    BEVY_BACKEND_NAME, BEVY_LIVE_PLANES_PATH, BEVY_REQUIRED_ADAPTER_BACKEND,
    BEVY_REQUIRED_ADAPTER_DEVICE_TYPE, BevyAdapterReceipt, CaptureReceipt,
};
use psiv_data::tape_replay::{ReplayResult, TapeReplayReport, TapeReplayRequest};
use psiv_native_verify::sha256;
use psiv_pack::png::{decode as decode_png, encode_indexed, encode_rgb};
use serde_json::{Map, Value, json};

use crate::fake_host::HostBehavior;
use crate::{
    BevyTapeFixture, HANDOFF_TICK, OBS0_FRAME, OBS1_FRAME, assert_failed_evidence_receipt,
    assert_lock_released, read_host_record, read_receipt,
};

const RETAIL_W: u32 = 320;
const RETAIL_H: u32 = 224;

fn solid_rgb(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
    let count = (width as usize) * (height as usize);
    let mut pixels = Vec::with_capacity(count * 3);
    for _ in 0..count {
        pixels.extend_from_slice(&color);
    }
    pixels
}

fn solid_rgb_png(width: u32, height: u32, color: [u8; 3]) -> (Vec<u8>, String) {
    let rgb = solid_rgb(width, height, color);
    let png = encode_rgb(width, height, &rgb).expect("encode RGB24 PNG");
    (png, sha256(&rgb))
}

fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

/// Insert a valid ancillary `tEXt` chunk right before `IEND` so the PNG
/// decodes to identical RGB24 pixels while having distinct file bytes.
fn insert_text_chunk(png: &[u8], payload: &[u8]) -> Vec<u8> {
    const IEND_LEN: usize = 12;
    assert!(
        png.len() > IEND_LEN && &png[png.len() - 8..png.len() - 4] == b"IEND",
        "expected standard PNG ending in IEND"
    );
    let split = png.len() - IEND_LEN;
    let mut out = Vec::with_capacity(png.len() + IEND_LEN + payload.len());
    out.extend_from_slice(&png[..split]);
    let length = u32::try_from(payload.len()).expect("tEXt payload length");
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(b"tEXt");
    out.extend_from_slice(payload);
    let mut crc_input = Vec::with_capacity(4 + payload.len());
    crc_input.extend_from_slice(b"tEXt");
    crc_input.extend_from_slice(payload);
    out.extend_from_slice(&crc32_ieee(&crc_input).to_be_bytes());
    out.extend_from_slice(&png[split..]);
    out
}

fn write_observations_file(dir: &Path, name: &str, value: &Value) -> PathBuf {
    let path = dir.join(name);
    fs::write(
        &path,
        serde_json::to_string_pretty(value).expect("encode observations JSON"),
    )
    .expect("write observations JSON");
    path
}

fn sorted_dir_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()))
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn capture_observations_verify_for_array_and_sha_pinned_manifest_with_shared_readbacks() {
    let fixture = BevyTapeFixture::new("bevy-tape-graphics-ok");
    let tape_sha = sha256(&fs::read(&fixture.tape).expect("read tape"));
    let (host, record_path) = fixture.write_host("graphics-ok", &HostBehavior::default());

    // 1. SHA-pinned manifest mixing same-frame captures, state-only rows, and a
    // second captured frame. Same-frame captures share one readback.
    let manifest_obs = write_observations_file(
        &fixture.checkout.dir,
        "obs-manifest-capture.json",
        &json!({
            "tape_sha256": tape_sha,
            "requests": [
                {"frame": OBS0_FRAME, "label": "mid_first", "capture": true},
                {"frame": OBS0_FRAME, "label": "mid_state", "capture": false},
                {"frame": OBS0_FRAME, "label": "mid_second", "capture": true},
                {"frame": OBS1_FRAME, "label": "end_shot", "capture": true},
                {"frame": OBS1_FRAME, "label": "end_state"}
            ]
        }),
    );

    let (output, out) = fixture.run_bevy(
        "out-manifest-capture",
        &host,
        &["--observations", manifest_obs.to_str().unwrap()],
        &[
            ("DISPLAY", ":99"),
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("WGPU_BACKEND", "gl"),
            ("PSIV_SETTINGS", "/tmp/forbidden-settings.json"),
            ("PSIV_AUTOSTART", "must-be-stripped"),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert_lock_released(&fixture.lock_file);
    fixture.assert_no_decoys_invoked();

    // Host ran display-free with strict PSIV_* isolation and private empty dirs.
    let record = read_host_record(&record_path);
    assert_eq!(record.display_env, None);
    assert_eq!(record.wayland_display_env, None);
    assert_eq!(
        record
            .psiv_env
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["PSIV_RUNTIME_PACK", "PSIV_SAVE_DIR"]
    );
    assert_eq!(record.out_dir_was_empty, Some(true));
    assert_eq!(record.out_dir_mode, Some(0o700));

    // Retained request preserves all five observation entries in order.
    let request: TapeReplayRequest =
        serde_json::from_str(&fs::read_to_string(out.join("request.json")).unwrap())
            .expect("decode request.json");
    assert_eq!(request.observations.len(), 5);
    assert_eq!(request.observations[0].capture, Some(true));
    assert_eq!(request.observations[1].capture, Some(false));
    assert_eq!(request.observations[2].capture, Some(true));
    assert_eq!(request.observations[3].capture, Some(true));
    assert_eq!(request.observations[4].capture, None);

    // native/observations is a real 0700 directory containing only captured PNGs.
    let obs_dir = out.join("native/observations");
    let obs_meta = fs::symlink_metadata(&obs_dir).expect("stat native/observations");
    assert!(!obs_meta.file_type().is_symlink());
    assert!(obs_meta.is_dir());
    assert_eq!(obs_meta.permissions().mode() & 0o777, 0o700);
    assert_eq!(
        sorted_dir_names(&obs_dir),
        vec!["end_shot.png", "mid_first.png", "mid_second.png"]
    );

    // Retained native/native.json decodes strictly with typed graphics receipt.
    let report: TapeReplayReport =
        serde_json::from_str(&fs::read_to_string(out.join("native/native.json")).unwrap())
            .expect("decode native.json");
    assert_eq!(report.result, ReplayResult::Pass);
    let graphics: &CaptureReceipt<BevyAdapterReceipt> = report
        .graphics
        .as_ref()
        .expect("capture run must include report.graphics");
    assert_eq!(graphics.backend, BEVY_BACKEND_NAME);
    assert_eq!(graphics.path, BEVY_LIVE_PLANES_PATH);
    graphics
        .adapter
        .validate_software_vulkan()
        .expect("valid software Vulkan adapter");
    assert_eq!(
        graphics.readbacks, 2,
        "same-frame captures must share one readback"
    );
    assert_eq!(graphics.captures.len(), 3);
    assert_eq!(graphics.captures[0].tick, HANDOFF_TICK + OBS0_FRAME);
    assert_eq!(graphics.captures[1].tick, HANDOFF_TICK + OBS0_FRAME);
    assert_eq!(graphics.captures[2].tick, HANDOFF_TICK + OBS1_FRAME);
    assert_eq!(
        graphics.captures[0].rgb_sha256, graphics.captures[1].rgb_sha256,
        "same-frame captures must report identical RGB24 digest"
    );
    assert_ne!(
        graphics.captures[0].rgb_sha256, graphics.captures[2].rgb_sha256,
        "distinct frames must report distinct RGB24 digests"
    );

    let canonical_report = fs::canonicalize(out.join("native/native.json")).unwrap();
    let rows = report.observations.as_ref().expect("recorded observations");
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[1].capture, None);
    assert_eq!(rows[1].capture_file_sha256, None);
    assert_eq!(rows[4].capture, None);
    assert_eq!(rows[4].capture_file_sha256, None);

    let receipt = read_receipt(&out);
    assert_eq!(receipt["backend"], json!("bevy"));
    assert_eq!(receipt["pass"], json!(true));
    assert_eq!(receipt["evidence_errors"], json!([]));
    assert_eq!(
        receipt["evidence"]["graphics"],
        serde_json::to_value(graphics).unwrap(),
        "receipt evidence.graphics must match verified host graphics block"
    );

    let expected_captures = [
        (0usize, 0usize, "mid_first"),
        (2usize, 1usize, "mid_second"),
        (3usize, 2usize, "end_shot"),
    ];
    for (row_idx, cap_idx, label) in expected_captures {
        let rel = format!("native/observations/{label}.png");
        let abs = out.join(&rel);
        let png_bytes = fs::read(&abs).unwrap_or_else(|e| panic!("read {rel}: {e}"));
        let file_sha = sha256(&png_bytes);
        let decoded = decode_png(&png_bytes).unwrap_or_else(|e| panic!("decode {rel}: {e}"));
        assert_eq!(
            (decoded.width, decoded.height),
            (RETAIL_W as usize, RETAIL_H as usize)
        );
        assert_eq!(decoded.colour, 2);
        assert!(decoded.trns.is_empty());

        let cap = &graphics.captures[cap_idx];
        let cap_shot_path = Path::new(&cap.shot);
        let cap_state_path = Path::new(cap.state.as_deref().expect("capture state path"));
        assert!(cap_shot_path.is_absolute(), "capture shot must be absolute");
        assert!(
            cap_state_path.is_absolute(),
            "capture state must be absolute"
        );
        assert_eq!(cap.rgb_sha256, sha256(&decoded.pixels));
        assert_eq!(
            fs::canonicalize(cap_shot_path).unwrap(),
            fs::canonicalize(&abs).unwrap()
        );
        assert_eq!(fs::canonicalize(cap_state_path).unwrap(), canonical_report);
        assert_eq!(rows[row_idx].capture.as_deref(), Some(cap.shot.as_str()));
        assert_eq!(
            rows[row_idx].capture_file_sha256.as_deref(),
            Some(file_sha.as_str())
        );
        assert_eq!(
            receipt["evidence"]["files"][rel.as_str()]["sha256"],
            json!(file_sha),
            "missing or mismatched evidence.files sha256 for {rel}"
        );
    }
    assert_eq!(
        fs::read(obs_dir.join("mid_first.png")).unwrap(),
        fs::read(obs_dir.join("mid_second.png")).unwrap(),
        "same-frame captures must write identical PNG bytes"
    );
    assert!(
        receipt["evidence"]["files"]
            .get("native/observations/mid_state.png")
            .is_none()
    );
    assert!(
        receipt["evidence"]["files"]
            .get("native/observations/end_state.png")
            .is_none()
    );

    // 2. Array-form --observations with capture: true also verifies cleanly.
    let array_obs = write_observations_file(
        &fixture.checkout.dir,
        "obs-array-capture.json",
        &json!([
            {"frame": OBS0_FRAME, "label": "array_shot", "capture": true},
            {"frame": OBS1_FRAME, "label": "array_state"}
        ]),
    );
    let (array_out_res, array_out) = fixture.run_bevy(
        "out-array-capture",
        &host,
        &["--observations", array_obs.to_str().unwrap()],
        &[],
    );
    assert_eq!(
        array_out_res.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&array_out_res.stdout),
        String::from_utf8_lossy(&array_out_res.stderr),
    );
    let array_report: TapeReplayReport =
        serde_json::from_str(&fs::read_to_string(array_out.join("native/native.json")).unwrap())
            .expect("decode array native.json");
    let array_graphics = array_report
        .graphics
        .as_ref()
        .expect("array capture run must include graphics");
    assert_eq!(array_graphics.readbacks, 1);
    assert_eq!(array_graphics.captures.len(), 1);
    assert_eq!(array_graphics.captures[0].tick, HANDOFF_TICK + OBS0_FRAME);
    let array_png = fs::read(array_out.join("native/observations/array_shot.png")).unwrap();
    let array_receipt = read_receipt(&array_out);
    assert_eq!(array_receipt["backend"], json!("bevy"));
    assert_eq!(array_receipt["pass"], json!(true));
    assert_eq!(array_receipt["evidence_errors"], json!([]));
    assert_eq!(
        array_receipt["evidence"]["files"]["native/observations/array_shot.png"]["sha256"],
        json!(sha256(&array_png))
    );
    assert_eq!(
        array_receipt["evidence"]["graphics"],
        serde_json::to_value(array_graphics).unwrap()
    );

    // 3. State-only observations omit graphics and native/observations by default.
    let (state_res, state_out) = fixture.run_bevy(
        "out-state-only",
        &host,
        &[
            "--observations",
            fixture.observations_file.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(
        state_res.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&state_res.stdout),
        String::from_utf8_lossy(&state_res.stderr),
    );
    assert!(!state_out.join("native/observations").exists());
    let state_report: TapeReplayReport =
        serde_json::from_str(&fs::read_to_string(state_out.join("native/native.json")).unwrap())
            .expect("decode state-only native.json");
    assert!(state_report.graphics.is_none());
    let state_receipt = read_receipt(&state_out);
    assert_eq!(state_receipt["pass"], json!(true));
    assert!(
        state_receipt["evidence"]
            .get("graphics")
            .is_none_or(Value::is_null)
    );
    assert_lock_released(&fixture.lock_file);
    fixture.assert_no_decoys_invoked();
}

#[test]
fn planted_files_and_symlinked_observation_artifacts_fail_despite_host_pass() {
    let fixture = BevyTapeFixture::new("bevy-tape-graphics-planted-neg");
    let capture_obs = write_observations_file(
        &fixture.checkout.dir,
        "obs-single-capture.json",
        &json!([{"frame": OBS0_FRAME, "label": "shot_a", "capture": true}]),
    );
    let (decoy_png, _) = solid_rgb_png(RETAIL_W, RETAIL_H, [12, 34, 56]);

    let cases: Vec<(&str, &Path, HostBehavior)> = vec![
        (
            "planted-extra-file-in-observations",
            &capture_obs,
            HostBehavior {
                plant_observation_files: vec![("planted.png".to_owned(), decoy_png.clone())],
                ..HostBehavior::default()
            },
        ),
        (
            "planted-observation-on-state-only",
            &fixture.observations_file,
            HostBehavior {
                plant_observation_files: vec![("mid_field.png".to_owned(), decoy_png)],
                ..HostBehavior::default()
            },
        ),
        (
            "symlinked-observations-dir",
            &capture_obs,
            HostBehavior {
                symlink_observations_dir: Some(fixture.checkout.dir.join("external-obs-dir")),
                ..HostBehavior::default()
            },
        ),
        (
            "symlinked-observation-png",
            &capture_obs,
            HostBehavior {
                symlink_observation_png: Some((0, fixture.checkout.dir.join("external-shot.png"))),
                ..HostBehavior::default()
            },
        ),
    ];

    for (name, obs_path, behavior) in cases {
        let (host, _) = fixture.write_host(name, &behavior);
        let (output, out) = fixture.run_bevy(
            &format!("out-{name}"),
            &host,
            &["--observations", obs_path.to_str().unwrap()],
            &[],
        );
        assert_failed_evidence_receipt(&output, &out, name);
        assert_lock_released(&fixture.lock_file);
    }
    fixture.assert_no_decoys_invoked();
}

#[test]
fn substituted_truncated_malformed_and_wrong_rgb_digest_pngs_fail_despite_host_pass() {
    let fixture = BevyTapeFixture::new("bevy-tape-graphics-png-neg");
    let capture_obs = write_observations_file(
        &fixture.checkout.dir,
        "obs-png-neg.json",
        &json!([{"frame": OBS0_FRAME, "label": "shot_a", "capture": true}]),
    );
    let obs_args = ["--observations", capture_obs.to_str().unwrap()];

    let (substituted_png, wrong_rgb_sha) = solid_rgb_png(RETAIL_W, RETAIL_H, [7, 11, 13]);

    // Indexed PNG that expands to valid 320x224 RGB24 pixels with matching hashes.
    let indexed_color = [40, 80, 120];
    let indexed_rgb_sha = sha256(&solid_rgb(RETAIL_W, RETAIL_H, indexed_color));
    let indexed_png = encode_indexed(
        RETAIL_W,
        RETAIL_H,
        &vec![0u8; (RETAIL_W as usize) * (RETAIL_H as usize)],
        &[indexed_color],
        &[],
    )
    .expect("encode 320x224 indexed PNG");

    // Valid RGB24 PNG with wrong dimensions (160x112) and matching hashes.
    let (wrong_dim_png, wrong_dim_rgb_sha) = solid_rgb_png(160, 112, [90, 120, 150]);

    let actual_rgb = crate::fake_host::render_frame_rgb(OBS0_FRAME, 0);
    let png = encode_rgb(RETAIL_W, RETAIL_H, &actual_rgb).unwrap();
    let same_pixels = insert_text_chunk(&png, b"probe\0different container");
    assert_ne!(sha256(&png), sha256(&same_pixels));
    assert_eq!(decode_png(&same_pixels).unwrap().pixels, actual_rgb);
    // Duplicate the complete, CRC-correct header and report the new file hash.
    let duplicate_header = [&png[..33], &png[8..]].concat();

    let cases: Vec<(&str, HostBehavior)> = vec![
        (
            "same-pixels-different-file",
            HostBehavior {
                substitute_observation_png: Some((0, same_pixels)),
                ..HostBehavior::default()
            },
        ),
        (
            "two-headers",
            HostBehavior {
                replace_observation_pngs: vec![(0, duplicate_header, None)],
                ..HostBehavior::default()
            },
        ),
        (
            "substituted-png-bytes",
            HostBehavior {
                substitute_observation_png: Some((0, substituted_png)),
                ..HostBehavior::default()
            },
        ),
        (
            "substituted-indexed-png",
            HostBehavior {
                replace_observation_pngs: vec![(0, indexed_png, Some(indexed_rgb_sha))],
                ..HostBehavior::default()
            },
        ),
        (
            "truncated-png",
            HostBehavior {
                truncate_observation_png: Some((0, 32)),
                ..HostBehavior::default()
            },
        ),
        (
            "malformed-dimensions-png",
            HostBehavior {
                replace_observation_pngs: vec![(0, wrong_dim_png, Some(wrong_dim_rgb_sha))],
                ..HostBehavior::default()
            },
        ),
        (
            "wrong-rgb-digest-matching-file-hash",
            HostBehavior {
                report_pointer_patches: vec![(
                    "/graphics/captures/0/rgb_sha256".to_owned(),
                    json!(wrong_rgb_sha),
                )],
                ..HostBehavior::default()
            },
        ),
    ];

    for (name, behavior) in cases {
        let (host, _) = fixture.write_host(name, &behavior);
        let (output, out) = fixture.run_bevy(&format!("out-{name}"), &host, &obs_args, &[]);
        assert_failed_evidence_receipt(&output, &out, name);
        assert_lock_released(&fixture.lock_file);
    }
    fixture.assert_no_decoys_invoked();
}

#[test]
fn wrong_adapter_metadata_and_capture_counts_fail_despite_host_pass() {
    let fixture = BevyTapeFixture::new("bevy-tape-graphics-meta-neg");
    let single_obs = write_observations_file(
        &fixture.checkout.dir,
        "obs-meta-single.json",
        &json!([{"frame": OBS0_FRAME, "label": "shot_a", "capture": true}]),
    );
    let two_obs = write_observations_file(
        &fixture.checkout.dir,
        "obs-meta-two.json",
        &json!([
            {"frame": OBS0_FRAME, "label": "shot_a", "capture": true},
            {"frame": OBS1_FRAME, "label": "shot_b", "capture": true}
        ]),
    );

    let mut unrequested_graphics = Map::new();
    unrequested_graphics.insert(
        "graphics".to_owned(),
        json!({
            "backend": BEVY_BACKEND_NAME,
            "path": BEVY_LIVE_PLANES_PATH,
            "adapter": {
                "name": "llvmpipe (LLVM 19.1.7, 256 bits)",
                "backend": BEVY_REQUIRED_ADAPTER_BACKEND,
                "device_type": BEVY_REQUIRED_ADAPTER_DEVICE_TYPE,
                "driver": "llvmpipe",
                "driver_info": "Mesa 25.0.0"
            },
            "captures": [],
            "readbacks": 0
        }),
    );

    let cases: Vec<(&str, &Path, HostBehavior)> = vec![
        (
            "wrong-adapter-backend",
            &single_obs,
            HostBehavior {
                report_pointer_patches: vec![("/graphics/adapter/backend".to_owned(), json!("Gl"))],
                ..HostBehavior::default()
            },
        ),
        (
            "wrong-adapter-device-type",
            &single_obs,
            HostBehavior {
                report_pointer_patches: vec![(
                    "/graphics/adapter/device_type".to_owned(),
                    json!("DiscreteGpu"),
                )],
                ..HostBehavior::default()
            },
        ),
        (
            "wrong-adapter-blank-name",
            &single_obs,
            HostBehavior {
                report_pointer_patches: vec![("/graphics/adapter/name".to_owned(), json!("   "))],
                ..HostBehavior::default()
            },
        ),
        (
            "scheduled-source-save-in-replay",
            &single_obs,
            HostBehavior {
                graphics_source_save: Some(psiv_data::capture::CaptureSave {
                    slot: 1,
                    sha256: "ab".repeat(32),
                }),
                ..HostBehavior::default()
            },
        ),
        (
            "wrong-graphics-backend",
            &single_obs,
            HostBehavior {
                report_pointer_patches: vec![("/graphics/backend".to_owned(), json!("godot"))],
                ..HostBehavior::default()
            },
        ),
        (
            "wrong-graphics-path",
            &single_obs,
            HostBehavior {
                report_pointer_patches: vec![(
                    "/graphics/path".to_owned(),
                    json!("strict_compose"),
                )],
                ..HostBehavior::default()
            },
        ),
        (
            "wrong-readbacks-count",
            &single_obs,
            HostBehavior {
                report_pointer_patches: vec![("/graphics/readbacks".to_owned(), json!(2))],
                ..HostBehavior::default()
            },
        ),
        (
            "missing-graphics-capture-entry",
            &two_obs,
            HostBehavior {
                drop_last_graphics_capture: true,
                ..HostBehavior::default()
            },
        ),
        (
            "extra-graphics-capture-entry",
            &single_obs,
            HostBehavior {
                duplicate_last_graphics_capture: true,
                ..HostBehavior::default()
            },
        ),
        (
            "missing-graphics-receipt",
            &single_obs,
            HostBehavior {
                remove_report_keys: vec!["graphics".to_owned()],
                ..HostBehavior::default()
            },
        ),
        (
            "unrequested-graphics-receipt",
            &fixture.observations_file,
            HostBehavior {
                report_patch: Some(unrequested_graphics),
                ..HostBehavior::default()
            },
        ),
    ];

    for (name, obs_path, behavior) in cases {
        let (host, _) = fixture.write_host(name, &behavior);
        let (output, out) = fixture.run_bevy(
            &format!("out-{name}"),
            &host,
            &["--observations", obs_path.to_str().unwrap()],
            &[],
        );
        assert_failed_evidence_receipt(&output, &out, name);
        assert_lock_released(&fixture.lock_file);
    }
    fixture.assert_no_decoys_invoked();
}

#[test]
fn redirected_paths_and_wrong_same_frame_evidence_fail_despite_host_pass() {
    let fixture = BevyTapeFixture::new("bevy-tape-graphics-path-sameframe-neg");
    let single_obs = write_observations_file(
        &fixture.checkout.dir,
        "obs-redirect-single.json",
        &json!([{"frame": OBS0_FRAME, "label": "shot_a", "capture": true}]),
    );
    let two_frame_obs = write_observations_file(
        &fixture.checkout.dir,
        "obs-redirect-two.json",
        &json!([
            {"frame": OBS0_FRAME, "label": "shot_a", "capture": true},
            {"frame": OBS1_FRAME, "label": "shot_b", "capture": true}
        ]),
    );
    let same_frame_obs = write_observations_file(
        &fixture.checkout.dir,
        "obs-same-frame.json",
        &json!([
            {"frame": OBS0_FRAME, "label": "same_a", "capture": true},
            {"frame": OBS0_FRAME, "label": "same_b", "capture": true}
        ]),
    );

    let other_state_path = fixture.checkout.dir.join("other-state.json");
    let sibling_out = fixture
        .checkout
        .dir
        .join("out-redirected-row-vs-graphics-shot");

    // Two distinct PNG byte streams that decode to identical 320x224 RGB24 pixels.
    let shared_rgb = solid_rgb(RETAIL_W, RETAIL_H, [15, 30, 45]);
    let shared_rgb_sha = sha256(&shared_rgb);
    let png_clean = encode_rgb(RETAIL_W, RETAIL_H, &shared_rgb).expect("encode clean RGB PNG");
    let png_with_text = insert_text_chunk(&png_clean, b"note\0same-frame-alt");
    assert_eq!(
        decode_png(&png_with_text)
            .expect("decode PNG with ancillary chunk")
            .pixels,
        shared_rgb
    );
    assert_ne!(sha256(&png_clean), sha256(&png_with_text));

    let cases: Vec<(&str, &Path, HostBehavior)> = vec![
        (
            "redirected-observations-root",
            &single_obs,
            HostBehavior {
                redirect_observations_root: Some(fixture.checkout.dir.join("outside-native")),
                ..HostBehavior::default()
            },
        ),
        (
            "redirected-state-path",
            &single_obs,
            HostBehavior {
                write_files: vec![(other_state_path.clone(), b"{}\n".to_vec())],
                report_pointer_patches: vec![(
                    "/graphics/captures/0/state".to_owned(),
                    json!(other_state_path),
                )],
                ..HostBehavior::default()
            },
        ),
        (
            "redirected-state-null",
            &single_obs,
            HostBehavior {
                report_pointer_patches: vec![(
                    "/graphics/captures/0/state".to_owned(),
                    Value::Null,
                )],
                ..HostBehavior::default()
            },
        ),
        (
            "redirected-relative-shot-path",
            &single_obs,
            HostBehavior {
                report_pointer_patches: vec![
                    (
                        "/observations/0/capture".to_owned(),
                        json!("observations/shot_a.png"),
                    ),
                    (
                        "/graphics/captures/0/shot".to_owned(),
                        json!("observations/shot_a.png"),
                    ),
                ],
                ..HostBehavior::default()
            },
        ),
        (
            "redirected-row-vs-graphics-shot",
            &two_frame_obs,
            HostBehavior {
                report_pointer_patches: vec![(
                    "/graphics/captures/0/shot".to_owned(),
                    json!(sibling_out.join("native/observations/shot_b.png")),
                )],
                ..HostBehavior::default()
            },
        ),
        (
            "same-frame-different-pixels",
            &same_frame_obs,
            HostBehavior {
                distinct_same_frame_captures: true,
                ..HostBehavior::default()
            },
        ),
        (
            "same-frame-different-pixels-two-readbacks",
            &same_frame_obs,
            HostBehavior {
                distinct_same_frame_captures: true,
                report_pointer_patches: vec![("/graphics/readbacks".to_owned(), json!(2))],
                ..HostBehavior::default()
            },
        ),
        (
            "same-frame-duplicate-readback-count",
            &same_frame_obs,
            HostBehavior {
                report_pointer_patches: vec![("/graphics/readbacks".to_owned(), json!(2))],
                ..HostBehavior::default()
            },
        ),
        (
            "same-frame-different-file-bytes",
            &same_frame_obs,
            HostBehavior {
                replace_observation_pngs: vec![
                    (0, png_clean, Some(shared_rgb_sha.clone())),
                    (1, png_with_text, Some(shared_rgb_sha)),
                ],
                ..HostBehavior::default()
            },
        ),
        (
            "same-frame-wrong-tick",
            &same_frame_obs,
            HostBehavior {
                report_pointer_patches: vec![(
                    "/graphics/captures/1/tick".to_owned(),
                    json!(HANDOFF_TICK + OBS0_FRAME + 1),
                )],
                ..HostBehavior::default()
            },
        ),
    ];

    for (name, obs_path, behavior) in cases {
        let (host, _) = fixture.write_host(name, &behavior);
        let (output, out) = fixture.run_bevy(
            &format!("out-{name}"),
            &host,
            &["--observations", obs_path.to_str().unwrap()],
            &[],
        );
        assert_failed_evidence_receipt(&output, &out, name);
        assert_lock_released(&fixture.lock_file);
    }
    fixture.assert_no_decoys_invoked();
}

fn assert_observations_dir_0700(dir: &Path) {
    let meta = fs::symlink_metadata(dir).unwrap_or_else(|e| panic!("stat {}: {e}", dir.display()));
    assert!(!meta.file_type().is_symlink());
    assert!(meta.is_dir());
    assert_eq!(meta.permissions().mode() & 0o777, 0o700);
}

#[test]
fn noncanonical_and_redirected_observation_paths_fail_with_existing_observations_dir() {
    let fixture = BevyTapeFixture::new("bevy-tape-graphics-path-canonicality");
    let capture_obs = write_observations_file(
        &fixture.checkout.dir,
        "obs-path-canonicality.json",
        &json!([{"frame": OBS0_FRAME, "label": "shot_a", "capture": true}]),
    );
    let obs_args = ["--observations", capture_obs.to_str().unwrap()];
    let checkout = fixture
        .checkout
        .dir
        .canonicalize()
        .expect("canonicalize fixture root");
    let redirected_root = checkout.join("redirected-observations");
    let styles = ["double-slash", "dot-segment", "redirected"];

    // A host that consistently rewrites all three reported paths reaches the
    // verifier's exact canonical path comparison instead of failing upstream.
    for style in styles {
        let out_name = format!("out-paths-{style}-all");
        let out = fixture.checkout.dir.join(&out_name);
        let native = checkout.join(&out_name).join("native");
        let base = native.parent().unwrap().to_str().unwrap().to_owned();
        let root = match style {
            "double-slash" => format!("{base}//native"),
            "dot-segment" => format!("{base}/./native"),
            "redirected" => redirected_root.to_str().unwrap().to_owned(),
            _ => unreachable!(),
        };
        let shot = json!(format!("{root}/observations/shot_a.png"));
        let state = json!(format!("{root}/native.json"));
        let behavior = HostBehavior {
            report_pointer_patches: vec![
                ("/graphics/captures/0/shot".to_owned(), shot.clone()),
                ("/observations/0/capture".to_owned(), shot),
                ("/graphics/captures/0/state".to_owned(), state),
            ],
            ..HostBehavior::default()
        };
        let (host, _) = fixture.write_host(&format!("paths-{style}-all"), &behavior);
        let (output, run_out) = fixture.run_bevy(&out_name, &host, &obs_args, &[]);
        assert_eq!(run_out, out);
        let receipt = assert_failed_evidence_receipt(&output, &run_out, &out_name);
        let errors = receipt["evidence_errors"].to_string();
        assert!(
            errors.contains("wrong path or repeated observation shot_a"),
            "{style}: expected canonical path mismatch, got {receipt}"
        );
        assert!(
            !errors.contains("expected a real replay directory")
                && !errors.contains("No such file"),
            "{style}: {receipt}"
        );
        assert_observations_dir_0700(&run_out.join("native/observations"));
        assert_lock_released(&fixture.lock_file);
    }

    // Tampering with only one reported field is rejected as well, with the
    // real observations directory present rather than missing.
    for (field, pointer) in [
        ("shot", "/graphics/captures/0/shot"),
        ("capture", "/observations/0/capture"),
        ("state", "/graphics/captures/0/state"),
    ] {
        for style in styles {
            let out_name = format!("out-paths-{style}-{field}");
            let out = fixture.checkout.dir.join(&out_name);
            let native = checkout.join(&out_name).join("native");
            let base = native.parent().unwrap().to_str().unwrap().to_owned();
            let root = match style {
                "double-slash" => format!("{base}//native"),
                "dot-segment" => format!("{base}/./native"),
                "redirected" => redirected_root.to_str().unwrap().to_owned(),
                _ => unreachable!(),
            };
            let value = if field == "state" {
                json!(format!("{root}/native.json"))
            } else {
                json!(format!("{root}/observations/shot_a.png"))
            };
            let behavior = HostBehavior {
                report_pointer_patches: vec![(pointer.to_owned(), value)],
                ..HostBehavior::default()
            };
            let (host, _) = fixture.write_host(&format!("paths-{style}-{field}"), &behavior);
            let (output, run_out) = fixture.run_bevy(&out_name, &host, &obs_args, &[]);
            assert_eq!(run_out, out);
            let receipt = assert_failed_evidence_receipt(&output, &run_out, &out_name);
            let evidence_errors = receipt["evidence_errors"].as_array().unwrap_or_else(|| {
                panic!("{style}/{field}: expected evidence_errors array: {receipt}")
            });
            assert!(
                evidence_errors
                    .iter()
                    .any(|error| error.as_str().is_some_and(
                        |error| error.contains(r#"invalid graphics evidence for "shot_a""#)
                    )),
                "{style}/{field}: {receipt}"
            );
            assert!(
                evidence_errors.iter().all(|error| error
                    .as_str()
                    .is_some_and(|error| !error.contains("expected a real replay directory")
                        && !error.contains("No such file"))),
                "{style}/{field}: {receipt}"
            );
            assert_observations_dir_0700(&run_out.join("native/observations"));
            assert_lock_released(&fixture.lock_file);
        }
    }
    fixture.assert_no_decoys_invoked();
}

#[test]
fn the_host_can_normalize_two_leading_slashes_in_an_absolute_output() {
    let fixture = BevyTapeFixture::new("bevy-tape-double-root");
    let file = write_observations_file(
        &fixture.checkout.dir,
        "requests.json",
        &json!([{"frame": OBS0_FRAME, "label": "shot", "capture": true}]),
    );
    let (host, _) = fixture.write_host("normalize", &HostBehavior::default());
    let root = format!("/{}/replay", fixture.checkout.dir.display());
    assert!(root.starts_with("//"));
    let (output, out) = fixture.run_bevy(
        &root,
        &host,
        &["--observations", file.to_str().unwrap()],
        &[],
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(out.join("native/observations/shot.png").is_file());
    assert_lock_released(&fixture.lock_file);
}
