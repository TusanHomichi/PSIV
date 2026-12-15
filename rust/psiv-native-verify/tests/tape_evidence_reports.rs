//! Synthetic integration tests for native JSON report reading, chapter
//! checkpoints, observation wrappers, and `TapeReceipt` projection/verdicts
//! (`psiv_native_verify::tape::evidence`, `#887`).
//!
//! Old Python test mapping (`tests/test_verify_native_tape.py` and
//! `tests/test_verify_native_route.py::DriverCheckpoints`):
//! - `NativeReport::test_a_truncated_report_names_the_file_and_the_log`
//!   -> [`truncated_report_names_the_file_and_the_log`]
//! - `DriverCheckpoints::test_every_checkpoint_must_be_reached_and_match`
//!   -> [`every_checkpoint_must_be_reached_and_match`]
//! - `DriverCheckpoints::test_a_chapter_save_that_changes_during_the_replay_is_seen`
//!   -> [`chapter_save_mutation_during_replay_is_detected`]
//! - `NativeTapeReceiptRss::test_the_replay_runs_from_a_run_root_and_records_its_library`
//!   (receipt/run-root evidence projection) -> [`receipt_projects_run_root_and_preserves_python_schema`]
//! - `NativeTapeReceiptRss::test_a_flat_run_passes_and_a_failing_rss_verdict_fails_the_receipt`
//!   (RSS verdict & probe save stability) -> [`flat_rss_verdict_passes_and_failing_rss_or_probe_mutation_fails_receipt`]
//! - `NativeTapeReceiptRss::test_release_probe_failures_write_a_failed_receipt_and_report_without_crashing`
//!   (failed release probe receipt projection) -> [`release_probe_failure_receipt_serializes_cleanly_as_fail`]

#[cfg(unix)]
#[expect(dead_code, reason = "shared hermetic run-root test fixture")]
#[path = "run_root_common/mod.rs"]
mod run_root_common;

#[cfg(unix)]
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use psiv_native_verify::sha256;
#[cfg(unix)]
use psiv_native_verify::tape::evidence::{
    MappedExtension, TapeReceipt, collect_file_identities, host_power_at,
    ordinary_save_acknowledged, pack_manifest_sha256, round_elapsed_s, sha256_file,
    source_identity, write_receipt,
};
use psiv_native_verify::tape::evidence::{
    checkpoint_save_hashes, checkpoints_passed, load_checkpoints, load_observation_requests,
    observations_passed, read_json_report,
};
#[cfg(unix)]
use run_root_common::Checkout;
use serde_json::{Value, json};

fn write_checkpoints_fixture(root: &Path, frames: &[u64]) -> PathBuf {
    let mut entries = Vec::new();
    for (index, &frame) in frames.iter().enumerate() {
        let save = root.join(format!("s{index}.sram"));
        fs::write(&save, [index as u8]).expect("write checkpoint save");
        entries.push(json!({
            "frame": frame,
            "label": format!("c{index}"),
            "expect_save": save,
        }));
    }
    let path = root.join("checkpoints.json");
    fs::write(&path, serde_json::to_string(&entries).expect("json")).expect("write checkpoints");
    path
}

/// Maps `NativeReport::test_a_truncated_report_names_the_file_and_the_log`.
#[test]
fn truncated_report_names_the_file_and_the_log() {
    let scratch = psiv_testkit::scratch_dir("te-report");
    let report = scratch.join("report.json");
    let log = scratch.join("run.log");

    assert_eq!(
        read_json_report(&report, Some(&log)).expect("missing"),
        None
    );

    fs::write(&report, "{\"camp_save_acks\": [1, ").expect("write truncated");
    let err = read_json_report(&report, Some(&log)).expect_err("truncated must fail");
    let msg = err.to_string();
    assert!(msg.contains("report.json is not valid JSON"), "{msg}");
    assert!(msg.contains("run.log"), "{msg}");

    // Without a log path, omits the log suffix cleanly.
    let err_no_log = read_json_report(&report, None).expect_err("truncated without log");
    assert!(
        err_no_log
            .to_string()
            .contains("report.json is not valid JSON")
    );
    assert!(!err_no_log.to_string().contains("the run's log is"));

    // Valid JSON parses cleanly.
    fs::write(&report, "{\"pass\": true}").expect("write valid");
    assert_eq!(
        read_json_report(&report, Some(&log)).expect("valid"),
        Some(json!({"pass": true}))
    );

    // Negative controls: non-UTF-8, directory, and symlink fail closed.
    fs::write(&report, [0xff, 0xfe]).expect("write invalid utf8");
    assert!(read_json_report(&report, Some(&log)).is_err());
    assert!(read_json_report(scratch.path(), Some(&log)).is_err());
    #[cfg(unix)]
    {
        let link = scratch.join("report-link.json");
        std::os::unix::fs::symlink(&report, &link).expect("symlink report");
        assert!(read_json_report(&link, Some(&log)).is_err());
    }
}

/// Maps `DriverCheckpoints::test_every_checkpoint_must_be_reached_and_match`.
#[test]
fn every_checkpoint_must_be_reached_and_match() {
    let scratch = psiv_testkit::scratch_dir("te-checkpoints");
    let listed = write_checkpoints_fixture(scratch.path(), &[10, 15]);
    let hashes = checkpoint_save_hashes(Some(&listed)).unwrap();
    let good = json!({
        "frames_consumed": 15,
        "checkpoints": [
            {"label": "c0", "frame": 10, "match": true, "snapshot_sha256":hashes["c0"]},
            {"label": "c1", "frame": 15, "match": true, "snapshot_sha256":hashes["c1"]},
        ]
    });
    assert!(checkpoints_passed(Some(&good), Some(&listed)).expect("good"));
    assert!(checkpoints_passed(None, None).expect("no checkpoints"));
    assert!(!checkpoints_passed(None, Some(&listed)).expect("no result"));
    for (field, wrong) in [
        ("frame", json!(11)),
        ("frame", json!(10.0)),
        ("label", json!("wrong")),
        ("match", json!(false)),
        ("match", json!(1)),
        ("snapshot_sha256", json!(null)),
        ("snapshot_sha256", json!(hashes["c1"])),
    ] {
        let mut bad = good.clone();
        bad["checkpoints"][0][field] = wrong;
        assert!(
            !checkpoints_passed(Some(&bad), Some(&listed)).unwrap(),
            "{bad}"
        );
    }
    let [first, second] = [&good["checkpoints"][0], &good["checkpoints"][1]];
    for bad in [
        json!({}),
        json!({"checkpoints":{}}),
        json!({"checkpoints":[]}),
        json!({"checkpoints":[first]}),
        json!({"checkpoints":[first,second,second]}),
        json!({"checkpoints":[second,first]}),
    ] {
        assert!(
            !checkpoints_passed(Some(&bad), Some(&listed)).unwrap(),
            "{bad}"
        );
    }

    // Malformed checkpoint manifests fail closed.
    for bad_manifest in [
        "[]",
        "[{\"frame\": 0, \"label\": \"c0\", \"expect_save\": \"s0\"}]",
        "[{\"frame\": 10, \"label\": \"c0\", \"expect_save\": \"s0\"}, {\"frame\": 10, \"label\": \"c1\", \"expect_save\": \"s1\"}]",
        "[{\"frame\": 10, \"label\": \"dup\", \"expect_save\": \"s0\"}, {\"frame\": 15, \"label\": \"dup\", \"expect_save\": \"s1\"}]",
        "[{\"frame\": 10, \"label\": \"c0\", \"expect_save\": \"s0\", \"extra\": true}]",
    ] {
        let bad_file = scratch.join("bad-cp.json");
        fs::write(&bad_file, bad_manifest).expect("write bad cp");
        assert!(
            load_checkpoints(&bad_file).is_err(),
            "must reject {bad_manifest}"
        );
    }
    #[cfg(unix)]
    {
        let link = scratch.join("cp-link.json");
        std::os::unix::fs::symlink(&listed, &link).expect("symlink checkpoints");
        assert!(load_checkpoints(&link).is_err());
    }
}

/// Maps `DriverCheckpoints::test_a_chapter_save_that_changes_during_the_replay_is_seen`.
#[test]
fn chapter_save_mutation_during_replay_is_detected() {
    let scratch = psiv_testkit::scratch_dir("te-cp-hashes");
    let listed = write_checkpoints_fixture(scratch.path(), &[10, 15]);
    let before = checkpoint_save_hashes(Some(&listed)).expect("before hashes");
    assert_eq!(
        before.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["c0", "c1"]
    );
    assert_eq!(
        before,
        checkpoint_save_hashes(Some(&listed)).expect("repeat")
    );

    fs::write(scratch.join("s1.sram"), b"changed").expect("mutate s1");
    let after = checkpoint_save_hashes(Some(&listed)).expect("after hashes");
    assert_ne!(before, after);
    assert_eq!(before["c0"], after["c0"]);
    assert_eq!(after["c1"], sha256(b"changed"));
    assert!(checkpoint_save_hashes(None).expect("none").is_empty());
}

#[test]
fn observations_wrapper_delegates_to_psiv_native_verify_contract() {
    let scratch = psiv_testkit::scratch_dir("te-obs");
    let tape_sha = sha256(b"tape");
    let manifest_path = scratch.join("requests.json");
    fs::write(
        &manifest_path,
        json!({
            "tape_sha256": tape_sha,
            "requests": [{"frame": 5, "label": "shot", "capture": true}],
        })
        .to_string(),
    )
    .expect("write manifest");

    let reqs =
        load_observation_requests(Some(&manifest_path), Some(&tape_sha)).expect("valid manifest");
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].label, "shot");
    assert!(load_observation_requests(Some(&manifest_path), Some(&sha256(b"other"))).is_err());

    let obs_dir = scratch.join("observations");
    fs::create_dir(&obs_dir).expect("create obs dir");
    let shot = obs_dir.join("shot.png");
    let png = psiv_pack::png::encode_rgb(1280, 800, &vec![0; 1280 * 800 * 3]).unwrap();
    fs::write(&shot, &png).expect("write shot");
    let report = json!({
        "frames_consumed": 5,
        "observations": [{
            "label": "shot",
            "frame": 5,
            "state": {"map": 1, "cell": [2, 3]},
            "capture": shot,
            "capture_file_sha256": sha256(&png),
        }]
    });
    assert!(observations_passed(&reqs, Some(&report), &obs_dir));
    assert!(!observations_passed(&reqs, None, &obs_dir));

    // Mutating capture bytes fails closed.
    fs::write(&shot, b"tampered").expect("tamper shot");
    assert!(!observations_passed(&reqs, Some(&report), &obs_dir));
    assert!(observations_passed(&[], None, &obs_dir));
}

// These receipt tests take a real POSIX code and Git input snapshot.
#[cfg(unix)]
mod posix {
    use super::*;
    fn build_passing_receipt(checkout: &Checkout) -> (TapeReceipt, PathBuf) {
        checkout.git(&["add", "."]);
        checkout.git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "base",
        ]);

        let run_root = checkout.create("run-root").expect("create run root");
        let driver = checkout.dir.join("native_tape.gd");
        let verifier = checkout.dir.join("psiv-native-verify");
        let godot = checkout.dir.join("godot-bin");
        let tape = checkout.dir.join("run.tape");
        let snapshot = checkout.dir.join("slot_1.snapshot.sram");
        fs::write(&driver, b"# driver\n").expect("write driver");
        fs::write(&verifier, b"verifier").expect("write verifier");
        fs::write(&godot, b"godot").expect("write godot");
        fs::write(&tape, b"tape bytes").expect("write tape");
        fs::write(&snapshot, b"slot bytes").expect("write snapshot");

        let code = collect_file_identities([
            ("extension", run_root.library.as_path()),
            ("driver", driver.as_path()),
            ("verifier", verifier.as_path()),
            ("godot", godot.as_path()),
        ])
        .expect("code identities");
        let git = source_identity(&checkout.source).expect("source identity");
        let pack = checkout.packs.join("v1");
        let pack_sha = pack_manifest_sha256(&pack).expect("pack manifest sha256");
        let tape_sha = sha256_file(&tape).expect("tape sha256");
        let snapshot_sha = sha256_file(&snapshot).expect("snapshot sha256");

        let ext = &code["extension"];
        let mapped = MappedExtension {
            pid: 4321,
            path: ext.path.clone(),
            device_in_proc_maps: "08:01".to_owned(),
            inode: ext.inode,
            segment: "7f000000-7f001000".to_owned(),
            observed_at_utc: "2026-12-14T00:00:00.000000+00:00".to_owned(),
        };
        let mut env = BTreeMap::new();
        env.insert(
            "PSIV_RUNTIME_PACK".to_owned(),
            run_root.pack().to_string_lossy().into_owned(),
        );

        let receipt = TapeReceipt {
            command: vec![
                godot.to_string_lossy().into_owned(),
                "--path".to_owned(),
                run_root.project().to_string_lossy().into_owned(),
            ],
            exit_code: 0,
            elapsed_s: round_elapsed_s(1.2345).expect("elapsed_s"),
            started_at_utc: "2026-12-14T00:00:00.000000+00:00".to_owned(),
            ended_at_utc: "2026-12-14T00:00:01.234500+00:00".to_owned(),
            code_identity_before: code.clone(),
            code_identity_after: code,
            source_identity_before: git.clone(),
            source_identity_after: Some(git),
            identity_stable: true,
            mapped_extension: Some(mapped),
            mapped_library_matches_preflight: true,
            pack_manifest_sha256_before: pack_sha.clone(),
            launch_pack_unverified: false,
            tape_sha256_before: tape_sha.clone(),
            effective_psiv_env: env,
            removed_inherited_psiv_keys: vec!["PSIV_OLD".to_owned()],
            run_root: run_root.record.clone(),
            tape: tape.to_string_lossy().into_owned(),
            tape_sha256: Some(tape_sha),
            source_save: None,
            source_sha256_before: None,
            source_sha256_after: None,
            live_slot_sha256: None,
            expected_save: None,
            expected_sha256: None,
            expected_written_save: None,
            expected_written_sha256: None,
            ordinary_save_matches: false,
            ordinary_save_acknowledged: false,
            snapshot_sha256: Some(snapshot_sha),
            pack: pack.to_string_lossy().into_owned(),
            pack_manifest_sha256: Some(pack_sha),
            native_report: Some(json!({"result": "pass"})),
            godot_log: checkout
                .dir
                .join("godot.log")
                .to_string_lossy()
                .into_owned(),
            run_log: checkout
                .dir
                .join("godot-run.log")
                .to_string_lossy()
                .into_owned(),
            capture: None,
            exit_leaks: Vec::new(),
            checkpoints_file: None,
            checkpoint_saves_sha256: BTreeMap::new(),
            checkpoint_saves_stable: true,
            checkpoints_passed: true,
            observations: Vec::new(),
            observations_passed: true,
            host_power: host_power_at(&checkout.dir.join("no-sys"), &checkout.dir.join("no-proc")),
            rss_probe_save: None,
            rss_probe_save_sha256_before: None,
            rss_probe_save_sha256_after: None,
            rss: None,
            interrupted: None,
            evidence_errors: Vec::new(),
            pass: false,
        }
        .finalize();

        let out_dir = checkout.dir.join("out");
        (receipt, out_dir)
    }

    /// Maps `NativeTapeReceiptRss::test_the_replay_runs_from_a_run_root_and_records_its_library`
    /// (receipt projection and exact 49-key Python schema).
    #[test]
    fn receipt_projects_run_root_and_preserves_python_schema() {
        let checkout = Checkout::new("te-receipt-schema");
        let (receipt, out_dir) = build_passing_receipt(&checkout);
        assert!(receipt.pass);
        assert_eq!(receipt.elapsed_s, 1.235);
        assert_eq!(
            receipt.code_identity_before["extension"].path,
            fs::canonicalize(&receipt.run_root.library)
                .expect("canonical run-root library")
                .to_string_lossy()
        );
        assert_eq!(
            receipt.effective_psiv_env["PSIV_RUNTIME_PACK"],
            receipt
                .run_root
                .pack
                .as_ref()
                .expect("pack")
                .to_string_lossy()
        );
        assert_eq!(receipt.run_root.library_sha256, sha256(b"library v1"));

        let written_path = write_receipt(&out_dir, &receipt).expect("write receipt.json");
        let text = fs::read_to_string(&written_path).expect("read receipt.json");
        assert!(text.ends_with('\n'));
        let parsed: Value = serde_json::from_str(&text).expect("parse receipt.json");
        let keys: Vec<&str> = parsed
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        let expected_keys = vec![
            "capture",
            "checkpoint_saves_sha256",
            "checkpoint_saves_stable",
            "checkpoints_file",
            "checkpoints_passed",
            "code_identity_after",
            "code_identity_before",
            "command",
            "effective_psiv_env",
            "elapsed_s",
            "ended_at_utc",
            "exit_code",
            "exit_leaks",
            "expected_save",
            "expected_sha256",
            "expected_written_save",
            "expected_written_sha256",
            "godot_log",
            "host_power",
            "identity_stable",
            "live_slot_sha256",
            "mapped_extension",
            "mapped_library_matches_preflight",
            "native_report",
            "observations",
            "observations_passed",
            "ordinary_save_acknowledged",
            "ordinary_save_matches",
            "pack",
            "pack_manifest_sha256",
            "pack_manifest_sha256_before",
            "pass",
            "removed_inherited_psiv_keys",
            "rss",
            "rss_probe_save",
            "rss_probe_save_sha256_after",
            "rss_probe_save_sha256_before",
            "run_log",
            "run_root",
            "snapshot_sha256",
            "source_identity_after",
            "source_identity_before",
            "source_save",
            "source_sha256_after",
            "source_sha256_before",
            "started_at_utc",
            "tape",
            "tape_sha256",
            "tape_sha256_before",
        ];
        assert_eq!(keys, expected_keys);

        // Round-trip deserialization back into TapeReceipt preserves equality.
        let roundtrip: TapeReceipt =
            serde_json::from_value(parsed).expect("deserialize TapeReceipt");
        assert_eq!(roundtrip, receipt);

        // Negative control: write_receipt refuses overwriting a symlink and rejects non-finite elapsed_s.
        let mut bad_time = receipt.clone();
        bad_time.elapsed_s = f64::NAN;
        assert!(write_receipt(&out_dir, &bad_time).is_err());
        #[cfg(unix)]
        {
            let sym_out = checkout.dir.join("sym-out");
            fs::create_dir(&sym_out).expect("create sym-out");
            std::os::unix::fs::symlink(
                checkout.dir.join("target.json"),
                sym_out.join("receipt.json"),
            )
            .expect("symlink receipt.json");
            assert!(write_receipt(&sym_out, &receipt).is_err());
        }
    }

    /// Maps `NativeTapeReceiptRss::test_a_flat_run_passes_and_a_failing_rss_verdict_fails_the_receipt`.
    #[test]
    fn flat_rss_verdict_passes_and_failing_rss_or_probe_mutation_fails_receipt() {
        let checkout = Checkout::new("te-receipt-rss");
        let (base, _) = build_passing_receipt(&checkout);
        let probe_sha = sha256(b"probe save");

        let mut flat = base;
        flat.rss_probe_save = Some(
            checkout
                .dir
                .join("probe.sram")
                .to_string_lossy()
                .into_owned(),
        );
        flat.rss_probe_save_sha256_before = Some(probe_sha.clone());
        flat.rss_probe_save_sha256_after = Some(probe_sha);
        flat.rss = Some(json!({"pass": true, "bracket": {"pass": true, "static_growth_mb": 0.0}}));
        let flat = flat.finalize();
        assert!(flat.pass);

        // Failing RSS verdict fails receipt.
        let mut failing_rss = flat.clone();
        failing_rss.rss =
            Some(json!({"pass": false, "bracket": {"pass": false, "static_growth_mb": 40.0}}));
        let failing_rss = failing_rss.finalize();
        assert!(!failing_rss.pass);

        // Mutated probe save fails receipt even when RSS verdict passed.
        let mut mutated_probe = flat;
        mutated_probe.rss_probe_save_sha256_after = Some(sha256(b"mutated"));
        let mutated_probe = mutated_probe.finalize();
        assert!(!mutated_probe.pass);
    }

    /// Maps `NativeTapeReceiptRss::test_release_probe_failures_write_a_failed_receipt_and_report_without_crashing`.
    #[test]
    fn release_probe_failure_receipt_serializes_cleanly_as_fail() {
        let checkout = Checkout::new("te-receipt-release-probe");
        let (base, out_dir) = build_passing_receipt(&checkout);
        let probe_sha = sha256(b"probe save");

        for defect in [
            "end probe missing",
            "end probe did not settle",
            "unreadable RSS sample",
            "malformed probe caches",
            "orphan monitor capability mismatch",
        ] {
            let mut release_fail = base.clone();
            release_fail.rss_probe_save = Some(
                checkout
                    .dir
                    .join("probe.sram")
                    .to_string_lossy()
                    .into_owned(),
            );
            release_fail.rss_probe_save_sha256_before = Some(probe_sha.clone());
            release_fail.rss_probe_save_sha256_after = Some(probe_sha.clone());
            release_fail.rss = Some(json!({
                "pass": false,
                "static_available": false,
                "bracket": {"pass": false, "reason": defect},
            }));
            let release_fail = release_fail.finalize();
            assert!(!release_fail.pass, "{defect}");
            let path =
                write_receipt(&out_dir, &release_fail).expect("write failed release receipt");
            let text = fs::read_to_string(path).expect("read written receipt");
            let parsed: Value = serde_json::from_str(&text).expect("parse");
            assert_eq!(parsed["pass"], false);
            assert_eq!(parsed["rss"]["bracket"]["pass"], false);
            assert_eq!(parsed["rss"]["bracket"]["reason"], defect);
            assert!(parsed["rss"]["bracket"].get("static_growth_mb").is_none());
        }
    }

    #[test]
    fn matching_preflight_and_postflight_cannot_hide_a_different_launch_library() {
        let checkout = Checkout::new("te-foreign-extension");
        let (mut receipt, _) = build_passing_receipt(&checkout);
        assert!(receipt.compute_pass());
        assert_eq!(
            receipt.code_identity_before["extension"].sha256,
            receipt.run_root.library_sha256
        );
        receipt.run_root.library_sha256 = sha256(b"library selected by the outer probe");
        assert!(!receipt.compute_pass());
        assert!(!receipt.finalize().identity_stable);
    }

    #[test]
    fn receipt_compute_pass_fails_closed_against_stale_booleans_and_defects() {
        let checkout = Checkout::new("te-receipt-fail-closed");
        let (base, _) = build_passing_receipt(&checkout);
        assert!(base.compute_pass());

        assert_eq!(
            base.run_root.pack_sha256.as_ref(),
            Some(&base.pack_manifest_sha256_before)
        );
        for digest in [None, Some(sha256(b"foreign launch pack"))] {
            let mut other_pack = base.clone();
            other_pack.run_root.pack_sha256 = digest;
            assert!(!other_pack.compute_pass());
            assert!(!other_pack.finalize().identity_stable);
        }

        let mut unobserved = base.clone();
        unobserved.source_identity_after = None;
        assert!(!unobserved.compute_pass());
        let mut interrupted = base.clone();
        interrupted.evidence_errors.push("snapshot missing".into());
        assert!(!interrupted.compute_pass());

        // Stale `identity_stable: true` cannot mask pack hash drift.
        let mut pack_drift = base.clone();
        pack_drift.pack_manifest_sha256 = Some(sha256(b"drifted"));
        assert!(!pack_drift.compute_pass());

        // Stale `mapped_library_matches_preflight: true` cannot mask missing or wrong-inode map.
        let mut unmapped = base.clone();
        unmapped.mapped_extension = None;
        assert!(!unmapped.compute_pass());
        let mut wrong_inode = base.clone();
        wrong_inode.mapped_extension.as_mut().expect("mapped").inode += 1;
        assert!(!wrong_inode.compute_pass());

        // Exit leaks, nonzero exit code, missing snapshot, or failing checkpoints fail closed.
        let mut leaked = base.clone();
        leaked.exit_leaks = vec!["WARNING: ObjectDB instances leaked at exit".to_owned()];
        assert!(!leaked.compute_pass());

        let mut bad_exit = base.clone();
        bad_exit.exit_code = 1;
        assert!(!bad_exit.compute_pass());

        let mut no_snapshot = base.clone();
        no_snapshot.snapshot_sha256 = None;
        assert!(!no_snapshot.compute_pass());

        // Interrupted receipt always fails closed even with exit_code 0 and passing report.
        let mut interrupted = base.clone();
        interrupted.interrupted = Some("interrupted by SIGTERM".to_owned());
        assert!(!interrupted.compute_pass());
        let finalized_interrupted = interrupted.finalize();
        assert!(!finalized_interrupted.pass);
        assert!(!finalized_interrupted.identity_stable);
        let interrupted_json = finalized_interrupted.to_json().expect("encode interrupted");
        assert_eq!(interrupted_json["interrupted"], "interrupted by SIGTERM");
        assert!(
            base.to_json()
                .expect("encode base")
                .get("interrupted")
                .is_none()
        );

        // Source save requires unchanged hash AND driver verification flags.
        let mut with_source = base.clone();
        with_source.source_save = Some("src.sram".to_owned());
        with_source.source_sha256_before = Some(sha256(b"src"));
        with_source.source_sha256_after = Some(sha256(b"src"));
        assert!(!with_source.compute_pass()); // missing driver flags
        with_source.native_report = Some(json!({
            "result": "pass",
            "source_hash_verified_before_copy": true,
            "source_copied": true,
        }));
        assert!(with_source.compute_pass());

        // Ordinary camp SAVE acknowledgement strict typing (bool/float/zero/wrong length rejected).
        assert!(!ordinary_save_acknowledged(None));
        assert!(!ordinary_save_acknowledged(Some(
            &json!({"camp_save_acks": [0, 0, 0]})
        )));
        assert!(!ordinary_save_acknowledged(Some(
            &json!({"camp_save_acks": [true, 0, 0]})
        )));
        assert!(!ordinary_save_acknowledged(Some(
            &json!({"camp_save_acks": [1.0, 0, 0]})
        )));
        assert!(!ordinary_save_acknowledged(Some(
            &json!({"camp_save_acks": [1, 0]})
        )));
        assert!(ordinary_save_acknowledged(Some(
            &json!({"camp_save_acks": [3, 0, 0]})
        )));

        let mut written = base;
        let slot_sha = sha256(b"written-slot");
        written.expected_written_save = Some("expect.sram".to_owned());
        written.expected_written_sha256 = Some(slot_sha.clone());
        written.live_slot_sha256 = Some(slot_sha);
        written.native_report = Some(json!({"result": "pass", "camp_save_acks": [1, 0, 0]}));
        let written = written.finalize();
        assert!(written.ordinary_save_acknowledged);
        assert!(written.ordinary_save_matches);
        assert!(written.pass);
    }
}

#[test]
fn observation_map_and_cell_must_be_numeric_positions() {
    let request = json!([{"label":"here","frame":1}]);
    for (state, valid) in [
        (json!({"map":19.0,"cell":[12.0,34.0]}), true),
        (json!({"map":null,"cell":[]}), false),
        (json!({"map":19,"cell":[-1,12]}), false),
        (json!({"map":19,"cell":[12,34,56]}), false),
        (json!({"map":"19","cell":[12,34]}), false),
        (json!({"map":19.1,"cell":[12,34]}), false),
        (json!({"map":19,"cell":[12,null]}), false),
        (json!({"map":19,"cell":[12,34.5]}), false),
    ] {
        let report = json!({"observations":[{"label":"here","frame":1,"state":state}]});
        assert_eq!(
            psiv_native_verify::receipt(&request, &report, Path::new(".")).is_ok(),
            valid,
            "{state}"
        );
    }
}

#[cfg(unix)]
#[test]
fn observation_reader_rejects_special_files_before_reading_them() {
    let error = load_observation_requests(Some(Path::new("/dev/null")), None).unwrap_err();
    assert!(error.to_string().contains("regular file"), "{error}");
}

#[cfg(target_os = "linux")]
#[test]
fn checkpoint_hash_refuses_a_fifo_without_waiting_for_a_writer() {
    use rustix::fs::{CWD, Mode, mkfifoat};
    use std::{sync::mpsc, time::Duration};

    let root = psiv_testkit::scratch_dir("checkpoint-fifo");
    let fifo = root.join("slot");
    mkfifoat(CWD, &fifo, Mode::RUSR | Mode::WUSR).unwrap();
    let plan = root.join("points.json");
    let points = json!([{"label":"first", "frame":1, "expect_save":fifo}]);
    std::fs::write(&plan, points.to_string()).unwrap();

    let (send, receive) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        send.send(checkpoint_save_hashes(Some(&plan))).unwrap();
    });
    let result = receive.recv_timeout(Duration::from_secs(5));
    if result.is_err() {
        // Release a regressed blocking open so even a failed test can join.
        drop(
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&fifo)
                .unwrap(),
        );
    }
    reader.join().unwrap();
    let error = result
        .expect("checkpoint hashing waited for a writer")
        .unwrap_err();
    assert!(error.to_string().contains("regular file"), "{error}");
}
