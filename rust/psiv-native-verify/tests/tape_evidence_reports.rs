//! Synthetic integration tests for native JSON report reading, chapter
//! checkpoints, observation wrappers, and report helpers
//! (`psiv_native_verify::tape::evidence`, `#887`).
//!
//! Python counterparts in `tests/test_verify_native_tape.py`
//! - `NativeReport::test_a_truncated_report_names_the_file_and_the_log`
//!   -> [`truncated_report_names_the_file_and_the_log`]
//! - `DriverCheckpoints::test_every_checkpoint_must_be_reached_and_match`
//!   -> [`every_checkpoint_must_be_reached_and_match`]
//! - `DriverCheckpoints::test_a_chapter_save_that_changes_during_the_replay_is_seen`
//!   -> [`chapter_save_mutation_during_replay_is_detected`]

use std::fs;
use std::path::{Path, PathBuf};

use psiv_native_verify::sha256;
use psiv_native_verify::tape::evidence::{
    checkpoint_save_hashes, checkpoints_passed, load_checkpoints, load_observation_requests,
    observations_passed, ordinary_save_acknowledged, read_json_report, round_elapsed_s,
};
use serde_json::json;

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

#[test]
fn ordinary_save_ack_and_elapsed_rounding_enforce_strict_types() {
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

    assert_eq!(round_elapsed_s(1.2345).unwrap(), 1.235);
    assert!(round_elapsed_s(-0.1).is_err());
    assert!(round_elapsed_s(f64::NAN).is_err());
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
