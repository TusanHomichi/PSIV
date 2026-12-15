//! Direct Rust unit & library-contract tests porting `SaveHash`,
//! `LoadChapters`, `Receipts`, `DriverCheckpoints`, and negative-control
//! runner contracts from `tests/test_verify_native_route.py` (`#887`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use psiv_native_verify::godot::{GodotEnv, VERSION_FILE, resolve};
use psiv_native_verify::route::{
    ProbeCutter, RouteArgs, RouteRunConfig, chapter_receipts, checkpoint_list, fnv1a64,
    load_chapters, run_continue_probes_with_hooks, summary_table, verify_route_replay_with_runner,
};
use psiv_native_verify::run_root::{BuildProfile, LibraryCopy, PackCopy, RunRootRecord};
use psiv_native_verify::sha256;
use psiv_native_verify::tape::evidence::{
    FileIdentity, HostPower, SourceIdentity, TapeReceipt, checkpoint_save_hashes,
    checkpoints_passed, write_receipt,
};
use psiv_native_verify::tape::{TapeArgs, TapeOutcome, TapeRunConfig};
use serde_json::{Value, json};

use crate::{DEFAULT_CHAPTERS, RouteFixture, read_json, write_run};

struct SyntheticReceiptSpec<'a> {
    pass: bool,
    library_sha256: &'a str,
    pack_sha256: &'a str,
    source_before: Option<&'a str>,
    source_after: Option<&'a str>,
    snapshot_sha256: Option<&'a str>,
    native_report: Option<Value>,
}

fn make_synthetic_tape_receipt(args: &TapeArgs, spec: SyntheticReceiptSpec<'_>) -> TapeOutcome {
    let out_dir = &args.out;
    let input_hash = psiv_native_verify::run_root::sha256_file(&args.tape).unwrap();
    let SyntheticReceiptSpec {
        pass,
        library_sha256,
        pack_sha256,
        source_before,
        source_after,
        snapshot_sha256,
        native_report,
    } = spec;
    let mut code = BTreeMap::new();
    code.insert(
        "extension".to_owned(),
        FileIdentity {
            path: "/fake/libpsiv_godot.so".to_owned(),
            sha256: library_sha256.to_owned(),
            device: 1,
            inode: 2,
            size: 16,
            mtime_ns: 0,
            ctime_ns: 0,
        },
    );
    let source_id = SourceIdentity {
        head: "deadbeef".to_owned(),
        dirty_status: Vec::new(),
        diff_sha256: "00".repeat(32),
        repository_entries: BTreeMap::new(),
    };
    let receipt = TapeReceipt {
        command: vec!["godot".to_owned()],
        exit_code: if pass { 0 } else { 1 },
        elapsed_s: 0.1,
        started_at_utc: "2026-01-01T00:00:00.000000+00:00".to_owned(),
        ended_at_utc: "2026-01-01T00:00:00.100000+00:00".to_owned(),
        code_identity_before: code.clone(),
        code_identity_after: code,
        source_identity_before: source_id.clone(),
        source_identity_after: Some(source_id),
        identity_stable: true,
        mapped_extension: None,
        mapped_library_matches_preflight: true,
        pack_manifest_sha256_before: pack_sha256.to_owned(),
        launch_pack_unverified: false,
        tape_sha256_before: input_hash.clone(),
        effective_psiv_env: BTreeMap::new(),
        removed_inherited_psiv_keys: Vec::new(),
        run_root: RunRootRecord {
            root: out_dir.join("run-root"),
            projects: vec![out_dir.join("run-root/godot")],
            profile: BuildProfile::Debug,
            library: out_dir.join("run-root/rust/target/debug/libpsiv_godot.so"),
            library_sha256: library_sha256.to_owned(),
            library_source: PathBuf::from("/fake/libpsiv_godot.so"),
            library_copy: LibraryCopy::Copy,
            pack: Some(out_dir.join("run-root/runtime-pack")),
            pack_target: Some(out_dir.join("run-root/runtime-pack")),
            pack_copy: Some(PackCopy::Copy),
            pack_sha256: Some(pack_sha256.to_owned()),
            created_s: 0.01,
        },
        tape: args.tape.display().to_string(),
        tape_sha256: Some(input_hash),
        source_save: source_before.map(|_| "/fake/slot_1.sram".to_owned()),
        source_sha256_before: source_before.map(str::to_owned),
        source_sha256_after: source_after.map(str::to_owned),
        live_slot_sha256: None,
        expected_save: Some("/fake/slot_1.sram".to_owned()),
        expected_sha256: snapshot_sha256.map(str::to_owned),
        expected_written_save: None,
        expected_written_sha256: None,
        ordinary_save_matches: true,
        ordinary_save_acknowledged: true,
        snapshot_sha256: snapshot_sha256.map(str::to_owned),
        pack: "/fake/pack".to_owned(),
        pack_manifest_sha256: Some(pack_sha256.to_owned()),
        evidence_errors: vec![],
        native_report,
        godot_log: out_dir.join("godot.log").display().to_string(),
        run_log: out_dir.join("godot-run.log").display().to_string(),
        capture: None,
        exit_leaks: Vec::new(),
        checkpoints_file: None,
        checkpoint_saves_sha256: checkpoint_save_hashes(args.checkpoints.as_deref()).unwrap(),
        checkpoint_saves_stable: true,
        checkpoints_passed: pass,
        observations: Vec::new(),
        observations_passed: true,
        host_power: HostPower {
            power_supply: BTreeMap::new(),
            loadavg: None,
            cpu0_bios_limit_khz: None,
            cpu0_scaling_max_freq_khz: None,
            cpu0_cpuinfo_max_freq_khz: None,
        },
        rss_probe_save: None,
        rss_probe_save_sha256_before: None,
        rss_probe_save_sha256_after: None,
        rss: None,
        interrupted: None,
        pass,
    };
    let receipt_path = write_receipt(out_dir, &receipt).expect("write synthetic receipt");
    TapeOutcome {
        receipt,
        receipt_path,
        elapsed_s: 0.1,
    }
}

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

/// Maps `Main::test_a_driver_pass_cannot_hide_a_chapter_that_did_not_match`.
#[test]
fn driver_pass_cannot_hide_a_chapter_that_did_not_match() {
    let fixture = RouteFixture::new("route-driver-pass-neg");
    let loaded = load_chapters(&fixture.run_dir, None).unwrap();
    let out = fixture.checkout.dir.join("out-neg");
    fs::create_dir(&out).unwrap();
    let args = RouteArgs::new(&fixture.run_dir, &out);
    let config = config_for(&fixture);

    // Injected tape runner falsely reports `pass: true` even though checkpoint 2 did not match.
    let outcome = verify_route_replay_with_runner(
        &args,
        &loaded,
        &fixture.run_dir,
        &fixture.run_dir.join("run.tape"),
        &fixture.pack,
        &out,
        &config,
        |tape_args: &TapeArgs, _| {
            let native = json!({
                "result": "pass",
                "checkpoints": [
                    {"label": "00-academy", "frame": 10, "elapsed_ms": 100, "match": true, "snapshot_sha256": sha256(b"save-0")},
                    {"label": "01-holt", "frame": 15, "elapsed_ms": 200, "match": true, "snapshot_sha256": sha256(b"save-1")},
                    {"label": "02-rune-dorin", "frame": 22, "elapsed_ms": 300, "match": false, "snapshot_sha256": "00"},
                ]
            });
            Ok(make_synthetic_tape_receipt(
                tape_args,
                SyntheticReceiptSpec {
                    pass: true,
                    library_sha256: &"1".repeat(64),
                    pack_sha256: &"2".repeat(64),
                    source_before: None,
                    source_after: None,
                    snapshot_sha256: Some("00"),
                    native_report: Some(native),
                },
            ))
        },
    )
    .unwrap();

    assert!(!outcome.summary.pass);
    assert_eq!(outcome.summary.chapters_matched, 2);
    assert_eq!(outcome.summary.chapters_total, 3);
}

/// Maps `ContinueProbes::test_negative_control_probes_that_ran_different_libraries_fail`
/// and `test_negative_control_probes_that_read_different_packs_fail`.
#[test]
fn negative_control_probes_that_ran_different_libraries_or_packs_fail() {
    let fixture = RouteFixture::new("route-probe-drift-neg");
    let loaded = load_chapters(&fixture.run_dir, None).unwrap();
    let config = config_for(&fixture);

    let lib_sha = psiv_native_verify::run_root::sha256_file(&fixture.checkout.library).unwrap();
    let pack_sha = psiv_native_verify::tape::evidence::pack_manifest_sha256(&fixture.pack).unwrap();

    // 1. Different library SHA on probe #2 fails `one_library` and `pass`.
    let out_lib = fixture.checkout.dir.join("out-diff-lib");
    fs::create_dir(&out_lib).unwrap();
    let args_lib = RouteArgs::new(&fixture.run_dir, &out_lib);
    let mut cut_ok = write_probe;
    let mut cutter = ProbeCutter::Hook(&mut cut_ok);
    let mut call_idx = 0usize;
    let outcome_lib = run_continue_probes_with_hooks(
        &loaded,
        &out_lib,
        &mut cutter,
        &fixture.pack,
        &args_lib,
        &config,
        |tape_args, _| {
            let slot =
                psiv_native_verify::run_root::sha256_file(tape_args.from_save.as_deref().unwrap())
                    .unwrap();
            let used_lib = if call_idx == 1 {
                "6".repeat(64)
            } else {
                lib_sha.clone()
            };
            call_idx += 1;
            Ok(make_synthetic_tape_receipt(
                tape_args,
                SyntheticReceiptSpec {
                    pass: true,
                    library_sha256: &used_lib,
                    pack_sha256: &pack_sha,
                    source_before: Some(&slot),
                    source_after: Some(&slot),
                    snapshot_sha256: Some(&slot),
                    native_report: Some(json!({"result": "pass"})),
                },
            ))
        },
    )
    .unwrap();
    assert!(
        outcome_lib
            .summary
            .chapters
            .iter()
            .all(|chapter| chapter.passed())
    );
    assert!(!outcome_lib.summary.one_library);
    assert!(outcome_lib.summary.one_pack);
    assert!(!outcome_lib.summary.pass);
    let summary_json = read_json(&out_lib.join("continue-summary.json"));
    assert_eq!(summary_json["one_library"], json!(false));
    assert_eq!(summary_json["pass"], json!(false));

    // 2. Different pack SHA on probe #2 fails `one_pack` and `pass`.
    let out_pack = fixture.checkout.dir.join("out-diff-pack");
    fs::create_dir(&out_pack).unwrap();
    let args_pack = RouteArgs::new(&fixture.run_dir, &out_pack);
    let mut cut_ok2 = write_probe;
    let mut cutter2 = ProbeCutter::Hook(&mut cut_ok2);
    let mut call_idx2 = 0usize;
    let outcome_pack = run_continue_probes_with_hooks(
        &loaded,
        &out_pack,
        &mut cutter2,
        &fixture.pack,
        &args_pack,
        &config,
        |tape_args, _| {
            let slot =
                psiv_native_verify::run_root::sha256_file(tape_args.from_save.as_deref().unwrap())
                    .unwrap();
            let used_pack = if call_idx2 == 1 {
                "8".repeat(64)
            } else {
                pack_sha.clone()
            };
            call_idx2 += 1;
            Ok(make_synthetic_tape_receipt(
                tape_args,
                SyntheticReceiptSpec {
                    pass: true,
                    library_sha256: &lib_sha,
                    pack_sha256: &used_pack,
                    source_before: Some(&slot),
                    source_after: Some(&slot),
                    snapshot_sha256: Some(&slot),
                    native_report: Some(json!({"result": "pass"})),
                },
            ))
        },
    )
    .unwrap();
    assert!(
        outcome_pack
            .summary
            .chapters
            .iter()
            .all(|chapter| chapter.passed())
    );
    assert!(outcome_pack.summary.one_library);
    assert!(!outcome_pack.summary.one_pack);
    assert!(!outcome_pack.summary.pass);
    let summary_json = read_json(&out_pack.join("continue-summary.json"));
    assert_eq!(summary_json["one_pack"], json!(false));
    assert_eq!(summary_json["pass"], json!(false));
}

fn write_probe(save: &Path, tape: &Path) -> Result<(), String> {
    let hash = fnv1a64(&fs::read(save).unwrap());
    fs::write(
        tape,
        format!("psiv-tape 1\nstart save {hash:016x}\nframes 0\npads\n"),
    )
    .map_err(|e| e.to_string())
}

fn config_for(fixture: &RouteFixture) -> RouteRunConfig {
    let env = GodotEnv::from_map(BTreeMap::from([(
        "PSIV_GODOT".to_owned(),
        fixture.godot_bin.display().to_string(),
    )]));
    let godot = resolve(&env, &fixture.checkout.source.join(VERSION_FILE)).unwrap();
    RouteRunConfig::new(TapeRunConfig::new(
        &fixture.checkout.source,
        &fixture.godot_bin,
        godot,
    ))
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

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mutation {
    None,
    LostTape,
    ReplacedTape,
    ReplacedReport,
    ReplacedSave,
    ForeignReceipt,
    ForeignPack,
    Refused,
    Cancelled,
}

fn replay_with_mutation(mutation: Mutation) -> Value {
    let fx = RouteFixture::new("route-check-provenance");
    let config = config_for(&fx);
    let loaded = load_chapters(&fx.run_dir, None).unwrap();
    let out = fx.checkout.dir.join("provenance");
    fs::create_dir(&out).unwrap();
    let args = RouteArgs::new(&fx.run_dir, &out);
    let tape = fx.run_dir.join("run.tape");
    let outcome = verify_route_replay_with_runner(
        &args, &loaded, &fx.run_dir, &tape, &fx.pack, &out, &config,
        |input, _| {
            let checkpoints = loaded.chapters.iter().map(|chapter| {
                let snapshot = psiv_native_verify::run_root::sha256_file(&chapter.save).unwrap();
                json!({"label": chapter.label(), "match": true, "frame": chapter.end_frame, "snapshot_sha256": snapshot})
            }).collect::<Vec<_>>();
            let mut result = make_synthetic_tape_receipt(input, SyntheticReceiptSpec {
                pass: true,
                library_sha256: &"1".repeat(64),
                pack_sha256: &"2".repeat(64),
                source_before: None,
                source_after: None,
                snapshot_sha256: Some(&sha256(b"save-2")),
                native_report: Some(json!({"result":"pass", "frames_consumed":22, "checkpoints":checkpoints})),
            });
            match mutation {
                Mutation::None => (),
                Mutation::Refused => return Err(psiv_native_verify::tape::TapeError::Validation("no fresh output".into())),
                Mutation::LostTape | Mutation::Cancelled => fs::remove_file(&tape).unwrap(),
                Mutation::ReplacedTape => fs::write(&tape, b"different tape").unwrap(),
                Mutation::ReplacedReport => fs::write(fx.run_dir.join("report.json"), b"{}").unwrap(),
                Mutation::ReplacedSave => fs::write(&loaded.chapters[0].save, b"other").unwrap(),
                Mutation::ForeignPack => result.receipt.run_root.pack_sha256 = Some(sha256(b"foreign launch")),
                Mutation::ForeignReceipt => {
                    let foreign = sha256(b"another tape");
                    result.receipt.tape_sha256_before = foreign.clone();
                    result.receipt.tape_sha256 = Some(foreign);
                }
            }
            if mutation == Mutation::Cancelled {
                return Err(psiv_native_verify::tape::TapeError::Interrupted("cancelled".into()));
            }
            Ok(result)
        }
    ).unwrap();
    let summary = read_json(&out.join("summary.json"));
    assert_eq!(summary["pass"], outcome.summary.pass);
    summary
}

#[test]
fn route_receipt_cannot_certify_deleted_changed_or_foreign_inputs() {
    assert_eq!(replay_with_mutation(Mutation::None)["pass"], true);
    for mutation in [
        Mutation::LostTape,
        Mutation::ReplacedTape,
        Mutation::ForeignReceipt,
        Mutation::ForeignPack,
        Mutation::ReplacedReport,
        Mutation::ReplacedSave,
    ] {
        let summary = replay_with_mutation(mutation);
        assert_eq!(summary["pass"], false, "accepted {mutation:?}");
        assert_eq!(summary["identity_stable"], false);
        if mutation == Mutation::LostTape {
            assert!(summary["tape_sha256"].is_null());
        }
    }
}

#[test]
fn interrupted_route_has_no_invented_postflight_tape_digest() {
    let summary = replay_with_mutation(Mutation::Cancelled);
    assert_eq!(summary["pass"], false);
    assert_eq!(summary["interrupted"], "cancelled");
    assert!(summary["tape_sha256"].is_null());
    assert_eq!(summary["identity_stable"], false);
}

#[test]
fn cancellation_at_the_cutter_boundary_stops_before_reading_the_probe() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let fx = RouteFixture::new("route-probe-stop");
    let mut config = config_for(&fx);
    let cancel = Arc::new(AtomicBool::new(false));
    config.tape.cancel = Some(cancel.clone());
    let loaded = load_chapters(&fx.run_dir, Some("academy")).unwrap();
    let out = fx.checkout.dir.join("interrupted");
    fs::create_dir(&out).unwrap();
    let args = RouteArgs::new(&fx.run_dir, &out);
    let mut cut = |save: &Path, tape: &Path| {
        write_probe(save, tape)?;
        cancel.store(true, Ordering::Release);
        Ok(())
    };
    let result = run_continue_probes_with_hooks(
        &loaded,
        &out,
        &mut ProbeCutter::Hook(&mut cut),
        &fx.pack,
        &args,
        &config,
        |_, _| panic!("started a replay after the cutter observed cancellation"),
    )
    .unwrap();
    let summary = read_json(&result.summary_path);
    assert_eq!(summary["pass"], false);
    assert_eq!(summary["interrupted"], "interrupted");
    assert_eq!(summary["chapters"][0]["error"], "interrupted");
}

#[test]
fn continue_rejects_nonempty_tapes_and_sources_substituted_after_preflight() {
    let fx = RouteFixture::new("route-probe-source");
    let config = config_for(&fx);
    let loaded = load_chapters(&fx.run_dir, Some("academy")).unwrap();
    for variant in ["pad", "substitution"] {
        let out = fx.checkout.dir.join(variant);
        fs::create_dir(&out).unwrap();
        let args = RouteArgs::new(&fx.run_dir, &out);
        let mut cut = |save: &Path, tape: &Path| {
            if variant == "pad" {
                let hash = fnv1a64(&fs::read(save).unwrap());
                fs::write(
                    tape,
                    format!("psiv-tape 1\nstart save {hash:016x}\nframes 1\npads\n00 1\n"),
                )
                .unwrap();
                Ok(())
            } else {
                fs::write(save, b"wrong source").unwrap();
                write_probe(save, tape)
            }
        };
        let outcome = run_continue_probes_with_hooks(
            &loaded,
            &out,
            &mut ProbeCutter::Hook(&mut cut),
            &fx.pack,
            &args,
            &config,
            |_, _| panic!("started a replay for {variant}"),
        )
        .unwrap();
        assert!(!outcome.summary.pass);
        assert!(outcome.summary.chapters[0].is_error());
    }
}

#[test]
fn route_refusals_persist_in_the_summary_without_an_invented_receipt() {
    let summary = replay_with_mutation(Mutation::Refused);
    assert_eq!(summary["pass"], false);
    assert_eq!(summary["error"], "no fresh output");
    assert!(summary["native_receipt"].is_null());
}

#[test]
fn probe_verifies_the_pack_and_library_in_the_inner_run_root_and_keeps_startup_errors() {
    let fx = RouteFixture::new("route-probe-inner-manifest");
    let config = config_for(&fx);
    let loaded = load_chapters(&fx.run_dir, Some("academy")).unwrap();
    let library = psiv_native_verify::run_root::sha256_file(&fx.checkout.library).unwrap();
    let pack = psiv_native_verify::tape::evidence::pack_manifest_sha256(&fx.pack).unwrap();
    let slot = sha256(b"save-0");
    for variant in ["clean", "swapped", "swapped-lib", "refused", "interrupted"] {
        let out = fx.checkout.dir.join(variant);
        fs::create_dir(&out).unwrap();
        let args = RouteArgs::new(&fx.run_dir, &out);
        let mut cut = write_probe;
        let result = run_continue_probes_with_hooks(
            &loaded,
            &out,
            &mut ProbeCutter::Hook(&mut cut),
            &fx.pack,
            &args,
            &config,
            |input, _| {
                if variant == "interrupted" {
                    return Err(psiv_native_verify::tape::TapeError::Interrupted(
                        "cancelled before launch".into(),
                    ));
                }
                if variant == "refused" {
                    return Err(psiv_native_verify::tape::TapeError::Validation(
                        "output directory already exists".into(),
                    ));
                }
                let mut probe = make_synthetic_tape_receipt(
                    input,
                    SyntheticReceiptSpec {
                        pass: true,
                        library_sha256: &library,
                        pack_sha256: &pack,
                        source_before: Some(&slot),
                        source_after: Some(&slot),
                        snapshot_sha256: Some(&slot),
                        native_report: Some(json!({"result":"pass"})),
                    },
                );
                if variant == "swapped" {
                    probe.receipt.run_root.pack_sha256 = Some(sha256(b"other launch manifest"));
                } else if variant == "swapped-lib" {
                    for identity in [
                        &mut probe.receipt.code_identity_before,
                        &mut probe.receipt.code_identity_after,
                    ] {
                        identity.get_mut("extension").unwrap().sha256 = sha256(b"replacement");
                    }
                }
                Ok(probe)
            },
        )
        .unwrap();
        let summary = read_json(&result.summary_path);
        assert_eq!(summary["pass"], variant == "clean", "{variant}");
        let row = &summary["chapters"][0];
        if variant == "interrupted" {
            assert_eq!(summary["interrupted"], "cancelled before launch");
            assert_eq!(row["error"], "cancelled before launch");
            assert!(row.get("receipt").is_none());
        } else if variant == "refused" {
            assert_eq!(row["error"], "output directory already exists");
            assert!(row.get("receipt").is_none());
        } else {
            assert_eq!(summary["one_pack"], variant != "swapped");
            assert_eq!(summary["one_library"], variant != "swapped-lib");
            assert_eq!(row["pass"], variant == "clean");
        }
    }
}

#[test]
fn godot_library_boundaries_require_the_requested_backend_before_writing() {
    use psiv_native_verify::route::continue_probe_with_hooks;
    use psiv_native_verify::tape::TapeBackend;
    let fx = RouteFixture::new("route-backend-refusal");
    let config = config_for(&fx);
    let loaded = load_chapters(&fx.run_dir, None).unwrap();
    let out = fx.checkout.dir.join("refused");
    fs::create_dir(&out).unwrap();
    let mut args = RouteArgs::new(&fx.run_dir, &out);
    args.backend = TapeBackend::Bevy {
        host: out.join("unused"),
    };
    let assert_refused = |error: psiv_native_verify::route::RouteError| {
        assert!(error.to_string().contains("Godot backend"), "{error}");
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    };
    args.continue_probes = true;
    let mut cut = write_probe;
    let mut cutter = ProbeCutter::Hook(&mut cut);
    assert_refused(
        run_continue_probes_with_hooks(
            &loaded,
            &out,
            &mut cutter,
            &fx.pack,
            &args,
            &config,
            |_, _| panic!("the Godot runner was called for a Bevy probe"),
        )
        .unwrap_err(),
    );
    assert_refused(
        continue_probe_with_hooks(
            &loaded.chapters[0],
            &out.join("probe"),
            &mut cutter,
            &fx.pack,
            args.timeout,
            &fx.checkout.library,
            &args,
            &config,
            &mut |_, _| panic!("the single Godot probe was called for Bevy"),
        )
        .unwrap_err(),
    );
    args.continue_probes = false;
    assert_refused(
        verify_route_replay_with_runner(
            &args,
            &loaded,
            &fx.run_dir,
            &fx.run_dir.join("run.tape"),
            &fx.pack,
            &out,
            &config,
            |_, _| panic!("the Godot runner was called for a Bevy replay"),
        )
        .unwrap_err(),
    );
}
