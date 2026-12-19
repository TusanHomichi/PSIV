//! Direct Rust unit & library-contract tests porting `SaveHash`,
//! `LoadChapters`, `Receipts`, `DriverCheckpoints`, and negative-control
//! runner contracts from `tests/test_verify_native_route.py` (`#887`).

use std::fs;

use psiv_native_verify::route::{
    chapter_receipts, checkpoint_list, fnv1a64, load_chapters, summary_table,
};
use psiv_native_verify::sha256;
use psiv_native_verify::tape::evidence::{checkpoint_save_hashes, checkpoints_passed};
use serde_json::{Value, json};

use crate::{DEFAULT_CHAPTERS, read_json, write_run};

/// Maps `SaveHash::test_fnv_matches_the_published_vectors_the_tape_codec_uses`.
#[test]
fn fnv_matches_published_vectors() {
    assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(fnv1a64(b"foobar"), 0x8594_4171_f739_67e8);
}

/// Maps `LoadChapters::test_chapters_carry_their_cumulative_end_frames`.
#[test]
fn chapters_carry_cumulative_end_frames() {
    let dir = psiv_testkit::scratch_dir("route-load-chapters");
    let loaded = load_chapters(&write_run(dir.path(), DEFAULT_CHAPTERS), None).unwrap();
    assert_eq!(loaded.chapters_in_run, 3);
    let end_frames: Vec<u64> = loaded.chapters.iter().map(|c| c.end_frame).collect();
    let ids: Vec<&str> = loaded.chapters.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(end_frames, vec![10, 15, 22]);
    assert_eq!(ids, vec!["academy", "holt", "rune-dorin"]);
}

/// Maps `LoadChapters::test_a_prefix_reads_only_the_saves_it_replays`.
#[test]
fn prefix_reads_only_the_saves_it_replays() {
    let dir = psiv_testkit::scratch_dir("route-prefix-load");
    let run = write_run(dir.path(), DEFAULT_CHAPTERS);
    fs::remove_file(run.join("02-rune-dorin/slot_1.sram")).unwrap();
    let loaded = load_chapters(&run, Some("holt")).unwrap();
    let ids: Vec<&str> = loaded.chapters.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, vec!["academy", "holt"]);
    assert_eq!(
        loaded.chapters_in_run, 3,
        "the run's own chapter count still decides a full run"
    );
}

/// Maps `LoadChapters::test_a_save_that_changed_since_the_run_is_refused`.
#[test]
fn save_that_changed_since_run_is_refused() {
    let dir = psiv_testkit::scratch_dir("route-stale-save");
    let run = write_run(dir.path(), DEFAULT_CHAPTERS);
    fs::write(run.join("01-holt/slot_1.sram"), b"edited").unwrap();
    let err = load_chapters(&run, None).unwrap_err().to_string();
    assert!(err.contains("stale or edited"), "err={err}");
}

/// Maps `LoadChapters::test_a_missing_save_an_unknown_chapter_and_a_foreign_report_are_refused`.
#[test]
fn missing_save_unknown_chapter_and_foreign_report_are_refused() {
    let dir = psiv_testkit::scratch_dir("route-load-refusals");
    let run = write_run(dir.path(), DEFAULT_CHAPTERS);

    let err = load_chapters(&run, Some("nowhere"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("no chapter 'nowhere'"), "err={err}");

    fs::remove_file(run.join("00-academy/slot_1.sram")).unwrap();
    let err = load_chapters(&run, None).unwrap_err().to_string();
    assert!(err.contains("cannot read chapter save"), "err={err}");

    let mut report = read_json(&run.join("report.json"));
    report["frames"] = json!(report["frames"].as_u64().unwrap() + 1);
    fs::write(run.join("report.json"), report.to_string()).unwrap();
    let err = load_chapters(&run, None).unwrap_err().to_string();
    assert!(err.contains("do not add up"), "err={err}");

    // Path traversal chapter IDs must also fail closed.
    let mut bad_id = read_json(&run.join("report.json"));
    bad_id["frames"] = json!(22);
    bad_id["chapters"][0]["id"] = json!("../escape");
    fs::write(run.join("report.json"), bad_id.to_string()).unwrap();
    assert!(load_chapters(&run, None).is_err());

    fs::write(
        run.join("report.json"),
        json!({"result": "halted"}).to_string(),
    )
    .unwrap();
    let err = load_chapters(&run, None).unwrap_err().to_string();
    assert!(err.contains("not a completed run"), "err={err}");

    fs::write(run.join("report.json"), "{").unwrap();
    let err = load_chapters(&run, None).unwrap_err().to_string();
    assert!(err.contains("cannot read"), "err={err}");
}

/// Maps `Receipts::test_checkpoints_name_each_chapter_at_the_frame_it_ended_on`.
#[test]
fn checkpoints_name_each_chapter_at_its_end_frame() {
    let dir = psiv_testkit::scratch_dir("route-checkpoints");
    let loaded = load_chapters(&write_run(dir.path(), DEFAULT_CHAPTERS), None).unwrap();
    let listed = checkpoint_list(&loaded.chapters);
    let pairs: Vec<(&str, u64)> = listed.iter().map(|c| (c.label.as_str(), c.frame)).collect();
    assert_eq!(
        pairs,
        vec![("00-academy", 10), ("01-holt", 15), ("02-rune-dorin", 22)]
    );
    assert!(
        listed
            .iter()
            .all(|c| c.expect_save.ends_with("slot_1.sram"))
    );
}

/// Maps `Receipts::test_each_chapter_gets_its_own_wall_time_from_the_running_clock`.
#[test]
fn each_chapter_gets_its_own_wall_time_from_running_clock() {
    let dir = psiv_testkit::scratch_dir("route-receipt-wall");
    let loaded = load_chapters(&write_run(dir.path(), DEFAULT_CHAPTERS), None).unwrap();
    let native = json!({
        "checkpoints": [
            {"label": "00-academy", "frame": 10, "elapsed_ms": 2000, "match": true, "snapshot_sha256": sha256(b"save-0")},
            {"label": "01-holt", "frame": 15, "elapsed_ms": 2500, "match": true, "snapshot_sha256": sha256(b"save-1")},
            {"label": "02-rune-dorin", "frame": 22, "elapsed_ms": 3900, "match": true, "snapshot_sha256": sha256(b"save-2")},
        ]
    });
    let receipts = chapter_receipts(&loaded.chapters, Some(&native));
    let walls: Vec<f64> = receipts
        .iter()
        .map(|r| r.detail.as_ref().unwrap().wall_s)
        .collect();
    let speeds: Vec<Option<f64>> = receipts
        .iter()
        .map(|r| r.detail.as_ref().unwrap().frames_per_s)
        .collect();
    let spans: Vec<(u64, u64)> = receipts
        .iter()
        .map(|r| (r.start_frame, r.end_frame))
        .collect();
    assert_eq!(walls, vec![2.0, 0.5, 1.4]);
    assert_eq!(speeds, vec![Some(5.0), Some(10.0), Some(5.0)]);
    assert_eq!(spans, vec![(0, 10), (10, 15), (15, 22)]);
    assert!(receipts.iter().all(|r| r.matched && r.reached));
}

/// Maps `Receipts::test_a_divergence_keeps_its_first_byte_and_later_chapters_are_not_reached`.
#[test]
fn divergence_keeps_first_byte_and_later_chapters_not_reached() {
    let dir = psiv_testkit::scratch_dir("route-receipt-diverge");
    let loaded = load_chapters(&write_run(dir.path(), DEFAULT_CHAPTERS), None).unwrap();
    let native = json!({
        "checkpoints": [
            {"label": "00-academy", "frame": 10, "elapsed_ms": 1000, "match": true, "snapshot_sha256": sha256(b"save-0")},
            {"label": "01-holt", "frame": 15, "elapsed_ms": 1500, "match": false,
             "snapshot_sha256": sha256(b"save-1"), "first_differing_byte": 44,
             "divergent_snapshot": "x.divergence-01-holt"},
        ]
    });
    let receipts = chapter_receipts(&loaded.chapters, Some(&native));
    let flags: Vec<(bool, bool)> = receipts.iter().map(|r| (r.reached, r.matched)).collect();
    assert_eq!(flags, vec![(true, true), (true, false), (false, false)]);
    assert_eq!(
        receipts[1].detail.as_ref().unwrap().first_differing_byte,
        Some(44)
    );
    assert_eq!(
        receipts[1]
            .detail
            .as_ref()
            .unwrap()
            .divergent_snapshot
            .as_deref(),
        Some("x.divergence-01-holt")
    );

    // Unreached chapter must omit the 5 reached-only JSON keys, while reached
    // chapter includes all 5 keys (matching Python verify_native_route.py).
    let unreached_json: Value = serde_json::to_value(&receipts[2]).unwrap();
    let unreached_obj = unreached_json.as_object().unwrap();
    assert!(!unreached_obj.contains_key("wall_s"));
    assert!(!unreached_obj.contains_key("frames_per_s"));
    assert!(!unreached_obj.contains_key("snapshot_sha256"));
    assert!(!unreached_obj.contains_key("first_differing_byte"));
    assert!(!unreached_obj.contains_key("divergent_snapshot"));
    let reached_json: Value = serde_json::to_value(&receipts[0]).unwrap();
    let reached_obj = reached_json.as_object().unwrap();
    assert!(reached_obj.contains_key("wall_s"));
    assert!(reached_obj.contains_key("first_differing_byte"));
    assert!(reached_obj.contains_key("divergent_snapshot"));

    let table = summary_table(&receipts);
    assert!(
        table.contains("DIFFERS at frame 15 (first byte 44)"),
        "table={table}"
    );
    assert!(table.contains("not reached"), "table={table}");
}

/// Maps `Receipts::test_no_native_report_means_nothing_matched` plus Markdown
/// thousands grouping and zero-wall/missing-battles formatting edge cases.
#[test]
fn no_native_report_means_nothing_matched() {
    let dir = psiv_testkit::scratch_dir("route-receipt-none");
    let loaded = load_chapters(&write_run(dir.path(), DEFAULT_CHAPTERS), None).unwrap();
    let receipts = chapter_receipts(&loaded.chapters, None);
    assert!(!receipts.iter().any(|r| r.reached || r.matched));

    let big_run = write_run(&dir.join("big"), &[("finale", b"save-big", 1_234_567)]);
    let mut big_loaded = load_chapters(&big_run, None).unwrap();
    big_loaded.chapters[0].battles = None;
    let native = json!({
        "checkpoints": [
            {"label": "00-finale", "frame": 1_234_567, "elapsed_ms": 0, "match": true, "snapshot_sha256": sha256(b"save-big")},
        ]
    });
    let big_receipts = chapter_receipts(&big_loaded.chapters, Some(&native));
    assert_eq!(big_receipts[0].detail.as_ref().unwrap().frames_per_s, None);
    let table = summary_table(&big_receipts);
    assert!(
        table.contains("| 0 | finale | 1,234,567 | None | 0.0 | - | match |"),
        "table={table}"
    );
}

/// Maps `DriverCheckpoints::test_every_checkpoint_must_be_reached_and_match` and
/// `test_a_chapter_save_that_changes_during_the_replay_is_seen` using shared
/// `tape::evidence` directly.
#[test]
fn shared_driver_checkpoints_and_save_hashes_enforce_route_contract() {
    let dir = psiv_testkit::scratch_dir("route-driver-checkpoints");
    let mut specs = Vec::new();
    for (index, frame) in [10u64, 15u64].into_iter().enumerate() {
        let save = dir.join(format!("s{index}.sram"));
        fs::write(&save, [index as u8]).unwrap();
        specs.push(json!({"frame": frame, "label": format!("c{index}"), "expect_save": save}));
    }
    let listed = dir.join("checkpoints.json");
    fs::write(&listed, serde_json::to_string(&specs).unwrap()).unwrap();

    let good = json!({
        "frames_consumed": 15,
        "checkpoints": [
            {"label": "c0", "frame": 10, "match": true, "snapshot_sha256": sha256(&[0])},
            {"label": "c1", "frame": 15, "match": true, "snapshot_sha256": sha256(&[1])},
        ]
    });
    assert!(checkpoints_passed(Some(&good), Some(&listed)).unwrap());
    assert!(checkpoints_passed(None, None).unwrap());

    let short = json!({"frames_consumed": 15, "checkpoints": [good["checkpoints"][0]]});
    let wrong_frame = json!({
        "frames_consumed": 15,
        "checkpoints": [
            {"label": "c0", "frame": 11, "match": true, "snapshot_sha256": sha256(&[0])},
            {"label": "c1", "frame": 15, "match": true, "snapshot_sha256": sha256(&[1])},
        ]
    });
    let differs = json!({
        "frames_consumed": 15,
        "checkpoints": [
            {"label": "c0", "frame": 10, "match": true, "snapshot_sha256": sha256(&[0])},
            {"label": "c1", "frame": 15, "match": false, "snapshot_sha256": sha256(&[1])},
        ]
    });
    for bad in [
        None,
        Some(json!({})),
        Some(short),
        Some(wrong_frame),
        Some(differs),
    ] {
        assert!(!checkpoints_passed(bad.as_ref(), Some(&listed)).unwrap());
    }

    let before = checkpoint_save_hashes(Some(&listed)).unwrap();
    let keys: Vec<&str> = before.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["c0", "c1"]);
    assert_eq!(before, checkpoint_save_hashes(Some(&listed)).unwrap());
    fs::write(dir.join("s1.sram"), b"changed").unwrap();
    assert_ne!(before, checkpoint_save_hashes(Some(&listed)).unwrap());
    assert!(checkpoint_save_hashes(None).unwrap().is_empty());
}

#[test]
fn matching_a_chapter_requires_its_reported_hash_and_frame() {
    let root = psiv_testkit::scratch_dir("route-checkpoint-binding");
    let run = write_run(root.path(), DEFAULT_CHAPTERS);
    let loaded = load_chapters(&run, Some("academy")).unwrap();
    let mut native = json!({"checkpoints": [{"label": "00-academy", "match": true,
        "frame": 10, "snapshot_sha256": sha256(b"save-0")}]});
    let matched = |report: &Value| chapter_receipts(&loaded.chapters, Some(report))[0].matched;
    assert!(matched(&native));
    for field in ["frame", "snapshot_sha256"] {
        let mut missing = native.clone();
        missing["checkpoints"][0]
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(!matched(&missing), "{field} missing");
    }
    native["checkpoints"][0]["snapshot_sha256"] = json!(sha256(b"save-1"));
    assert!(!matched(&native));
}

#[test]
fn ambiguous_chapter_labels_and_impossible_boundaries_are_refused() {
    let root = psiv_testkit::scratch_dir("route-chapter-identity");
    let run = write_run(root.path(), DEFAULT_CHAPTERS);
    let report_path = run.join("report.json");
    let pristine = read_json(&report_path);
    // Unselected suffixes still contribute to run length and prefix lookup.
    for field in ["index", "id", "frames"] {
        let mut report = pristine.clone();
        report["chapters"][2][field] = report["chapters"][0][field].clone();
        if field == "frames" {
            report["chapters"][2]["frames"] = json!(0);
            report["frames"] = json!(15);
        }
        fs::write(&report_path, report.to_string()).unwrap();
        assert!(
            load_chapters(&run, Some("academy")).is_err(),
            "accepted invalid {field}"
        );
    }
}
