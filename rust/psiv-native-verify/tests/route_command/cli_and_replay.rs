//! CLI help/errors, preflight refusals, real heavy-lock admission, forged
//! internal lock controls, relative overrides, hostile environment handling,
//! provenance, continuous route replay, prefix replay, observations, exit
//! leaks, ordinary written save, RSS bound, and `--drop-pad-at` tests (`#887`).

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use psiv_native_verify::route::fnv1a64;
use psiv_native_verify::run_root::sha256_file;
use psiv_native_verify::sha256;
use serde_json::json;

use crate::run_root_common::sorted_names;
use crate::signal_helpers::assert_lock_released;
use crate::{BIN, RouteFixture, read_json, write_executable, write_run};

pub(super) const CHAPTER_TABLE: &str = "summary.md";

#[test]
fn cli_errors_and_invalid_option_combinations_exit_2_without_replaying() {
    let fixture = RouteFixture::new("route-cli-errors");

    // Pure parse errors -> exit 2.
    let bad_arg_lists: &[&[&str]] = &[
        &["--out", "o"],                                      // missing --run-dir
        &["--run-dir", "r"],                                  // missing --out
        &["--run-dir", "r", "--out", "o", "--unknown-flag"],  // unknown option
        &["--run-dir", "r", "--out", "o", "extra-pos"],       // unexpected positional
        &["--run-dir", "r", "--run-dir", "r2", "--out", "o"], // duplicate option
        &["--run-dir", "r", "--out", "o", "--timeout", "abc"],
        &["--run-dir", "r", "--out", "o", "--timeout", "0"],
        &["--run-dir", "r", "--out", "o", "--rss-bound-mb", "NaN"],
        &["--run-dir", "r", "--out", "o", "--rss-every", "0"],
        &["--run-dir", "r", "--out", "o", "--continue-probes=1"],
    ];
    for bad in bad_arg_lists {
        let out = Command::new(BIN)
            .arg("route")
            .args(*bad)
            .output()
            .expect("run bad cli");
        assert_eq!(
            out.status.code(),
            Some(2),
            "args={bad:?} stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // --observations with --continue-probes -> exit 2.
    let obs = fixture.checkout.dir.join("obs.json");
    fs::write(&obs, r#"[{"frame": 2, "label": "mid-run"}]"#).unwrap();
    let (res, out_dir) = fixture.run_route(
        "out-obs-continue",
        &["--continue-probes", "--observations", obs.to_str().unwrap()],
        &[],
    );
    assert_eq!(res.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&res.stderr)
            .contains("--observations addresses the continuous replay, not --continue-probes")
    );
    assert!(!out_dir.exists());
    assert!(!fixture.gate_log.exists());

    // Maps `Main::test_an_rss_bound_without_a_warmup_sample_is_refused_before_replaying`.
    let bad_rss_cases: &[(&str, &[&str], &str)] = &[
        (
            "out-rss-no-warmup",
            &["--rss-every", "5000", "--rss-bound-mb", "16"],
            "--rss-bound-mb needs --rss-every and --rss-warmup-frames",
        ),
        (
            "out-rss-small-warmup",
            &[
                "--rss-every",
                "5000",
                "--rss-warmup-frames",
                "100",
                "--rss-bound-mb",
                "16",
            ],
            "--rss-bound-mb needs --rss-every and --rss-warmup-frames",
        ),
        (
            "out-rss-coarse",
            &[
                "--rss-every",
                "25000",
                "--rss-warmup-frames",
                "25000",
                "--rss-bound-mb",
                "16",
            ],
            "--rss-every:",
        ),
    ];
    for (name, extra, needle) in bad_rss_cases {
        let (res, out_dir) = fixture.run_route(name, extra, &[]);
        assert_eq!(
            res.status.code(),
            Some(2),
            "case={name} stderr={}",
            String::from_utf8_lossy(&res.stderr)
        );
        assert!(
            String::from_utf8_lossy(&res.stderr).contains(needle),
            "case={name} stderr={}",
            String::from_utf8_lossy(&res.stderr)
        );
        assert!(!out_dir.exists());
    }
    assert!(!fixture.gate_log.exists());

    // Existing --out directory is refused before touching the heavy lock.
    let existing = fixture.checkout.dir.join("out-exists");
    fs::create_dir(&existing).unwrap();
    let (res, _) = fixture.run_route("out-exists", &[], &[]);
    assert_eq!(res.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&res.stderr).contains("already exists"));
    assert!(!fixture.gate_log.exists());

    // --internal-held-route without PSIV_HEAVY_LOCK_HELD refuses (exit 2).
    let unheld_out = fixture.checkout.dir.join("out-unheld");
    let refused = fixture
        .base_command()
        .args([
            "--internal-held-route",
            "--run-dir",
            fixture.run_dir.to_str().unwrap(),
            "--pack",
            fixture.pack.to_str().unwrap(),
            "--out",
            unheld_out.to_str().unwrap(),
        ])
        .output()
        .expect("run unheld internal route");
    assert_eq!(refused.status.code(), Some(2));
    assert!(!unheld_out.exists());
}

/// Maps `Main::test_a_stale_run_directory_is_refused_before_anything_is_replayed`
/// plus missing `run.tape` refusal.
#[test]
fn stale_run_dir_and_missing_tape_refused_before_replaying() {
    let fixture = RouteFixture::new("route-stale-refuse");
    fs::write(fixture.run_dir.join("00-academy/slot_1.sram"), b"edited").unwrap();
    let (res, out) = fixture.run_route("out-stale", &[], &[]);
    assert_eq!(res.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&res.stdout).contains("REFUSED"));
    assert!(!out.exists());
    assert!(!fixture.gate_log.exists());

    // Restore valid save, then remove run.tape.
    fs::write(fixture.run_dir.join("00-academy/slot_1.sram"), b"save-0").unwrap();
    fs::remove_file(fixture.run_dir.join("run.tape")).unwrap();
    let (res, out) = fixture.run_route("out-missing-tape", &[], &[]);
    assert_eq!(res.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&res.stdout).contains("REFUSED"));
    assert!(String::from_utf8_lossy(&res.stdout).contains("run.tape is missing"));
    assert!(!out.exists());
    assert!(!fixture.gate_log.exists());
}

/// Maps `Main::test_every_chapter_matching_passes_and_writes_a_receipt_per_chapter`
/// and `TakesItsGodotSlot::test_the_run_holds_a_godot_slot_of_the_heavy_lock`.
#[test]
fn every_chapter_matching_passes_holds_godot_slot_and_writes_full_provenance() {
    let fixture = RouteFixture::new("route-full-pass");
    let env_dump = fixture.checkout.dir.join("env-dump.json");
    let (res, out) = fixture.run_route(
        "out-full",
        &[],
        &[
            ("FAKE_ENV_DUMP", env_dump.display().to_string()),
            ("PSIV_AUTOSTART", "must-be-stripped".to_owned()),
            ("PSIV_RETAIL_PACE", "1".to_owned()),
        ],
    );
    let stdout = String::from_utf8_lossy(&res.stdout);
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert_eq!(
        res.status.code(),
        Some(0),
        "stdout={stdout}\nstderr={stderr}"
    );
    assert!(
        stdout.contains("native route: PASS; 3/3 chapters match;"),
        "stdout={stdout}"
    );

    // Held exactly one godot slot via psiv-gate lock run (no inner nested lock run).
    let gate_log = fs::read_to_string(&fixture.gate_log).expect("read gate log");
    let lock_run_lines: Vec<&str> = gate_log
        .lines()
        .filter(|line| line.starts_with("lock run "))
        .collect();
    assert_eq!(
        lock_run_lines.len(),
        1,
        "expected one outer lock handoff: {gate_log}"
    );
    assert!(
        lock_run_lines[0].contains("lock run --class godot --slots 1 --"),
        "gate_log={gate_log}"
    );
    assert_lock_released(&fixture.lock_file);

    let summary = read_json(&out.join("summary.json"));
    assert_eq!(summary["version"], json!(1));
    assert_eq!(summary["pass"], json!(true));
    assert_eq!(summary["chapters_matched"], json!(3));
    assert_eq!(summary["chapters_total"], json!(3));
    assert_eq!(summary["frames"], json!(22));
    assert_eq!(summary["scope"], json!("full route"));
    assert_eq!(summary["run_digest"], json!("d"));
    assert_eq!(summary["identity_stable"], json!(true));
    assert_eq!(summary["mapped_library_matches_preflight"], json!(true));
    assert_eq!(
        summary["extension_sha256"],
        json!(sha256_file(&fixture.checkout.library).unwrap())
    );
    assert_eq!(
        summary["pack_manifest_sha256"],
        json!(psiv_native_verify::tape::evidence::pack_manifest_sha256(&fixture.pack).unwrap())
    );
    assert_eq!(
        summary["tape_sha256"],
        json!(sha256_file(&fixture.run_dir.join("run.tape")).unwrap())
    );
    assert!(
        summary["source_head"]
            .as_str()
            .is_some_and(|s| s.len() == 40)
    );
    assert!(summary["host_power"].is_object());
    assert_eq!(summary["final_pad_save_matches"], json!(null));
    assert_eq!(
        summary["chapters"],
        json!(["00-academy", "01-holt", "02-rune-dorin"])
    );

    assert_eq!(
        sorted_names(&out.join("chapters")),
        vec!["00-academy.json", "01-holt.json", "02-rune-dorin.json"]
    );
    // Each chapter receipt records the digest of its own expected save.
    for (file, bytes) in [
        ("00-academy.json", b"save-0".as_slice()),
        ("01-holt.json", b"save-1".as_slice()),
        ("02-rune-dorin.json", b"save-2".as_slice()),
    ] {
        let ch = read_json(&out.join("chapters").join(file));
        assert_eq!(ch["reached"], json!(true), "{file}");
        assert_eq!(ch["match"], json!(true), "{file}");
        assert_eq!(ch["snapshot_sha256"], json!(sha256(bytes)), "{file}");
    }

    assert_eq!(
        sorted_names(&out.join("native-tape/run-root")),
        vec!["run-root.json"]
    );
    assert!(out.join("checkpoints.json").is_file());
    assert!(out.join(CHAPTER_TABLE).is_file());

    // Tape driver evidence fields match current tape/TapeFeed contract.
    let receipt = read_json(&out.join("native-tape/receipt.json"));
    assert_eq!(receipt["pass"], json!(true));
    assert_eq!(receipt["checkpoints_passed"], json!(true));
    assert_eq!(receipt["checkpoint_saves_stable"], json!(true));
    assert!(receipt.get("evidence_errors").is_none());
    let native = &receipt["native_report"];
    assert_eq!(native["start_kind"], json!("new-game"));
    assert_eq!(native["source_fnv_hex"], json!(""));
    assert_eq!(native["frames_declared"], json!("22"));
    assert_eq!(native["frames_consumed"], json!(22));
    assert_eq!(native["post_stop_session_frames"], json!(22));
    assert_eq!(native["snapshot_bytes"], json!(b"save-2".len()));
    assert_eq!(native["endpoint"], json!({ "map": 19, "cell": [12, 34] }));

    // Inherited PSIV_* keys were stripped before Godot and recorded.
    let removed: Vec<&str> = receipt["removed_inherited_psiv_keys"]
        .as_array()
        .expect("removed_inherited_psiv_keys")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(removed.contains(&"PSIV_AUTOSTART"));
    assert!(removed.contains(&"PSIV_RETAIL_PACE"));
    assert!(removed.contains(&"PSIV_HEAVY_LOCK_HELD"));

    // Full route does not pass --stop-at (PSIV_TAPE_STOP_AT is empty) and does pass --checkpoints.
    let dumped = read_json(&env_dump);
    assert_eq!(dumped["env"]["PSIV_TAPE_STOP_AT"], json!(""));
    assert!(
        dumped["env"]["PSIV_TAPE_CHECKPOINTS"]
            .as_str()
            .unwrap()
            .ends_with("checkpoints.json")
    );
    let child_env = dumped["env"].as_object().expect("child env");
    assert!(!child_env.contains_key("PSIV_AUTOSTART"));
    assert!(!child_env.contains_key("PSIV_RETAIL_PACE"));
    assert!(!child_env.contains_key("PSIV_HEAVY_LOCK_HELD"));
    assert_eq!(child_env.get("LIBGL_ALWAYS_SOFTWARE"), Some(&json!("1")));
}

/// Maps `Main::test_frame_addressed_observations_reach_the_tape_driver`.
#[test]
fn frame_addressed_observations_reach_tape_driver_and_enable_xvfb() {
    let fixture = RouteFixture::new("route-observations");
    let observations = fixture.checkout.dir.join("observations.json");
    fs::write(
        &observations,
        r#"[{"frame": 2, "label": "mid-run", "capture": true}]"#,
    )
    .unwrap();
    let (res, out) = fixture.run_route(
        "out-obs",
        &["--observations", observations.to_str().unwrap()],
        &[],
    );
    assert_eq!(
        res.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&res.stdout),
        String::from_utf8_lossy(&res.stderr)
    );
    let summary = read_json(&out.join("summary.json"));
    assert_eq!(summary["pass"], json!(true));
    let receipt = read_json(&out.join("native-tape/receipt.json"));
    assert_eq!(receipt["observations_passed"], json!(true));
    let obs_result = &receipt["native_report"]["observations"][0];
    assert_eq!(obs_result["state"], json!({ "map": 19, "cell": [12, 34] }));
    let capture_path = out.join("native-tape/observations/mid-run.png");
    let capture_bytes = fs::read(&capture_path).expect("read observation capture PNG");
    let image = psiv_compare::read_rgb(&capture_bytes).expect("decode valid observation PNG");
    assert_eq!((image.width, image.height), (1280, 800));
    assert_eq!(
        obs_result["capture_file_sha256"],
        json!(sha256(&capture_bytes))
    );
    assert!(
        fs::read_to_string(&fixture.xvfb_log)
            .expect("capture observation must invoke xvfb-run")
            .contains("--display-driver x11")
    );
    assert_lock_released(&fixture.lock_file);
}

/// Maps `Main::test_one_chapter_differing_fails_the_whole_route`.
#[test]
fn one_chapter_differing_fails_whole_route() {
    let fixture = RouteFixture::new("route-one-differs");
    let (res, out) = fixture.run_route(
        "out-diff",
        &[],
        &[
            ("FAKE_CHECKPOINT_MATCHES", "1,0".to_owned()),
            ("FAKE_EXIT_CODE", "1".to_owned()),
        ],
    );
    assert_eq!(res.status.code(), Some(1));
    assert_lock_released(&fixture.lock_file);
    let summary = read_json(&out.join("summary.json"));
    assert_eq!(summary["pass"], json!(false));
    assert_eq!(summary["chapters_matched"], json!(1));
    let md = fs::read_to_string(out.join(CHAPTER_TABLE)).unwrap();
    assert!(
        md.contains("DIFFERS at frame 15 (first byte 44)"),
        "md={md}"
    );
    assert!(md.contains("not reached"), "md={md}");
    let ch0 = read_json(&out.join("chapters/00-academy.json"));
    assert_eq!(ch0["reached"], json!(true));
    assert_eq!(ch0["match"], json!(true));
    assert_eq!(ch0["snapshot_sha256"], json!(sha256(b"save-0")));
    let ch1 = read_json(&out.join("chapters/01-holt.json"));
    assert_eq!(ch1["reached"], json!(true));
    assert_eq!(ch1["match"], json!(false));
    assert_eq!(ch1["first_differing_byte"], json!(44));
    let ch2 = read_json(&out.join("chapters/02-rune-dorin.json"));
    assert_eq!(ch2["reached"], json!(false));
    assert_eq!(ch2["match"], json!(false));
}

/// Maps `Main::test_a_driver_pass_cannot_hide_a_chapter_that_did_not_match`
/// end-to-end through the CLI when the Godot driver exits 0 and reports
/// `result: "pass"` with a matching final snapshot despite a mismatching
/// chapter checkpoint.
#[test]
fn driver_claimed_pass_cannot_hide_mismatching_chapter_on_cli() {
    let fixture = RouteFixture::new("route-driver-claimed-pass");
    let (res, out) = fixture.run_route(
        "out-claimed-pass",
        &[],
        &[
            ("FAKE_CHECKPOINT_MATCHES", "1,1,0".to_owned()),
            ("FAKE_REPORT_RESULT", "pass".to_owned()),
            ("FAKE_EXIT_CODE", "0".to_owned()),
        ],
    );
    let stdout = String::from_utf8_lossy(&res.stdout);
    let stderr = String::from_utf8_lossy(&res.stderr);
    assert_eq!(
        res.status.code(),
        Some(1),
        "stdout={stdout}\nstderr={stderr}"
    );
    assert!(
        stdout.contains("native route: FAIL; 2/3 chapters match;"),
        "stdout={stdout}"
    );
    assert_lock_released(&fixture.lock_file);

    let receipt = read_json(&out.join("native-tape/receipt.json"));
    assert_eq!(receipt["exit_code"], json!(0));
    assert_eq!(receipt["native_report"]["result"], json!("pass"));
    assert_eq!(receipt["snapshot_sha256"], json!(sha256(b"save-2")));
    assert_eq!(receipt["checkpoints_passed"], json!(false));
    assert_eq!(receipt["pass"], json!(false));

    let summary = read_json(&out.join("summary.json"));
    assert_eq!(summary["pass"], json!(false));
    assert_eq!(summary["chapters_matched"], json!(2));
    assert_eq!(summary["chapters_total"], json!(3));

    let md = fs::read_to_string(out.join(CHAPTER_TABLE)).unwrap();
    assert!(
        md.contains("DIFFERS at frame 22 (first byte 44)"),
        "md={md}"
    );
    let ch0 = read_json(&out.join("chapters/00-academy.json"));
    assert_eq!(ch0["reached"], json!(true));
    assert_eq!(ch0["match"], json!(true));
    let ch1 = read_json(&out.join("chapters/01-holt.json"));
    assert_eq!(ch1["reached"], json!(true));
    assert_eq!(ch1["match"], json!(true));
    let ch2 = read_json(&out.join("chapters/02-rune-dorin.json"));
    assert_eq!(ch2["reached"], json!(true));
    assert_eq!(ch2["match"], json!(false));
    assert_eq!(ch2["first_differing_byte"], json!(44));
}

/// Maps `Main::test_a_prefix_replays_only_its_frames_and_says_so` plus
/// ordinary written save (`route/slot_1.sram`) full-run vs prefix behavior.
#[test]
fn prefix_replays_only_its_frames_and_full_run_verifies_written_pad_save() {
    let fixture = RouteFixture::new("route-prefix-and-written");
    // Write final pad save under run_dir/route/slot_1.sram.
    fs::create_dir_all(fixture.run_dir.join("route")).unwrap();
    fs::write(
        fixture.run_dir.join("route/slot_1.sram"),
        b"final-camp-save",
    )
    .unwrap();

    // 1. Prefix run ignores route/slot_1.sram and sets --stop-at 15.
    let env_prefix = fixture.checkout.dir.join("env-prefix.json");
    let (res, out_prefix) = fixture.run_route(
        "out-prefix",
        &["--until-chapter", "holt"],
        &[("FAKE_ENV_DUMP", env_prefix.display().to_string())],
    );
    assert_eq!(
        res.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&res.stdout),
        String::from_utf8_lossy(&res.stderr)
    );
    let summary = read_json(&out_prefix.join("summary.json"));
    assert_eq!(summary["scope"], json!("prefix through holt"));
    assert_eq!(summary["frames"], json!(15));
    assert_eq!(summary["final_pad_save_matches"], json!(null));
    let prefix_receipt = read_json(&out_prefix.join("native-tape/receipt.json"));
    assert_eq!(prefix_receipt["pass"], json!(true));
    assert_eq!(
        prefix_receipt["native_report"]["frames_declared"],
        json!("22")
    );
    assert_eq!(prefix_receipt["native_report"]["frames_limit"], json!(15));
    assert_eq!(
        prefix_receipt["native_report"]["frames_consumed"],
        json!(15)
    );
    assert_eq!(
        prefix_receipt["native_report"]["post_stop_session_frames"],
        json!(15)
    );
    assert_eq!(
        prefix_receipt["native_report"]["snapshot_bytes"],
        json!(b"save-1".len())
    );
    let dumped = read_json(&env_prefix);
    assert_eq!(dumped["env"]["PSIV_TAPE_STOP_AT"], json!("15"));
    assert_eq!(dumped["env"]["PSIV_TAPE_REQUIRE_SAVE_SLOT"], json!(""));

    // 2. Full run enforces route/slot_1.sram ordinary camp SAVE match & ack.
    let (res_full, out_full) = fixture.run_route(
        "out-full-written",
        &[],
        &[
            ("FAKE_WRITE_LIVE_SLOT", "final-camp-save".to_owned()),
            ("FAKE_CAMP_SAVE_ACKS", "[3, 0, 0]".to_owned()),
        ],
    );
    assert_eq!(
        res_full.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&res_full.stdout),
        String::from_utf8_lossy(&res_full.stderr)
    );
    let full_summary = read_json(&out_full.join("summary.json"));
    assert_eq!(full_summary["pass"], json!(true));
    assert_eq!(full_summary["ordinary_save_acknowledged"], json!(true));
    assert_eq!(full_summary["camp_save_acks"], json!([3, 0, 0]));
    assert_eq!(full_summary["final_pad_save_matches"], json!(true));

    // 3. Negative control: mismatched written save fails full route.
    let (res_bad, out_bad) = fixture.run_route(
        "out-bad-written",
        &[],
        &[
            ("FAKE_WRITE_LIVE_SLOT", "wrong-save".to_owned()),
            ("FAKE_CAMP_SAVE_ACKS", "[3, 0, 0]".to_owned()),
        ],
    );
    assert_eq!(res_bad.status.code(), Some(1));
    let bad_summary = read_json(&out_bad.join("summary.json"));
    assert_eq!(bad_summary["pass"], json!(false));
    assert_eq!(bad_summary["final_pad_save_matches"], json!(false));
    assert_lock_released(&fixture.lock_file);
}

/// Maps `Main::test_the_rss_bound_reaches_the_tape_driver` plus `--drop-pad-at`
/// and standalone `--rss-every` cadence sampling with real `/proc/self/status`
/// RSS readings.
#[test]
fn rss_bound_and_drop_pad_at_reach_tape_driver() {
    let fixture = RouteFixture::new("route-rss-and-drop");
    let rss_run = write_run(
        &fixture.checkout.dir.join("rss-run"),
        &[
            ("academy", b"save-0", 20_000),
            ("holt", b"save-1", 15_000),
            ("rune-dorin", b"save-2", 15_000),
        ],
    );
    let env_dump = fixture.checkout.dir.join("env-rss.json");
    let probe_sha = sha256(b"save-0");

    let (res, out) = fixture.run_route_for(
        &rss_run,
        "out-rss",
        &[
            "--rss-every",
            "5000",
            "--rss-warmup-frames",
            "20000",
            "--rss-bound-mb",
            "48",
            "--drop-pad-at",
            "7",
        ],
        &[("FAKE_ENV_DUMP", env_dump.display().to_string())],
    );
    assert_eq!(
        res.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&res.stdout),
        String::from_utf8_lossy(&res.stderr)
    );
    let dumped = read_json(&env_dump);
    assert_eq!(dumped["env"]["PSIV_TAPE_RSS_EVERY"], json!("5000"));
    assert_eq!(dumped["env"]["PSIV_TAPE_PROBE_SHA256"], json!(probe_sha));
    assert_eq!(dumped["env"]["PSIV_TAPE_DROP_AT"], json!("7"));
    let summary = read_json(&out.join("summary.json"));
    assert_eq!(summary["pass"], json!(true));
    assert_eq!(summary["rss"]["pass"], json!(true));
    assert_eq!(summary["rss"]["bound_mb"], json!(48.0));
    assert_eq!(summary["rss"]["warmup_frames"], json!(20_000));
    assert_eq!(summary["rss"]["baseline_frame"], json!(20_000));
    assert_eq!(summary["rss"]["cadence_frames"], json!(5_000));
    assert_eq!(summary["rss"]["bracket"]["pass"], json!(true));
    assert!(summary["rss"]["coverage_error"].is_null());
    assert!(
        summary["rss"]["rss_mb"]["baseline"]
            .as_f64()
            .is_some_and(|mb| mb > 0.0)
    );
    let receipt = read_json(&out.join("native-tape/receipt.json"));
    assert_eq!(receipt["native_report"]["frames_declared"], json!("50000"));
    assert_eq!(receipt["native_report"]["frames_consumed"], json!(50_000));
    assert_eq!(receipt["native_report"]["dropped_pad_at"], json!(7));
    let samples = receipt["native_report"]["rss_samples"]
        .as_array()
        .expect("rss_samples array");
    assert_eq!(samples.len(), 10);
    assert!(
        samples
            .iter()
            .all(|row| row["rss_kb"].as_i64().is_some_and(|kb| kb > 0))
    );

    // Standalone --rss-every without --rss-bound-mb records real samples at the requested cadence.
    let (every_res, every_out) = fixture.run_route("out-rss-every", &["--rss-every", "5"], &[]);
    assert_eq!(
        every_res.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&every_res.stdout),
        String::from_utf8_lossy(&every_res.stderr)
    );
    let every_summary = read_json(&every_out.join("summary.json"));
    assert_eq!(every_summary["pass"], json!(true));
    assert!(every_summary["rss"].is_null());
    let every_receipt = read_json(&every_out.join("native-tape/receipt.json"));
    let every_samples = every_receipt["native_report"]["rss_samples"]
        .as_array()
        .expect("standalone rss_samples");
    assert_eq!(every_samples.len(), 4);
    assert!(
        every_samples
            .iter()
            .all(|row| row["rss_kb"].as_i64().is_some_and(|kb| kb > 0))
    );
    assert_lock_released(&fixture.lock_file);
}

/// Maps `TakesItsGodotSlot::test_negative_control_under_an_exclusive_holder_it_takes_nothing_new`
/// against the real `psiv-gate` exclusive reservation.
#[test]
fn nested_exclusive_holder_takes_no_new_slot() {
    let fixture = RouteFixture::new("route-nested-lock");
    let holder = fixture.hold("exclusive");
    let (res, out) = fixture.run_route(
        "out-nested",
        &[],
        &[
            (
                "PSIV_HEAVY_LOCK_HELD",
                fixture.lock_file.display().to_string(),
            ),
            ("PSIV_HEAVY_LOCK_CLASS", "exclusive".to_owned()),
        ],
    );
    assert_eq!(
        res.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&res.stdout),
        String::from_utf8_lossy(&res.stderr)
    );
    assert_eq!(read_json(&out.join("summary.json"))["pass"], json!(true));
    let gate_log = fs::read_to_string(&fixture.gate_log).unwrap();
    let lock_run_lines: Vec<&str> = gate_log
        .lines()
        .filter(|line| line.starts_with("lock run "))
        .collect();
    assert_eq!(lock_run_lines.len(), 1, "gate_log={gate_log}");
    assert!(gate_log.contains("NESTED exclusive"), "gate_log={gate_log}");
    drop(holder);
    assert_lock_released(&fixture.lock_file);
}

#[test]
fn exit_leaks_fail_route_summary_and_release_run_root() {
    let fixture = RouteFixture::new("route-exit-leaks");
    let (res, out) = fixture.run_route(
        "out-leaks",
        &[],
        &[(
            "FAKE_GODOT_LOG_TEXT",
            "ERROR: 2 RID allocations of type 'Texture' were leaked at exit.\n".to_owned(),
        )],
    );
    assert_eq!(res.status.code(), Some(1));
    assert_lock_released(&fixture.lock_file);
    let summary = read_json(&out.join("summary.json"));
    assert_eq!(summary["pass"], json!(false));
    let receipt = read_json(&out.join("native-tape/receipt.json"));
    assert_eq!(receipt["pass"], json!(false));
    assert_eq!(receipt["exit_leaks"].as_array().unwrap().len(), 1);
    assert_eq!(
        sorted_names(&out.join("native-tape/run-root")),
        vec!["run-root.json"]
    );
}

#[test]
fn route_uses_linked_gate_accepts_relative_overrides_and_refuses_hostile_env() {
    let fixture = RouteFixture::new("route-linked-admission");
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

    let observations = dir.join("rel-obs.json");
    fs::write(
        &observations,
        r#"[{"frame": 2, "label": "rel-shot", "capture": true}]"#,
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
            .env("GIT_CEILING_DIRECTORIES", dir)
            .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
            .env("PSIV_GODOT_SLOTS", "1")
            .env("PSIV_NATIVE_VERIFY_BINARY", BIN)
            .env("PSIV_GODOT", fixture.godot_bin.strip_prefix(dir).unwrap())
            .env("PSIV_AUTOSTART", "must-be-stripped")
            .env("PSIV_RETAIL_PACE", "1")
            .env("UNRELATED", OsStr::from_bytes(b"\xff"))
            .arg("route")
            .arg("--root")
            .arg(fixture.checkout.source.strip_prefix(dir).unwrap())
            .arg("--run-dir")
            .arg(fixture.run_dir.strip_prefix(dir).unwrap())
            .arg("--pack")
            .arg(fixture.pack.strip_prefix(dir).unwrap())
            .arg("--out")
            .arg(name)
            .arg("--timeout")
            .arg("60");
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

    // 1. Continuous replay with linked psiv-gate and relative overrides + hostile env.
    let output = command("linked")
        .arg("--observations")
        .arg(observations.strip_prefix(dir).unwrap())
        .arg("--xvfb-run-bin")
        .arg(fixture.xvfb_run_bin.strip_prefix(dir).unwrap())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let summary = read_json(&dir.join("linked/summary.json"));
    assert_eq!(summary["pass"], json!(true));
    let receipt = read_json(&dir.join("linked/native-tape/receipt.json"));
    assert_eq!(receipt["pass"], json!(true));
    assert_eq!(receipt["observations_passed"], json!(true));
    assert_eq!(
        receipt["code_identity_before"]["godot"]["path"],
        json!(fixture.godot_bin.canonicalize().unwrap())
    );
    let removed = receipt["removed_inherited_psiv_keys"].as_array().unwrap();
    assert!(removed.contains(&json!("PSIV_HEAVY_LOCK_HELD")));
    assert!(removed.contains(&json!("PSIV_AUTOSTART")));
    assert!(removed.contains(&json!("PSIV_RETAIL_PACE")));
    assert!(fixture.lock_file.exists());
    assert_lock_released(&fixture.lock_file);
    assert!(!marker.exists());
    assert!(!fixture.gate_log.exists());

    // 2. --continue-probes with linked psiv-gate and relative --campaign-bin / --library.
    let rel_lib = dir.join("rel-libpsiv_godot.so");
    let mut alt_bytes = fs::read(&fixture.checkout.library).unwrap();
    alt_bytes.extend_from_slice(b"REL-LIB-OVERLAY");
    fs::write(&rel_lib, &alt_bytes).unwrap();
    fs::set_permissions(&rel_lib, fs::Permissions::from_mode(0o755)).unwrap();
    let alt_sha = sha256_file(&rel_lib).unwrap();

    let cont_out = command("linked-continue")
        .arg("--continue-probes")
        .arg("--until-chapter")
        .arg("holt")
        .arg("--campaign-bin")
        .arg(fixture.campaign_bin.strip_prefix(dir).unwrap())
        .arg("--library")
        .arg(rel_lib.strip_prefix(dir).unwrap())
        .output()
        .unwrap();
    assert!(
        cont_out.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&cont_out.stdout),
        String::from_utf8_lossy(&cont_out.stderr)
    );
    let cont_summary = read_json(&dir.join("linked-continue/continue-summary.json"));
    assert_eq!(cont_summary["pass"], json!(true));
    assert_eq!(cont_summary["one_library"], json!(true));
    assert_eq!(cont_summary["one_pack"], json!(true));
    assert_eq!(cont_summary["library_sha256"], json!(alt_sha));
    let probe_receipt =
        read_json(&dir.join("linked-continue/continue/00-academy/native/receipt.json"));
    assert_eq!(probe_receipt["native_report"]["start_kind"], json!("save"));
    assert_eq!(
        probe_receipt["native_report"]["frames_declared"],
        json!("0")
    );
    assert_eq!(
        probe_receipt["native_report"]["source_fnv_hex"],
        json!(format!("{:016x}", fnv1a64(b"save-0")))
    );
    assert_lock_released(&fixture.lock_file);
    assert!(!marker.exists());
    assert!(!fixture.gate_log.exists());
}

#[test]
fn internal_route_refuses_unrelated_incompatible_and_unowned_lock_markers() {
    let fixture = RouteFixture::new("route-forged-lock");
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
            .args(["route", "--internal-held-route", "--root"])
            .arg(&fixture.checkout.source)
            .arg("--run-dir")
            .arg(&fixture.run_dir)
            .arg("--pack")
            .arg(&fixture.pack)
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
        "unreserved route admitted: {accepted:?}"
    );
}

#[test]
fn real_tape_length_must_agree_with_the_completed_report_even_for_a_prefix() {
    let fx = RouteFixture::new("route-tape-length");
    let tape = fx.run_dir.join("run.tape");
    for (name, count) in [("truncated", 15), ("extra", 23)] {
        fs::write(
            &tape,
            format!("psiv-tape 1\nstart new-game\nframes {count}\npads\n00 {count}\n"),
        )
        .unwrap();
        let (res, out) = fx.run_route(name, &["--until-chapter", "academy"], &[]);
        assert_eq!(res.status.code(), Some(1), "{res:?}");
        assert!(String::from_utf8_lossy(&res.stdout).contains("frames"));
        assert!(!out.exists());
        assert!(!fx.gate_log.exists());
    }
}
