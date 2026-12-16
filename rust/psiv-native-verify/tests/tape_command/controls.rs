//! Additional discriminating end-to-end controls for `psiv-native-verify tape` (`#887`).
//!
//! Exercises mid-run mutations of tape, pack manifest, source save, probe save,
//! and checkpoint saves; endpoint save/report/snapshot mismatches; explicit
//! `--library`, `--rss-object-bound`, and observation-triggered rendered
//! capture; additional preflight refusals; and real `psiv-gate` nested
//! exclusive heavy-lock admission.

use std::fs;
#[cfg(target_os = "linux")]
use std::process::Stdio;

use psiv_native_verify::run_root::sha256_file;
use psiv_native_verify::sha256;
use serde_json::json;

use crate::{TapeFixture, read_receipt, synthetic_bracket, synthetic_probe, synthetic_samples};

#[test]
fn mid_run_mutations_of_tape_pack_source_probe_and_checkpoint_fail_receipt() {
    let fixture = TapeFixture::new("tape-mid-run-mutations");

    // 1. Mutating the tape mid-run flips identity_stable -> false.
    let orig_tape = fs::read(&fixture.tape).expect("read original tape");
    let (tape_out, tape_dir) = fixture.run_tape(
        "out-mutated-tape",
        &[],
        &[("FAKE_MUTATE_PATH", fixture.tape.display().to_string())],
    );
    fs::write(&fixture.tape, orig_tape).expect("restore tape");
    assert_eq!(tape_out.status.code(), Some(1));
    let r_tape = read_receipt(&tape_dir);
    assert_eq!(r_tape["identity_stable"], json!(false));
    assert_ne!(r_tape["tape_sha256_before"], r_tape["tape_sha256"]);
    assert_eq!(r_tape["pass"], json!(false));

    // 2. Mutating pack/manifest.json mid-run flips identity_stable -> false.
    let manifest = fixture.pack.join("manifest.json");
    let orig_manifest = fs::read(&manifest).expect("read original manifest");
    let (pack_out, pack_dir) = fixture.run_tape(
        "out-mutated-pack",
        &[],
        &[("FAKE_MUTATE_PATH", manifest.display().to_string())],
    );
    fs::write(&manifest, orig_manifest).expect("restore manifest");
    assert_eq!(pack_out.status.code(), Some(1));
    let r_pack = read_receipt(&pack_dir);
    assert_eq!(r_pack["identity_stable"], json!(false));
    assert_ne!(
        r_pack["pack_manifest_sha256_before"],
        r_pack["pack_manifest_sha256"]
    );
    assert_eq!(r_pack["pass"], json!(false));

    // 3. Mutating --from-save mid-run fails receipt with differing before/after hashes.
    let source_save = fixture.checkout.dir.join("source.sram");
    fs::write(&source_save, b"source-initial").expect("write source save");
    let original = fixture.start_from_save(&source_save);
    let (src_out, src_dir) = fixture.run_tape(
        "out-mutated-source",
        &["--from-save", source_save.to_str().unwrap()],
        &[("FAKE_MUTATE_PATH", source_save.display().to_string())],
    );
    fs::write(&fixture.tape, original).unwrap();
    assert_eq!(src_out.status.code(), Some(1));
    let r_src = read_receipt(&src_dir);
    assert_ne!(r_src["source_sha256_before"], r_src["source_sha256_after"]);
    assert_eq!(r_src["pass"], json!(false));

    // 4. Mutating --rss-probe-save mid-run fails receipt even with a flat RSS verdict.
    let probe_copy = fixture.checkout.dir.join("probe-mutated.sram");
    fs::write(&probe_copy, b"probe save").expect("write probe copy");
    let flat_samples = synthetic_samples(&[(300.0, 100.0, 10, 1); 6]).to_string();
    let ok_bracket = synthetic_bracket(100.0, 100.0).to_string();
    let (probe_out, probe_dir) = fixture.run_tape(
        "out-mutated-probe",
        &[
            "--stop-at",
            "15000",
            "--rss-every",
            "2500",
            "--rss-warmup-frames",
            "5000",
            "--rss-bound-mb",
            "16",
            "--rss-probe-save",
            probe_copy.to_str().unwrap(),
        ],
        &[
            ("FAKE_RSS_SAMPLES", flat_samples),
            ("FAKE_RSS_PROBES", ok_bracket),
            ("FAKE_MUTATE_PATH", probe_copy.display().to_string()),
        ],
    );
    assert_eq!(probe_out.status.code(), Some(1));
    let r_probe = read_receipt(&probe_dir);
    assert_eq!(r_probe["rss"]["pass"], json!(true));
    assert_ne!(
        r_probe["rss_probe_save_sha256_before"],
        r_probe["rss_probe_save_sha256_after"]
    );
    assert_eq!(r_probe["pass"], json!(false));

    // 5. Mutating a chapter checkpoint save mid-run flips checkpoint_saves_stable -> false.
    let cp_save = fixture.checkout.dir.join("chapter00.sram");
    fs::write(&cp_save, b"chapter-00-initial").expect("write checkpoint save");
    let checkpoints = fixture.checkout.dir.join("checkpoints.json");
    fs::write(
        &checkpoints,
        json!([{"frame": 50, "label": "00-academy", "expect_save": cp_save.to_str().unwrap()}])
            .to_string(),
    )
    .expect("write checkpoints");
    let (cp_out, cp_dir) = fixture.run_tape(
        "out-mutated-cp",
        &["--checkpoints", checkpoints.to_str().unwrap()],
        &[("FAKE_MUTATE_PATH", cp_save.display().to_string())],
    );
    assert_eq!(cp_out.status.code(), Some(1));
    let r_cp = read_receipt(&cp_dir);
    assert_eq!(r_cp["checkpoints_passed"], json!(true));
    assert_eq!(r_cp["checkpoint_saves_stable"], json!(false));
    assert_eq!(r_cp["pass"], json!(false));
}

#[test]
fn endpoint_and_save_mismatches_fail_receipt() {
    let fixture = TapeFixture::new("tape-endpoint-mismatches");
    let expect_save = fixture.checkout.dir.join("expect.sram");
    fs::write(&expect_save, b"expected-bytes").expect("write expect save");
    let written_save = fixture.checkout.dir.join("written.sram");
    fs::write(&written_save, b"expected-camp-save").expect("write expected camp save");

    // 1. --expect-save mismatch fails receipt.
    let (exp_out, exp_dir) = fixture.run_tape(
        "out-expect-mismatch",
        &["--expect-save", expect_save.to_str().unwrap()],
        &[("FAKE_SNAPSHOT_BYTES", "different-slot-bytes".to_owned())],
    );
    assert_eq!(exp_out.status.code(), Some(1));
    let r_exp = read_receipt(&exp_dir);
    assert_ne!(r_exp["snapshot_sha256"], r_exp["expected_sha256"]);
    assert_eq!(r_exp["pass"], json!(false));

    // 2. --expect-written-save byte mismatch fails even when camp SAVE is acknowledged.
    let (wr_out, wr_dir) = fixture.run_tape(
        "out-written-mismatch",
        &["--expect-written-save", written_save.to_str().unwrap()],
        &[
            ("FAKE_WRITE_LIVE_SLOT", "wrong-camp-bytes".to_owned()),
            ("FAKE_CAMP_SAVE_ACKS", "[1, 0, 0]".to_owned()),
        ],
    );
    assert_eq!(wr_out.status.code(), Some(1));
    let r_wr = read_receipt(&wr_dir);
    assert_eq!(r_wr["ordinary_save_acknowledged"], json!(true));
    assert_eq!(r_wr["ordinary_save_matches"], json!(false));
    assert_eq!(r_wr["pass"], json!(false));

    // 3. Missing snapshot file fails receipt.
    let (no_snap_out, no_snap_dir) = fixture.run_tape(
        "out-no-snapshot",
        &[],
        &[("FAKE_SKIP_SNAPSHOT", "1".to_owned())],
    );
    assert_eq!(no_snap_out.status.code(), Some(1));
    let r_snap = read_receipt(&no_snap_dir);
    assert!(r_snap["snapshot_sha256"].is_null());
    assert_eq!(r_snap["pass"], json!(false));

    // 4. Non-passing driver report result fails receipt.
    let (fail_rep_out, fail_rep_dir) = fixture.run_tape(
        "out-fail-report",
        &[],
        &[("FAKE_REPORT_RESULT", "fail".to_owned())],
    );
    assert_eq!(fail_rep_out.status.code(), Some(1));
    let r_fail = read_receipt(&fail_rep_dir);
    assert_eq!(r_fail["native_report"]["result"], json!("fail"));
    assert_eq!(r_fail["pass"], json!(false));

    // 5. Missing native.json report fails receipt cleanly without panicking.
    let (no_rep_out, no_rep_dir) = fixture.run_tape(
        "out-no-report",
        &[],
        &[("FAKE_SKIP_REPORT", "1".to_owned())],
    );
    assert_eq!(no_rep_out.status.code(), Some(1));
    let r_norep = read_receipt(&no_rep_dir);
    assert!(r_norep["native_report"].is_null());
    assert_eq!(r_norep["pass"], json!(false));
}

#[test]
fn explicit_library_override_rss_object_bound_and_observation_triggered_render() {
    let fixture = TapeFixture::new("tape-overrides-and-obs-render");

    // 1. Explicit --library snapshots the requested file (distinct SHA from checkout library).
    let alt_lib = fixture.checkout.dir.join("alt-libpsiv_godot.so");
    let mut alt_bytes = fs::read(&fixture.checkout.library).expect("read checkout library");
    alt_bytes.extend_from_slice(b"\n# distinct-library-overlay\n");
    fs::write(&alt_lib, &alt_bytes).expect("write alt library");
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&alt_lib, fs::Permissions::from_mode(0o755))
            .expect("chmod +x alt library");
    }
    let alt_sha = sha256_file(&alt_lib).expect("hash alt library");
    assert_ne!(alt_sha, fixture.library_sha256);

    let (lib_out, lib_dir) = fixture.run_tape(
        "out-alt-lib",
        &["--library", alt_lib.to_str().unwrap()],
        &[],
    );
    assert_eq!(
        lib_out.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&lib_out.stdout),
        String::from_utf8_lossy(&lib_out.stderr),
    );
    let r_lib = read_receipt(&lib_dir);
    assert_eq!(r_lib["pass"], json!(true));
    assert_eq!(r_lib["run_root"]["library_sha256"], json!(alt_sha));
    assert_eq!(r_lib["mapped_library_matches_preflight"], json!(true));

    // 2. Explicit --rss-object-bound overrides default object bound in receipt and verdict.
    let probe_str = fixture.probe_save.to_str().unwrap();
    let flat_samples = synthetic_samples(&[(300.0, 100.0, 10, 1); 6]).to_string();
    let obj_growth_bracket = json!({
        "start": synthetic_probe(100.0, 2800, 150.0),
        "end": synthetic_probe(100.0, 2812, 150.0),
    })
    .to_string();
    let (pass_obj_out, pass_obj_dir) = fixture.run_tape(
        "out-obj-bound-pass",
        &[
            "--stop-at",
            "15000",
            "--rss-every",
            "2500",
            "--rss-warmup-frames",
            "5000",
            "--rss-bound-mb",
            "16",
            "--rss-object-bound",
            "20",
            "--rss-probe-save",
            probe_str,
        ],
        &[
            ("FAKE_RSS_SAMPLES", flat_samples.clone()),
            ("FAKE_RSS_PROBES", obj_growth_bracket.clone()),
        ],
    );
    assert_eq!(pass_obj_out.status.code(), Some(0));
    let r_pass_obj = read_receipt(&pass_obj_dir);
    assert_eq!(r_pass_obj["rss"]["object_bound"], json!(20));
    assert_eq!(r_pass_obj["pass"], json!(true));

    let (fail_obj_out, fail_obj_dir) = fixture.run_tape(
        "out-obj-bound-fail",
        &[
            "--stop-at",
            "15000",
            "--rss-every",
            "2500",
            "--rss-warmup-frames",
            "5000",
            "--rss-bound-mb",
            "16",
            "--rss-object-bound",
            "5",
            "--rss-probe-save",
            probe_str,
        ],
        &[
            ("FAKE_RSS_SAMPLES", flat_samples),
            ("FAKE_RSS_PROBES", obj_growth_bracket),
        ],
    );
    assert_eq!(fail_obj_out.status.code(), Some(1));
    let r_fail_obj = read_receipt(&fail_obj_dir);
    assert_eq!(r_fail_obj["rss"]["object_bound"], json!(5));
    assert_eq!(r_fail_obj["rss"]["bracket"]["pass"], json!(false));
    assert_eq!(r_fail_obj["pass"], json!(false));

    // 3. Observation with `capture: true` automatically selects xvfb-run without --render-capture.
    let tape_sha = sha256(&fs::read(&fixture.tape).unwrap());
    let obs_path = fixture.checkout.dir.join("obs-capture.json");
    fs::write(
        &obs_path,
        json!({
            "tape_sha256": tape_sha,
            "requests": [{"frame": 10, "label": "shot", "capture": true}]
        })
        .to_string(),
    )
    .expect("write obs-capture.json");
    let (obs_out, obs_dir) = fixture.run_tape(
        "out-obs-render",
        &[
            "--observations",
            obs_path.to_str().unwrap(),
            "--xvfb-run-bin",
            fixture.xvfb_run_bin.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(
        obs_out.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&obs_out.stdout),
        String::from_utf8_lossy(&obs_out.stderr),
    );
    let r_obs = read_receipt(&obs_dir);
    assert_eq!(r_obs["pass"], json!(true));
    assert_eq!(r_obs["observations_passed"], json!(true));
    assert_eq!(r_obs["effective_psiv_env"]["PSIV_TAPE_CAPTURE"], json!(""));
    assert!(r_obs["capture"].is_null());
    assert!(
        fs::read_to_string(&fixture.xvfb_log)
            .expect("xvfb log")
            .contains("--display-driver x11")
    );
}

#[test]
fn additional_preflight_refusals_reject_before_lock_or_out_creation() {
    let fixture = TapeFixture::new("tape-extra-refusals");
    let probe_str = fixture.probe_save.to_str().unwrap();

    // 1. --rss-bound-mb without --rss-every refused with exit 2.
    let out_no_every = fixture.checkout.dir.join("refused-no-every");
    let res_no_every = fixture
        .base_command()
        .args([
            "--tape",
            fixture.tape.to_str().unwrap(),
            "--pack",
            fixture.pack.to_str().unwrap(),
            "--out",
            out_no_every.to_str().unwrap(),
            "--rss-warmup-frames",
            "5000",
            "--rss-bound-mb",
            "16",
            "--rss-probe-save",
            probe_str,
        ])
        .output()
        .expect("run no-every refusal");
    assert_eq!(res_no_every.status.code(), Some(2));
    assert!(!out_no_every.exists());

    // 2. Pack directory lacking manifest.json refused with exit 2.
    let empty_pack = fixture.checkout.dir.join("empty-pack");
    fs::create_dir(&empty_pack).expect("create empty pack");
    let out_bad_pack = fixture.checkout.dir.join("refused-bad-pack");
    let res_bad_pack = fixture
        .base_command()
        .args([
            "--tape",
            fixture.tape.to_str().unwrap(),
            "--pack",
            empty_pack.to_str().unwrap(),
            "--out",
            out_bad_pack.to_str().unwrap(),
        ])
        .output()
        .expect("run bad-pack refusal");
    assert_eq!(res_bad_pack.status.code(), Some(2));
    assert!(!out_bad_pack.exists());

    // 3. Missing --from-save file refused with exit 2.
    let missing_save = fixture.checkout.dir.join("missing.sram");
    let out_missing_save = fixture.checkout.dir.join("refused-missing-save");
    let res_missing_save = fixture
        .base_command()
        .args([
            "--tape",
            fixture.tape.to_str().unwrap(),
            "--pack",
            fixture.pack.to_str().unwrap(),
            "--from-save",
            missing_save.to_str().unwrap(),
            "--out",
            out_missing_save.to_str().unwrap(),
        ])
        .output()
        .expect("run missing-save refusal");
    assert_eq!(res_missing_save.status.code(), Some(2));
    assert!(!out_missing_save.exists());

    // None of the preflight refusals should invoke psiv-gate.
    assert!(!fixture.gate_log.exists());
}

/// Maps `TakesItsGodotSlot::test_negative_control_under_an_exclusive_holder_it_takes_nothing_new`
/// against the real `psiv_gate::reservation` lock (not only a shell stub).
#[cfg(target_os = "linux")]
#[test]
fn real_psiv_gate_nested_exclusive_holder_takes_no_new_slot() {
    use psiv_native_verify::certification::{
        HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV,
    };

    use crate::signal_helpers::{
        BIN, assert_lock_released, setup_real_gate_wrapper, wait_child_output,
    };

    let fixture = TapeFixture::new("tape-real-nested-exclusive");
    let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
    let out = fixture.checkout.dir.join("out-real-nested");

    let child = crate::signal_helpers::gate_wrapper_command(&real_gate)
        .args([
            "lock",
            "run",
            "--class",
            "exclusive",
            "--",
            BIN,
            "tape",
            "--root",
            fixture.checkout.source.to_str().unwrap(),
            "--gate-bin",
            real_gate.to_str().unwrap(),
            "--tape",
            fixture.tape.to_str().unwrap(),
            "--pack",
            fixture.pack.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--timeout",
            "60",
        ])
        .env("PSIV_GODOT", &fixture.godot_bin)
        .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
        .env("HOME", &fixture.checkout.home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", fixture.checkout.home.join("gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", &fixture.checkout.dir)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .env_remove(HEAVY_LOCK_CLASS_ENV)
        .env_remove(HEAVY_LOCK_SLOTS_ENV)
        .env_remove("PSIV_GATE_BINARY")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn nested exclusive real-gate tape");

    let output = wait_child_output(child);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("native tape: PASS;"), "{stdout}");
    assert_eq!(read_receipt(&out)["pass"], json!(true));
    assert_lock_released(&fixture.lock_file);
}
