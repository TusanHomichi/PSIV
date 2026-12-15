//! A passing driver report must agree with the inputs and files it names.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::process::Command;

use crate::{BIN, TapeFixture, read_receipt, write_executable};
use serde_json::{Value, json};

#[test]
fn change_to_private_launch_manifest_invalidates_an_unchanged_input() {
    let fixture = TapeFixture::new("tape-launch-manifest");
    let (result, out) = fixture.run_tape(
        "swapped",
        &[],
        &[("FAKE_REPLACE_LAUNCH_MANIFEST", "1".to_owned())],
    );
    let receipt = read_receipt(&out);
    assert_eq!(receipt["native_report"]["result"], "pass");
    assert_eq!(
        receipt["pack_manifest_sha256_before"],
        receipt["pack_manifest_sha256"]
    );
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(receipt["pass"], false);
    assert_eq!(receipt["identity_stable"], false);
    assert_eq!(receipt["launch_pack_unverified"], true);
    assert!(
        receipt["evidence_errors"]
            .to_string()
            .contains("launch pack")
    );
}

#[test]
fn command_uses_linked_gate_and_rejects_bad_explicit_overrides() {
    let fixture = TapeFixture::new("tape-linked-admission");
    let dir = &fixture.checkout.dir;
    let marker = dir.join("decoy-used");
    let decoys = dir.join("decoys");
    let decoy = decoys.join("psiv-gate");
    write_executable(
        &decoy,
        &format!("#!/bin/sh\ntouch '{}'\nexit 99\n", marker.display()),
    );
    let path = std::env::join_paths(
        std::iter::once(decoys).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let command = |name: &str| {
        let mut cmd = Command::new(BIN);
        cmd.env_clear()
            .current_dir(dir)
            .env("HOME", &fixture.checkout.home)
            .env("PATH", &path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", fixture.checkout.home.join("gitconfig"))
            .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
            .env("PSIV_GODOT_SLOTS", "1")
            .env("PSIV_NATIVE_VERIFY_BINARY", BIN)
            .env("PSIV_GODOT", fixture.godot_bin.strip_prefix(dir).unwrap())
            .env("UNRELATED", OsStr::from_bytes(b"\xff"))
            .arg("tape")
            .arg("--root")
            .arg(&fixture.checkout.source)
            .arg("--tape")
            .arg(fixture.tape.strip_prefix(dir).unwrap())
            .arg("--pack")
            .arg(fixture.pack.strip_prefix(dir).unwrap())
            .arg("--out")
            .arg(name);
        cmd
    };

    for (name, cli, value) in [
        ("bad-flag", true, OsStr::new("missing-gate")),
        ("bad-env", false, OsStr::new("missing-gate")),
        ("empty-env", false, OsStr::new("")),
        ("non-utf8", false, OsStr::from_bytes(b"\xff")),
    ] {
        let mut cmd = command(name);
        if cli {
            cmd.arg("--gate-bin").arg(value);
        } else {
            cmd.env("PSIV_GATE_BINARY", value);
        }
        let output = cmd.output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{name}: {output:?}");
        assert!(!dir.join(name).exists());
        assert!(!fixture.lock_file.exists());
    }
    let output = command("linked").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    for subdir in ["", "saves", "observations"] {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("linked").join(subdir);
        assert_eq!(
            path.metadata().unwrap().permissions().mode() & 0o7777,
            0o700,
            "{}",
            path.display()
        );
    }
    let receipt = read_receipt(&dir.join("linked"));
    assert_eq!(receipt["pass"], true);
    assert_eq!(
        receipt["code_identity_before"]["godot"]["path"],
        json!(fixture.godot_bin.canonicalize().unwrap())
    );
    assert!(
        receipt["removed_inherited_psiv_keys"]
            .as_array()
            .unwrap()
            .contains(&json!("PSIV_HEAVY_LOCK_HELD"))
    );
    assert!(fixture.lock_file.exists());
    crate::signal_helpers::assert_lock_released(&fixture.lock_file);
    assert!(!marker.exists());
    assert!(!fixture.gate_log.exists());
}

#[test]
fn replay_measures_the_actual_snapshot_and_the_requested_endpoint() {
    let fixture = TapeFixture::new("tape-report-controls");
    let args = [
        "--expect-map",
        "19",
        "--expect-cell",
        "12,34",
        "--stop-at",
        "140",
        "--drop-pad-at",
        "7",
    ];
    for (name, overrides, problem) in [
        ("empty-snapshot", json!({}), "snapshot"),
        (
            "truncated-snapshot",
            json!({"snapshot_bytes":100}),
            "snapshot",
        ),
        (
            "wrong-cell",
            json!({"endpoint":{"map":19,"cell":[12,34.1]}}),
            "endpoint",
        ),
        (
            "wrong-map",
            json!({"endpoint":{"map":18,"cell":[12,34]}}),
            "endpoint",
        ),
        ("consumed", json!({"frames_consumed":139}), "frame"),
        ("advanced", json!({"post_stop_session_frames":141}), "frame"),
        ("wrong-injection", json!({"dropped_pad_at":8}), "frame"),
    ] {
        let (output, out) = fixture.run_tape(
            name,
            &args,
            &[
                (
                    "FAKE_SNAPSHOT_BYTES",
                    if name == "empty-snapshot" {
                        String::new()
                    } else {
                        "slot".to_owned()
                    },
                ),
                ("FAKE_REPORT_OVERRIDE", overrides.to_string()),
            ],
        );
        assert_eq!(output.status.code(), Some(1), "{name}: {output:?}");
        let report = read_receipt(&out);
        assert_eq!(report["native_report"]["result"], "pass");
        assert_eq!(report["pass"], false);
        assert!(
            report["evidence_errors"].to_string().contains(problem),
            "{name}"
        );
    }
}

#[test]
fn requested_render_needs_the_expected_png_and_matching_report_path() {
    let fixture = TapeFixture::new("tape-capture-controls");
    for mode in [
        "missing",
        "invalid",
        "wrong-size",
        "no-iend",
        "wrong-path",
        "missing-report",
    ] {
        let (output, out) = fixture.run_tape(
            mode,
            &[
                "--render-capture",
                "--xvfb-run-bin",
                fixture.xvfb_run_bin.to_str().unwrap(),
            ],
            &[("FAKE_CAPTURE", mode.into())],
        );
        assert_eq!(output.status.code(), Some(1), "{mode}: {output:?}");
        let receipt = read_receipt(&out);
        assert_eq!(receipt["native_report"]["result"], "pass");
        assert_eq!(receipt["pass"], false);
        assert!(receipt["evidence_errors"].to_string().contains("capture"));
    }
}

#[test]
fn checkpoint_plan_is_frozen_and_reported_save_hash_must_match_preflight() {
    let fixture = TapeFixture::new("tape-checkpoint-controls");
    let file = fixture.checkout.dir.join("original.json");
    let plan = json!([{"label":"first","frame":10,"expect_save":fixture.probe_save}]);
    for (name, key, value) in [
        ("different-save", "FAKE_CHECKPOINT_HASH", "0".repeat(64)),
        (
            "declaration-changed",
            "FAKE_MUTATE_PATH",
            file.display().to_string(),
        ),
    ] {
        fs::write(&file, plan.to_string()).unwrap();
        let (output, out) = fixture.run_tape(
            name,
            &["--checkpoints", file.to_str().unwrap()],
            &[(key, value)],
        );
        assert_eq!(output.status.code(), Some(1), "{name}: {output:?}");
        let receipt = read_receipt(&out);
        assert_eq!(receipt["native_report"]["checkpoints"][0]["match"], true);
        assert_eq!(receipt["pass"], false);
        let frozen = out.join("checkpoints.json");
        assert_eq!(
            receipt["effective_psiv_env"]["PSIV_TAPE_CHECKPOINTS"],
            json!(frozen)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(frozen).unwrap()).unwrap(),
            plan
        );
        assert_eq!(receipt["checkpoints_passed"], name != "different-save");
        assert_eq!(
            receipt["checkpoint_saves_stable"],
            name != "declaration-changed"
        );
    }
}

#[test]
fn matching_hash_does_not_certify_an_invalid_observation_image() {
    let fixture = TapeFixture::new("tape-observation-images");
    let requests = fixture.checkout.dir.join("requests.json");
    fs::write(
        &requests,
        json!([{"label":"shot","frame":1,"capture":true}]).to_string(),
    )
    .unwrap();
    let mut accepted = Vec::new();
    for mode in ["invalid", "wrong-size", "link", "no-iend"] {
        let (output, out) = fixture.run_tape(
            mode,
            &[
                "--observations",
                requests.to_str().unwrap(),
                "--xvfb-run-bin",
                fixture.xvfb_run_bin.to_str().unwrap(),
            ],
            &[("FAKE_OBSERVATION", mode.to_owned())],
        );
        let receipt = read_receipt(&out);
        assert_eq!(receipt["native_report"]["result"], "pass");
        assert_eq!(
            receipt["native_report"]["observations"][0]["capture_file_sha256"],
            psiv_native_verify::sha256(&fs::read(out.join("observations/shot.png")).unwrap())
        );
        if output.status.code() != Some(1)
            || receipt["pass"] != false
            || receipt["observations_passed"] != false
        {
            accepted.push(mode);
        }
    }
    assert!(
        accepted.is_empty(),
        "invalid captures accepted: {accepted:?}"
    );
}

#[test]
fn replay_rejects_products_beyond_the_consumed_prefix() {
    let fixture = TapeFixture::new("tape-observation-boundary");
    let mut accepted = Vec::new();
    for (name, option, requested) in [
        (
            "points",
            "--checkpoints",
            json!([{"label":"last","frame":11,"expect_save":fixture.probe_save}]),
        ),
        (
            "state",
            "--observations",
            json!([{"label":"last","frame":11}]),
        ),
    ] {
        let path = fixture.checkout.dir.join(format!("{name}.json"));
        fs::write(&path, requested.to_string()).unwrap();
        for (limit, expected) in [("11", 0), ("10", 1)] {
            let (output, out) = fixture.run_tape(
                &format!("{name}-{limit}"),
                &["--stop-at", limit, option, path.to_str().unwrap()],
                &[],
            );
            let receipt = read_receipt(&out);
            assert_eq!(receipt["native_report"]["result"], "pass");
            if output.status.code() != Some(expected) || receipt["pass"] != (expected == 0) {
                accepted.push((name, limit));
            }
        }
    }
    assert!(
        accepted.is_empty(),
        "incorrect frame boundaries: {accepted:?}"
    );
}

#[test]
fn memory_sampling_must_cover_the_prefix_at_the_requested_cadence() {
    let fixture = TapeFixture::new("tape-memory-coverage");
    let mut defects = Vec::new();
    let rows = crate::synthetic_samples(&[(300.0, 100.0, 10, 1); 6]);
    let probe = crate::synthetic_bracket(100.0, 100.0);
    // Flat samples and a sound bracket must still fail with a missing tail.
    let (output, out) = fixture.run_tape(
        "missing-tail",
        &[
            "--rss-every",
            "2500",
            "--rss-warmup-frames",
            "5000",
            "--rss-bound-mb",
            "16",
            "--rss-probe-save",
            fixture.probe_save.to_str().unwrap(),
        ],
        &[
            ("FAKE_RSS_SAMPLES", rows.to_string()),
            ("FAKE_RSS_PROBES", probe.to_string()),
        ],
    );
    let receipt = read_receipt(&out);
    assert_eq!(receipt["native_report"]["frames_consumed"], 100_000);
    assert_eq!(receipt["rss"]["bracket"]["pass"], true);
    assert_eq!(receipt["rss"]["pass"], false);
    assert!(receipt["rss"]["coverage_error"].is_string());
    if output.status.code() != Some(1) || receipt["pass"] != false {
        defects.push("tail");
    }
    // A non-multiple prefix has no sample on the last frame. Distinguish it
    // from a shifted, missing or surplus interior sample, even without bounds.
    for (name, limit, frames, expected) in [
        ("empty", "3", vec![], 0),
        ("valid", "11", vec![4, 8], 0),
        ("no-reading", "11", vec![4, 8], 1),
        ("unreadable", "11", vec![4, 8], 1),
        ("wrong-cadence", "11", vec![3, 8], 1),
        ("duplicate", "11", vec![4, 4], 1),
        ("missing", "11", vec![8], 1),
        ("surplus", "11", vec![4, 8, 12], 1),
    ] {
        let records: Vec<_> = frames
            .into_iter()
            .map(|frame| match name {
                "no-reading" => json!({"frame": frame}),
                "unreadable" => json!({"frame": frame, "rss_kb": 0}),
                _ => json!({"frame":frame, "rss_kb": 12288}),
            })
            .collect();
        let (output, out) = fixture.run_tape(
            name,
            &["--rss-every", "4", "--stop-at", limit],
            &[("FAKE_RSS_SAMPLES", json!(records).to_string())],
        );
        let receipt = read_receipt(&out);
        assert_eq!(receipt["native_report"]["result"], "pass");
        if output.status.code() != Some(expected) || receipt["pass"] != (expected == 0) {
            defects.push(name);
        }
    }
    assert!(
        defects.is_empty(),
        "wrong RSS coverage verdict: {defects:?}"
    );
}

#[test]
fn internal_replay_refuses_unrelated_incompatible_and_unowned_lock_markers() {
    let fixture = TapeFixture::new("tape-forged-lock");
    let dir = &fixture.checkout.dir;
    fs::write(&fixture.lock_file, b"").unwrap();
    let other = dir.join("other.lock");
    fs::write(&other, b"").unwrap();
    let mut accepted = Vec::new();
    for (name, marker, class, slots) in [
        ("wrong-path", &other, "godot", "1"),
        ("wrong-class", &fixture.lock_file, "build", "1"),
        ("zero", &fixture.lock_file, "godot", "0"),
        ("bare-marker", &fixture.lock_file, "godot", "1"),
        ("bare-exclusive", &fixture.lock_file, "exclusive", "1"),
    ] {
        let out = dir.join(name);
        let output = Command::new(BIN)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &fixture.checkout.home)
            .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
            .env("PSIV_HEAVY_LOCK_HELD", marker)
            .env("PSIV_HEAVY_LOCK_CLASS", class)
            .env("PSIV_HEAVY_LOCK_SLOTS", slots)
            .env("PSIV_GODOT", &fixture.godot_bin)
            .args(["tape", "--internal-held-replay", "--root"])
            .arg(&fixture.checkout.source)
            .arg("--pack")
            .arg(&fixture.pack)
            .arg("--tape")
            .arg(&fixture.tape)
            .arg("--out")
            .arg(&out)
            .output()
            .unwrap();
        if output.status.code() != Some(2) || out.exists() {
            accepted.push(name);
        }
    }
    assert!(
        accepted.is_empty(),
        "unreserved replay admitted: {accepted:?}"
    );
}

#[test]
fn report_cannot_redefine_the_length_or_origin_of_the_supplied_tape() {
    let fixture = TapeFixture::new("tape-real-length");
    let mut accepted = Vec::new();
    for (name, args, patch) in [
        (
            "short",
            vec![],
            json!({"frames_declared":"1","frames_consumed":1,"post_stop_session_frames":1}),
        ),
        (
            "long",
            vec![],
            json!({"frames_declared":"100001","frames_consumed":100001,"post_stop_session_frames":100001}),
        ),
        (
            "short-prefix",
            vec!["--stop-at", "2"],
            json!({"frames_declared":"2"}),
        ),
        ("unrequested-limit", vec![], json!({"frames_limit":42})),
        ("wrong-kind", vec![], json!({"start_kind":"save"})),
        (
            "wrong-source",
            vec![],
            json!({"source_fnv_hex":"deadbeefdeadbeef"}),
        ),
    ] {
        let (output, out) =
            fixture.run_tape(name, &args, &[("FAKE_REPORT_OVERRIDE", patch.to_string())]);
        let receipt = read_receipt(&out);
        assert_eq!(receipt["native_report"]["result"], "pass");
        if output.status.code() != Some(1)
            || receipt["pass"] != false
            || receipt["evidence_errors"].is_null()
        {
            accepted.push(name);
        }
    }
    assert!(
        accepted.is_empty(),
        "report overrode tape inputs: {accepted:?}"
    );
}

#[test]
fn requesting_memory_probes_needs_both_measurements_even_without_a_growth_bound() {
    let fixture = TapeFixture::new("tape-probes-no-bound");
    let good = crate::synthetic_bracket(100.0, 130.0);
    let mut bad = good.clone();
    bad["end"]["samples"][0]["rss_kb"] = json!(0);
    let mut defects = Vec::new();
    for (name, probes, code) in [
        ("missing", Value::Null, 1),
        ("one-sided", json!({"start":good["start"]}), 1),
        ("unreadable", bad, 1),
        ("complete", good, 0),
    ] {
        let (output, out) = fixture.run_tape(
            name,
            &["--rss-probe-save", fixture.probe_save.to_str().unwrap()],
            &[("FAKE_RSS_PROBES", probes.to_string())],
        );
        let receipt = read_receipt(&out);
        assert_eq!(receipt["native_report"]["result"], "pass");
        if output.status.code() != Some(code) || receipt["pass"] != (code == 0) {
            defects.push(name);
        }
    }
    assert!(defects.is_empty(), "bad probe verdicts: {defects:?}");
}
