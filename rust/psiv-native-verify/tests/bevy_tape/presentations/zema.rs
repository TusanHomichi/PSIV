//! Zero-ROM Linux CLI integration tests for
//! `psiv-native-verify zema --backend bevy DIR --pack PACK`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use psiv_native_verify::sha256;
use psiv_native_verify::zema::{
    EXPECTED_MAP, IGGLANOVA_ARRIVED_Y, IGGLANOVA_HALFWAY_Y, IGGLANOVA_ID, IGGLANOVA_X,
    MAP_RELATIVE_PATH, OUTPUT_FILE, PALETTE_COPY_ADDRESS, RESTORED_FLAG,
};
use psiv_pack::png::decode as decode_png;
use serde_json::{Map, Value, json};

use crate::fake_host::HostBehavior;
use crate::{BevyTapeFixture, assert_failed_evidence_receipt, assert_lock_released, read_receipt};

use super::presentation_helpers::{run_cli, solid_rgb_png};
use super::{
    RETAIL_H, RETAIL_W, expand_tape, insert_text_chunk, read_json, run_passing_bevy_tape,
    write_observations_manifest,
};

const ZEMA_TAPE_FRAMES: usize = 64;

fn write_zema_pack_map(pack: &Path) {
    fs::create_dir_all(pack.join("maps")).expect("create pack maps dir");
    let words: Vec<u64> = (0..16).collect();
    let effect = json!({
        "at": PALETTE_COPY_ADDRESS,
        "words_hex": words.iter().map(|n| format!("0x{n:x}")).collect::<Vec<_>>(),
        "affects": {
            "npc_sheets": (0..7)
                .map(|n| json!({"npc_index": n, "to": format!("normal-{n}")}))
                .collect::<Vec<_>>(),
        },
    });
    let map = json!({"map_effects": [{"paths": [{"deferred_effects": [effect]}]}]});
    fs::write(
        pack.join(MAP_RELATIVE_PATH),
        serde_json::to_string(&map).expect("encode synthetic Zema map"),
    )
    .expect("write synthetic maps/024_Zema.json");
}

fn zema_requests(page_count: usize) -> Value {
    let mut rows = Vec::with_capacity(page_count + 3);
    for n in 1..=page_count {
        rows.push(json!({
            "frame": n as u64,
            "label": format!("zema-page-{n:02}"),
            "capture": true,
        }));
    }
    rows.push(json!({
        "frame": (page_count + 1) as u64,
        "label": "igglanova-halfway",
        "capture": true,
    }));
    rows.push(json!({
        "frame": (page_count + 2) as u64,
        "label": "igglanova-arrived",
        "capture": true,
    }));
    rows.push(json!({
        "frame": (page_count + 3) as u64,
        "label": "zema-restored",
        "capture": true,
    }));
    Value::Array(rows)
}

fn object_map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("expected JSON object, got {other}"),
    }
}

fn zema_state_extras(page_count: usize) -> BTreeMap<String, Map<String, Value>> {
    let mut extras = BTreeMap::new();
    for n in 1..=page_count {
        extras.insert(
            format!("zema-page-{n:02}"),
            object_map(json!({
                "dialogue_page": {
                    "ready": true,
                    "tree": 105,
                    "lines": [n.to_string()],
                },
            })),
        );
    }
    extras.insert(
        "igglanova-halfway".to_owned(),
        object_map(json!({
            "temporary_objects": [{"id": IGGLANOVA_ID, "position": [IGGLANOVA_X, IGGLANOVA_HALFWAY_Y]}],
        })),
    );
    extras.insert(
        "igglanova-arrived".to_owned(),
        object_map(json!({
            "temporary_objects": [{"id": IGGLANOVA_ID, "position": [IGGLANOVA_X, IGGLANOVA_ARRIVED_Y]}],
        })),
    );
    let mut cram_words = vec![0_u64; 48];
    cram_words.extend(0_u64..16);
    extras.insert(
        "zema-restored".to_owned(),
        object_map(json!({
            "flags": [RESTORED_FLAG],
            "active_npcs": (0..7).collect::<Vec<u64>>(),
            "cram": {"live": true, "words": cram_words},
            "npc_sheets": (0..7)
                .map(|n| json!({"index": n, "sheet": format!("normal-{n}")}))
                .collect::<Vec<_>>(),
        })),
    );
    extras
}

fn build_passing_zema_run(
    fixture: &BevyTapeFixture,
    tape_sha: &str,
    name: &str,
    page_count: usize,
    extras: BTreeMap<String, Map<String, Value>>,
) -> PathBuf {
    let obs = write_observations_manifest(
        &fixture.checkout.dir,
        &format!("obs-zema-{name}.json"),
        tape_sha,
        zema_requests(page_count),
    );
    let behavior = HostBehavior {
        endpoint_map: EXPECTED_MAP as u16,
        observation_state_extras: extras,
        ..HostBehavior::default()
    };
    run_passing_bevy_tape(fixture, name, &behavior, &obs)
}

#[track_caller]
fn assert_zema_rejected(output: &Output, dir: &Path, case: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "case={case}: expected exit 1\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    let output_path = dir.join(OUTPUT_FILE);
    if output_path.exists() {
        let report = read_json(&output_path);
        assert_eq!(report["pass"], json!(false), "case={case}: report={report}");
        assert!(
            report["error"].as_str().is_some_and(|msg| !msg.is_empty()),
            "case={case}: expected non-empty error in fail report: {report}"
        );
        assert!(
            stdout.contains("Zema pages, entrance and resident palette: FAIL"),
            "case={case}: stdout={stdout}"
        );
    } else {
        assert!(
            !stderr.trim().is_empty(),
            "case={case}: expected stderr diagnostic when no fail report was written"
        );
    }
}

#[test]
fn zema_bevy_passes_on_53_state_verified_run_and_writes_verdict() {
    let fixture = BevyTapeFixture::new("bevy-zema-pass");
    write_zema_pack_map(&fixture.pack);
    let tape_sha = expand_tape(&fixture, ZEMA_TAPE_FRAMES);

    let out = build_passing_zema_run(&fixture, &tape_sha, "pass", 50, zema_state_extras(50));
    let receipt = read_receipt(&out);
    assert_eq!(
        receipt["evidence"]["graphics"]["captures"]
            .as_array()
            .unwrap()
            .len(),
        53
    );
    assert_eq!(receipt["evidence"]["graphics"]["readbacks"], json!(53));

    let pass = run_cli(&[
        "zema",
        "--backend",
        "bevy",
        out.to_str().unwrap(),
        "--pack",
        fixture.pack.to_str().unwrap(),
    ]);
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
            "Zema pages, entrance and resident palette: PASS ({})",
            output_path.display()
        )),
        "stdout:\n{stdout}"
    );

    let report = read_json(&output_path);
    assert_eq!(report["pass"], json!(true));
    assert_eq!(report["pages"], json!(50));
    assert_eq!(report["resident_sheets"], json!(7));
    assert_eq!(report["palette_copy"], json!(PALETTE_COPY_ADDRESS));
    assert_eq!(report["cram_line"], json!(3));
    assert_eq!(report["frames"], json!((1..=50).collect::<Vec<u64>>()));
    assert!(report.get("captures").is_none());

    // Inline `--backend=bevy` and `--pack=<DIR>` before positional `<DIR>` also pass.
    fs::remove_file(&output_path).expect("remove prior zema-presentation.json");
    let pack_flag = format!("--pack={}", fixture.pack.display());
    let reordered = run_cli(&["zema", "--backend=bevy", &pack_flag, out.to_str().unwrap()]);
    assert_eq!(
        reordered.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&reordered.stdout),
        String::from_utf8_lossy(&reordered.stderr),
    );
    assert_eq!(read_json(&output_path), report);
}

#[test]
fn zema_bevy_rejects_bad_state_through_genuine_passing_tape_receipts() {
    let fixture = BevyTapeFixture::new("bevy-zema-state-neg");
    write_zema_pack_map(&fixture.pack);
    let tape_sha = expand_tape(&fixture, ZEMA_TAPE_FRAMES);

    type StateMutation = fn(&mut BTreeMap<String, Map<String, Value>>);
    let cases: [(&str, usize, StateMutation); 8] = [
        ("page-null-lines", 50, |extras| {
            extras.get_mut("zema-page-01").unwrap()["dialogue_page"]["lines"] = Value::Null;
        }),
        ("page-invalid-tree", 50, |extras| {
            extras.get_mut("zema-page-01").unwrap()["dialogue_page"]["tree"] = json!(256);
        }),
        ("page-not-ready", 50, |extras| {
            extras.get_mut("zema-page-01").unwrap()["dialogue_page"]["ready"] = json!(false);
        }),
        ("wrong-igglanova-position", 50, |extras| {
            extras.get_mut("igglanova-halfway").unwrap()["temporary_objects"][0]["position"] =
                json!([IGGLANOVA_X, IGGLANOVA_HALFWAY_Y - 1]);
        }),
        ("wrong-cram-word", 50, |extras| {
            extras.get_mut("zema-restored").unwrap()["cram"]["words"][49] = json!(0);
        }),
        ("non-live-cram", 50, |extras| {
            extras.get_mut("zema-restored").unwrap()["cram"]["live"] = json!(false);
        }),
        ("petrified-resident", 50, |extras| {
            extras.get_mut("zema-restored").unwrap()["npc_sheets"][0]["sheet"] = json!("petrified");
        }),
        ("missing-page", 49, |_extras| {}),
    ];

    for (name, page_count, mutate) in cases {
        let mut extras = zema_state_extras(page_count);
        mutate(&mut extras);
        let out = build_passing_zema_run(&fixture, &tape_sha, name, page_count, extras);

        let fail = run_cli(&[
            "zema",
            "--backend",
            "bevy",
            out.to_str().unwrap(),
            "--pack",
            fixture.pack.to_str().unwrap(),
        ]);
        let stdout = String::from_utf8_lossy(&fail.stdout);
        let stderr = String::from_utf8_lossy(&fail.stderr);
        assert_eq!(
            fail.status.code(),
            Some(1),
            "case={name}: expected exit 1\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            stdout.contains("Zema pages, entrance and resident palette: FAIL"),
            "case={name}: stdout:\n{stdout}"
        );
        let report = read_json(&out.join(OUTPUT_FILE));
        assert_eq!(report["pass"], json!(false), "case={name}: report={report}");
        assert!(
            report["error"].as_str().is_some_and(|msg| !msg.is_empty()),
            "case={name}: expected non-empty error in fail report: {report}"
        );
    }
}

#[test]
fn zema_bevy_rejects_post_verification_file_tampering_and_bad_receipts() {
    let fixture = BevyTapeFixture::new("bevy-zema-tamper-neg");
    write_zema_pack_map(&fixture.pack);
    let tape_sha = expand_tape(&fixture, ZEMA_TAPE_FRAMES);

    let out = build_passing_zema_run(&fixture, &tape_sha, "tamper", 50, zema_state_extras(50));
    let pack_str = fixture.pack.to_str().unwrap();
    let out_str = out.to_str().unwrap();

    // Baseline passes before tampering.
    let baseline = run_cli(&["zema", "--backend", "bevy", out_str, "--pack", pack_str]);
    assert_eq!(baseline.status.code(), Some(0));

    let shot_path = out.join("native/observations/zema-restored.png");
    let orig_png = fs::read(&shot_path).expect("read original zema-restored.png");
    let orig_decoded = decode_png(&orig_png).expect("decode original zema-restored.png");

    // 1. Switched PNG with identical RGB24 pixels but distinct file hash.
    let same_pixels_png = insert_text_chunk(&orig_png, b"tamper\0zema-post-verify");
    assert_ne!(sha256(&orig_png), sha256(&same_pixels_png));
    assert_eq!(
        decode_png(&same_pixels_png)
            .expect("decode tEXt PNG")
            .pixels,
        orig_decoded.pixels
    );
    let _ = fs::remove_file(out.join(OUTPUT_FILE));
    fs::write(&shot_path, &same_pixels_png).expect("write same-pixel switched PNG");
    let res = run_cli(&["zema", "--backend", "bevy", out_str, "--pack", pack_str]);
    assert_zema_rejected(&res, &out, "switched-png-same-pixels-different-hash");

    // 2. Switched PNG with different pixels and file hash.
    let _ = fs::remove_file(out.join(OUTPUT_FILE));
    fs::write(&shot_path, solid_rgb_png(RETAIL_W, RETAIL_H, [9, 8, 7]))
        .expect("write different-pixel switched PNG");
    let res = run_cli(&["zema", "--backend", "bevy", out_str, "--pack", pack_str]);
    assert_zema_rejected(&res, &out, "switched-png-different-pixels");
    fs::write(&shot_path, &orig_png).expect("restore original zema-restored.png");

    // 3. Modified native/native.json file hash after verification.
    let native_path = out.join("native/native.json");
    let orig_native = fs::read(&native_path).expect("read original native.json");
    let mut mutated_native = orig_native.clone();
    mutated_native.push(b'\n');
    let _ = fs::remove_file(out.join(OUTPUT_FILE));
    fs::write(&native_path, &mutated_native).expect("write modified native.json");
    let res = run_cli(&["zema", "--backend", "bevy", out_str, "--pack", pack_str]);
    assert_zema_rejected(&res, &out, "modified-native-json-hash");
    fs::write(&native_path, &orig_native).expect("restore original native.json");

    // 4. Modified request.json file hash after verification.
    let request_path = out.join("request.json");
    let orig_request = fs::read(&request_path).expect("read original request.json");
    let mut mutated_request = orig_request.clone();
    mutated_request.push(b'\n');
    let _ = fs::remove_file(out.join(OUTPUT_FILE));
    fs::write(&request_path, &mutated_request).expect("write modified request.json");
    let res = run_cli(&["zema", "--backend", "bevy", out_str, "--pack", pack_str]);
    assert_zema_rejected(&res, &out, "modified-request-json-hash");
    fs::write(&request_path, &orig_request).expect("restore original request.json");

    // 5. Missing receipt.json and forged non-bevy receipt.
    let receipt_path = out.join("receipt.json");
    let orig_receipt = fs::read(&receipt_path).expect("read original receipt.json");
    let _ = fs::remove_file(out.join(OUTPUT_FILE));
    fs::remove_file(&receipt_path).expect("remove receipt.json");
    let res = run_cli(&["zema", "--backend", "bevy", out_str, "--pack", pack_str]);
    assert_zema_rejected(&res, &out, "missing-receipt");

    let mut wrong_backend: Value = serde_json::from_slice(&orig_receipt).unwrap();
    wrong_backend["backend"] = json!("godot");
    let _ = fs::remove_file(out.join(OUTPUT_FILE));
    fs::write(
        &receipt_path,
        serde_json::to_string_pretty(&wrong_backend).unwrap(),
    )
    .expect("write non-bevy receipt");
    let res = run_cli(&["zema", "--backend", "bevy", out_str, "--pack", pack_str]);
    assert_zema_rejected(&res, &out, "non-bevy-receipt");
    fs::write(&receipt_path, &orig_receipt).expect("restore original receipt.json");

    // Restored directory passes again.
    let restored = run_cli(&["zema", "--backend", "bevy", out_str, "--pack", pack_str]);
    assert_eq!(restored.status.code(), Some(0));

    // 6. Genuine failing Bevy tape receipt (host exits 1 despite valid 53 Zema states).
    let fail_obs = write_observations_manifest(
        &fixture.checkout.dir,
        "obs-zema-host-fail.json",
        &tape_sha,
        zema_requests(50),
    );
    let (fail_host, _) = fixture.write_host(
        "zema-host-fail",
        &HostBehavior {
            endpoint_map: EXPECTED_MAP as u16,
            observation_state_extras: zema_state_extras(50),
            exit_code: 1,
            ..HostBehavior::default()
        },
    );
    let (fail_run, fail_out) = fixture.run_bevy(
        "out-zema-host-fail",
        &fail_host,
        &["--observations", fail_obs.to_str().unwrap()],
        &[],
    );
    assert_failed_evidence_receipt(&fail_run, &fail_out, "zema-host-exit-1");
    assert_lock_released(&fixture.lock_file);
    let res = run_cli(&[
        "zema",
        "--backend",
        "bevy",
        fail_out.to_str().unwrap(),
        "--pack",
        pack_str,
    ]);
    assert_zema_rejected(&res, &fail_out, "failing-tape-receipt");
}

#[test]
fn zema_bevy_rejects_wrong_pack_and_post_replay_pack_mutation() {
    let fixture = BevyTapeFixture::new("bevy-zema-pack-neg");
    write_zema_pack_map(&fixture.pack);
    let tape_sha = expand_tape(&fixture, ZEMA_TAPE_FRAMES);

    let out = build_passing_zema_run(&fixture, &tape_sha, "pack-pin", 50, zema_state_extras(50));
    let out_str = out.to_str().unwrap();

    // Baseline passes against the exact pack verified by the tape receipt.
    let baseline = run_cli(&[
        "zema",
        "--backend",
        "bevy",
        out_str,
        "--pack",
        fixture.pack.to_str().unwrap(),
    ]);
    assert_eq!(baseline.status.code(), Some(0));

    // 1. Different pack directory with a different manifest and identical maps/024_Zema.json.
    let wrong_pack = fixture.checkout.dir.join("wrong-pack");
    fs::create_dir_all(&wrong_pack).expect("create wrong pack dir");
    fs::write(wrong_pack.join("manifest.json"), "{\"version\":2}\n")
        .expect("write wrong pack manifest");
    write_zema_pack_map(&wrong_pack);
    let _ = fs::remove_file(out.join(OUTPUT_FILE));
    let res = run_cli(&[
        "zema",
        "--backend",
        "bevy",
        out_str,
        "--pack",
        wrong_pack.to_str().unwrap(),
    ]);
    assert_zema_rejected(&res, &out, "wrong-pack-different-manifest");

    // 2. Cloned pack with identical file bytes at a different canonical path.
    let cloned_pack = fixture.checkout.dir.join("cloned-pack");
    fs::create_dir_all(&cloned_pack).expect("create cloned pack dir");
    fs::copy(
        fixture.pack.join("manifest.json"),
        cloned_pack.join("manifest.json"),
    )
    .expect("copy manifest to cloned pack");
    write_zema_pack_map(&cloned_pack);
    let _ = fs::remove_file(out.join(OUTPUT_FILE));
    let res = run_cli(&[
        "zema",
        "--backend",
        "bevy",
        out_str,
        "--pack",
        cloned_pack.to_str().unwrap(),
    ]);
    assert_zema_rejected(&res, &out, "wrong-pack-different-path");

    // 3. Same pack mutated after tape replay (harmless whitespace in maps/024_Zema.json).
    let map_path = fixture.pack.join(MAP_RELATIVE_PATH);
    let mut mutated_map = fs::read(&map_path).expect("read maps/024_Zema.json");
    mutated_map.push(b'\n');
    fs::write(&map_path, &mutated_map).expect("mutate maps/024_Zema.json after replay");
    let _ = fs::remove_file(out.join(OUTPUT_FILE));
    let res = run_cli(&[
        "zema",
        "--backend",
        "bevy",
        out_str,
        "--pack",
        fixture.pack.to_str().unwrap(),
    ]);
    assert_zema_rejected(&res, &out, "pack-mutated-after-replay");
}

#[test]
fn zema_bevy_surfaces_pack_scan_failure_directly() {
    use std::os::unix::fs::symlink;

    let fixture = BevyTapeFixture::new("bevy-zema-pack-scan-neg");
    write_zema_pack_map(&fixture.pack);
    let tape_sha = expand_tape(&fixture, ZEMA_TAPE_FRAMES);
    let out = build_passing_zema_run(&fixture, &tape_sha, "pack-scan", 50, zema_state_extras(50));
    let out_str = out.to_str().unwrap();

    // Baseline passes with the untouched verified pack.
    let baseline = run_cli(&[
        "zema",
        "--backend",
        "bevy",
        out_str,
        "--pack",
        fixture.pack.to_str().unwrap(),
    ]);
    assert_eq!(baseline.status.code(), Some(0));

    // Add an irregular entry inside the pack. The pack scan must fail directly
    // rather than being reported as a mismatch against the verified fingerprint.
    let target = fixture.checkout.dir.join("pack-scan-target");
    fs::write(&target, "outside the pack").expect("write symlink target");
    let link = fixture.pack.join("unexpected-link");
    symlink(&target, &link).expect("create symlink inside pack");
    let _ = fs::remove_file(out.join(OUTPUT_FILE));

    let res = run_cli(&[
        "zema",
        "--backend",
        "bevy",
        out_str,
        "--pack",
        fixture.pack.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&res.stdout);
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert_eq!(
        res.status.code(),
        Some(1),
        "expected exit 1\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("Zema pages, entrance and resident palette: FAIL"),
        "stdout:\n{stdout}"
    );
    let report = read_json(&out.join(OUTPUT_FILE));
    assert_eq!(report["pass"], json!(false), "report={report}");
    let error = report["error"].as_str().expect("fail report error");
    assert!(
        error.contains("refusing symbolic link inside pack tree")
            && error.contains("unexpected-link"),
        "expected direct pack scan failure, got: {error}"
    );
}

#[test]
fn godot_default_zema_rejects_bevy_native_size_captures() {
    let fixture = BevyTapeFixture::new("bevy-zema-godot-default-neg");
    write_zema_pack_map(&fixture.pack);
    let tape_sha = expand_tape(&fixture, ZEMA_TAPE_FRAMES);

    let out = build_passing_zema_run(&fixture, &tape_sha, "godot-neg", 50, zema_state_extras(50));
    let pack_str = fixture.pack.to_str().unwrap();

    // Confirm Bevy mode accepts the verified 320x224 run first.
    let bevy_pass = run_cli(&[
        "zema",
        "--backend",
        "bevy",
        out.to_str().unwrap(),
        "--pack",
        pack_str,
    ]);
    assert_eq!(bevy_pass.status.code(), Some(0));

    // 1. Default backend (Godot) pointed directly at `<out>/native` must reject
    //    the 320x224 Bevy captures (Godot requires 1280x800 captures).
    let native_dir = out.join("native");
    let godot_default = run_cli(&["zema", native_dir.to_str().unwrap(), "--pack", pack_str]);
    assert_eq!(
        godot_default.status.code(),
        Some(1),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&godot_default.stdout),
        String::from_utf8_lossy(&godot_default.stderr),
    );
    let default_report = read_json(&native_dir.join(OUTPUT_FILE));
    assert_eq!(default_report["pass"], json!(false));
    assert!(
        default_report["error"]
            .as_str()
            .is_some_and(|msg| msg.contains("1280x800")),
        "expected 1280x800 dimension rejection, got: {default_report}"
    );

    // 2. Explicit `--backend godot` on `<out>/native` also rejects 320x224 captures.
    fs::remove_file(native_dir.join(OUTPUT_FILE)).expect("remove prior native fail report");
    let explicit_godot = run_cli(&[
        "zema",
        "--backend",
        "godot",
        native_dir.to_str().unwrap(),
        "--pack",
        pack_str,
    ]);
    assert_eq!(explicit_godot.status.code(), Some(1));
    let explicit_report = read_json(&native_dir.join(OUTPUT_FILE));
    assert_eq!(explicit_report["pass"], json!(false));
    assert!(
        explicit_report["error"]
            .as_str()
            .is_some_and(|msg| msg.contains("1280x800")),
        "expected 1280x800 dimension rejection, got: {explicit_report}"
    );

    // 3. Default backend (Godot) pointed at the Bevy `--out` root also fails.
    fs::remove_file(out.join(OUTPUT_FILE)).expect("remove prior bevy zema report");
    let root_default = run_cli(&["zema", out.to_str().unwrap(), "--pack", pack_str]);
    assert_eq!(root_default.status.code(), Some(1));
    assert_eq!(read_json(&out.join(OUTPUT_FILE))["pass"], json!(false));
}
