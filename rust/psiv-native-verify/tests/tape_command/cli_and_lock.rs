//! CLI refusals, heavy-lock admission, env isolation,
//! run-root + `/proc/<pid>/maps` binding, ordinary controls, rendered capture,
//! checkpoints, observations, and exit-leak failure tests (`#887`).

use std::fs;

use psiv_native_verify::sha256;
use serde_json::json;

use crate::run_root_common::sorted_names;
use crate::{TapeFixture, read_receipt};

/// A fork in another test thread copies our open file descriptions until
/// exec closes the CLOEXEC descriptors. Keep a duplicate across teardown to
/// exercise that interval without depending on the scheduler.
#[test]
fn the_fixture_owner_releases_its_lock_even_while_a_fork_holds_a_copy() {
    let dir = psiv_testkit::scratch_dir("replay-lock-copy");
    let path = dir.join("heavy.lock");
    for class in ["exclusive", "godot", "extension"] {
        let owner = crate::replay::hold(&path, class);
        let before_exec = owner.primary_file().try_clone().unwrap();
        assert!(crate::signal_helpers::is_lock_held(&path));
        drop(owner);
        crate::signal_helpers::assert_lock_released(&path);
        drop(before_exec);
    }
}

/// Maps `NativeTapeReceiptRss::test_the_replay_runs_from_a_run_root_and_records_its_library`
/// and `TakesItsGodotSlot::test_the_replay_holds_a_godot_slot_of_the_heavy_lock`.
#[test]
fn replay_holds_godot_slot_runs_from_run_root_maps_library_and_strips_psiv_env() {
    let fixture = TapeFixture::new("tape-run-root");
    let env_dump = fixture.checkout.dir.join("env-dump.json");
    let (output, out) = fixture.run_tape(
        "out-pass",
        &["--rss-every", "2500"],
        &[
            ("FAKE_ENV_DUMP", env_dump.display().to_string()),
            (
                "FAKE_RSS_SAMPLES",
                crate::synthetic_samples(&[(300.0, 100.0, 10, 1); 40]).to_string(),
            ),
            ("PSIV_AUTOSTART", "must-be-stripped".to_owned()),
            ("PSIV_RETAIL_PACE", "1".to_owned()),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout={stdout}\nstderr={stderr}"
    );
    assert!(stdout.contains("native tape: PASS;"), "stdout={stdout}");

    // Outer heavy-lock admission took 1 godot slot via psiv-gate lock run.
    let gate_log = fs::read_to_string(&fixture.gate_log).expect("read gate log");
    assert!(
        gate_log.contains("lock run --class godot --slots 1 --"),
        "gate_log={gate_log}"
    );

    let receipt = read_receipt(&out);
    assert_eq!(receipt["pass"], json!(true));
    assert_eq!(receipt["identity_stable"], json!(true));
    assert_eq!(receipt["mapped_library_matches_preflight"], json!(true));
    assert!(receipt["mapped_extension"].is_object());

    let run_root = &receipt["run_root"];
    assert_eq!(
        run_root["library_sha256"].as_str(),
        Some(fixture.library_sha256.as_str())
    );
    let command = receipt["command"].as_array().expect("command array");
    let path_idx = command
        .iter()
        .position(|v| v.as_str() == Some("--path"))
        .expect("--path flag");
    assert_eq!(command[path_idx + 1], run_root["projects"][0]);
    assert_eq!(
        receipt["effective_psiv_env"]["PSIV_RUNTIME_PACK"],
        run_root["pack"]
    );
    assert_eq!(
        receipt["code_identity_before"]["extension"]["path"],
        run_root["library"]
    );
    // Run root released all bulk entries, leaving only run-root.json.
    assert_eq!(sorted_names(&out.join("run-root")), vec!["run-root.json"]);

    // Inherited PSIV_* keys were stripped before launching Godot and recorded.
    let removed = receipt["removed_inherited_psiv_keys"]
        .as_array()
        .expect("removed keys");
    let removed_strs: Vec<&str> = removed.iter().filter_map(|v| v.as_str()).collect();
    assert!(removed_strs.contains(&"PSIV_AUTOSTART"));
    assert!(removed_strs.contains(&"PSIV_RETAIL_PACE"));
    assert!(removed_strs.contains(&"PSIV_GODOT"));
    assert!(removed_strs.contains(&"PSIV_HEAVY_LOCK_HELD"));

    let dumped: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&env_dump).expect("read env dump")).unwrap();
    let child_env = dumped["env"].as_object().expect("child env");
    assert!(!child_env.contains_key("PSIV_AUTOSTART"));
    assert!(!child_env.contains_key("PSIV_RETAIL_PACE"));
    assert!(!child_env.contains_key("PSIV_HEAVY_LOCK_HELD"));
    assert!(!child_env.contains_key("PSIV_TAPE_DROP_AT"));
    assert_eq!(
        child_env
            .get("LIBGL_ALWAYS_SOFTWARE")
            .and_then(|v| v.as_str()),
        Some("1")
    );
}

/// Maps `TakesItsGodotSlot::test_negative_control_under_an_exclusive_holder_it_takes_nothing_new`
/// plus fail-closed `--internal-held-replay` guard.
#[test]
fn nested_exclusive_holder_takes_no_new_slot_and_unheld_internal_replay_refused() {
    let fixture = TapeFixture::new("tape-nested-lock");
    let _holder = fixture.hold("exclusive");
    let (output, out) = fixture.run_tape(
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
        output.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert_eq!(read_receipt(&out)["pass"], json!(true));
    let gate_log = fs::read_to_string(&fixture.gate_log).expect("read gate log");
    assert!(gate_log.contains("NESTED exclusive"), "gate_log={gate_log}");

    // Invoking --internal-held-replay without PSIV_HEAVY_LOCK_HELD must refuse (exit 2).
    let unheld_out = fixture.checkout.dir.join("out-unheld");
    let refused = fixture
        .base_command()
        .args([
            "--internal-held-replay",
            "--tape",
            fixture.tape.to_str().unwrap(),
            "--pack",
            fixture.pack.to_str().unwrap(),
            "--out",
            unheld_out.to_str().unwrap(),
        ])
        .output()
        .expect("run unheld internal replay");
    assert_eq!(refused.status.code(), Some(2));
    assert!(!unheld_out.exists());
}

/// Maps `NativeTapeReceiptRss::test_negative_control_godot_mapping_the_checkout_library_fails`
/// and `test_negative_control_a_godot_never_seen_mapping_its_library_fails`.
#[test]
fn negative_controls_checkout_library_or_unobserved_mapping_fail_receipt() {
    let fixture = TapeFixture::new("tape-map-neg");

    // 1. Godot maps the checkout's own library instead of the run-root snapshot.
    let (out_checkout, dir_checkout) = fixture.run_tape(
        "out-checkout-lib",
        &[],
        &[
            ("FAKE_MAP_MODE", "checkout".to_owned()),
            (
                "FAKE_CHECKOUT_LIB",
                fixture.checkout.library.display().to_string(),
            ),
        ],
    );
    assert_eq!(out_checkout.status.code(), Some(1));
    let r1 = read_receipt(&dir_checkout);
    assert_eq!(r1["mapped_library_matches_preflight"], json!(false));
    assert_eq!(r1["pass"], json!(false));

    // 2. Godot exits before mapping any library.
    let (out_none, dir_none) =
        fixture.run_tape("out-no-map", &[], &[("FAKE_MAP_MODE", "none".to_owned())]);
    assert_eq!(out_none.status.code(), Some(1));
    let r2 = read_receipt(&dir_none);
    assert!(r2["mapped_extension"].is_null());
    assert_eq!(r2["mapped_library_matches_preflight"], json!(false));
    assert_eq!(r2["pass"], json!(false));
}

/// Ordinary controls: `--from-save`, `--expect-save`, `--expect-written-save`
/// (with camp_save_acks), `--expect-map`, `--expect-cell`, `--stop-at`,
/// `--drop-pad-at`, `--checkpoints`, and `--observations` + rendered capture
/// through `xvfb-run` (verifying `/proc` child-tree walk).
#[test]
fn ordinary_controls_checkpoints_observations_and_rendered_capture_work_end_to_end() {
    let fixture = TapeFixture::new("tape-controls");

    let source_save = fixture.checkout.dir.join("source.sram");
    fs::write(&source_save, b"source-bytes").unwrap();
    let expect_save = fixture.checkout.dir.join("expect.sram");
    fs::write(&expect_save, b"expected-slot").unwrap();
    let written_save = fixture.checkout.dir.join("written.sram");
    fs::write(&written_save, b"camp-written-slot").unwrap();
    let cp_save = fixture.checkout.dir.join("chapter01.sram");
    fs::write(&cp_save, b"chapter-01-save").unwrap();

    let checkpoints = fixture.checkout.dir.join("checkpoints.json");
    fs::write(
        &checkpoints,
        serde_json::to_string_pretty(&json!([
            {"frame": 120, "label": "01-piata", "expect_save": cp_save.to_str().unwrap()}
        ]))
        .unwrap(),
    )
    .unwrap();

    let original = fixture.start_from_save(&source_save);
    let tape_sha = sha256(&fs::read(&fixture.tape).unwrap());
    let observations = fixture.checkout.dir.join("observations.json");
    fs::write(
        &observations,
        serde_json::to_string_pretty(&json!({
            "tape_sha256": tape_sha,
            "requests": [
                {"frame": 50, "label": "field-state"},
                {"frame": 120, "label": "boss-shot", "capture": true}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let (output, out) = fixture.run_tape(
        "out-full",
        &[
            "--from-save",
            source_save.to_str().unwrap(),
            "--expect-save",
            expect_save.to_str().unwrap(),
            "--expect-written-save",
            written_save.to_str().unwrap(),
            "--expect-map",
            "0x13",
            "--expect-cell",
            "12,34",
            "--stop-at",
            "200",
            "--drop-pad-at",
            "7",
            "--checkpoints",
            checkpoints.to_str().unwrap(),
            "--observations",
            observations.to_str().unwrap(),
            "--render-capture",
            "--xvfb-run-bin",
            fixture.xvfb_run_bin.to_str().unwrap(),
        ],
        &[
            ("FAKE_SNAPSHOT_BYTES", "expected-slot".to_owned()),
            ("FAKE_WRITE_LIVE_SLOT", "camp-written-slot".to_owned()),
            ("FAKE_CAMP_SAVE_ACKS", "[1, 0, 0]".to_owned()),
        ],
    );
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let receipt = read_receipt(&out);
    assert_eq!(receipt["pass"], json!(true));
    assert_eq!(receipt["ordinary_save_acknowledged"], json!(true));
    assert_eq!(receipt["ordinary_save_matches"], json!(true));
    assert_eq!(receipt["checkpoints_passed"], json!(true));
    assert_eq!(receipt["checkpoint_saves_stable"], json!(true));
    assert_eq!(receipt["observations_passed"], json!(true));
    assert_eq!(receipt["mapped_library_matches_preflight"], json!(true));
    assert_eq!(
        receipt["effective_psiv_env"]["PSIV_TAPE_EXPECT_MAP"],
        json!("19")
    );
    assert_eq!(
        receipt["effective_psiv_env"]["PSIV_TAPE_EXPECT_CELL"],
        json!("12,34")
    );
    assert_eq!(
        receipt["effective_psiv_env"]["PSIV_TAPE_REQUIRE_SAVE_SLOT"],
        json!("0")
    );
    assert_eq!(
        receipt["effective_psiv_env"]["PSIV_TAPE_STOP_AT"],
        json!("200")
    );
    assert_eq!(
        receipt["effective_psiv_env"]["PSIV_TAPE_DROP_AT"],
        json!("7")
    );
    assert!(receipt["capture"].as_str().is_some());
    assert!(
        fs::read_to_string(&fixture.xvfb_log)
            .expect("xvfb log")
            .contains("--display-driver x11")
    );

    fs::write(&fixture.tape, original).unwrap();
    // Negative control: unacknowledged camp save fails even if slot bytes match.
    let (no_ack_out, no_ack_dir) = fixture.run_tape(
        "out-no-ack",
        &["--expect-written-save", written_save.to_str().unwrap()],
        &[
            ("FAKE_WRITE_LIVE_SLOT", "camp-written-slot".to_owned()),
            ("FAKE_CAMP_SAVE_ACKS", "[0, 0, 0]".to_owned()),
        ],
    );
    assert_eq!(no_ack_out.status.code(), Some(1));
    let no_ack_receipt = read_receipt(&no_ack_dir);
    assert_eq!(no_ack_receipt["ordinary_save_matches"], json!(true));
    assert_eq!(no_ack_receipt["ordinary_save_acknowledged"], json!(false));
    assert_eq!(no_ack_receipt["pass"], json!(false));

    // Negative control: mismatched tape_sha256 in observations manifest exits 1 and releases run root.
    let bad_obs = fixture.checkout.dir.join("bad-observations.json");
    fs::write(
        &bad_obs,
        json!({"tape_sha256": "0".repeat(64), "requests": [{"frame": 1, "label": "a"}]})
            .to_string(),
    )
    .unwrap();
    let (bad_obs_out, bad_obs_dir) = fixture.run_tape(
        "out-bad-obs",
        &["--observations", bad_obs.to_str().unwrap()],
        &[],
    );
    assert_eq!(bad_obs_out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&bad_obs_out.stdout).contains("native tape: invalid observations:")
    );
    assert_eq!(
        sorted_names(&bad_obs_dir.join("run-root")),
        vec!["run-root.json"]
    );
}

#[test]
fn exit_leaks_fail_receipt_and_print_godot_leak_lines() {
    let fixture = TapeFixture::new("tape-exit-leaks");
    let (output, out) = fixture.run_tape(
        "out-leaks",
        &[],
        &[(
            "FAKE_GODOT_LOG_TEXT",
            "ERROR: 2 RID allocations of type 'Texture' were leaked at exit.\n".to_owned(),
        )],
    );
    assert_eq!(output.status.code(), Some(1));
    let receipt = read_receipt(&out);
    assert_eq!(receipt["pass"], json!(false));
    assert_eq!(receipt["exit_leaks"].as_array().unwrap().len(), 1);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("native tape: Godot reported at exit:"));
    assert!(stdout.contains("native tape: FAIL;"));
}

/// Maps `NativeTapeReceiptRss::test_a_bound_without_a_warmup_sample_or_at_a_coarse_cadence_is_refused`
/// plus invalid cell, timeout, stop-at, probe+from-save conflict, existing out, and missing manifest.
#[test]
fn invalid_rss_bounds_and_preflight_conflicts_are_refused_before_lock_or_out_creation() {
    let fixture = TapeFixture::new("tape-refusals");
    let probe_str = fixture.probe_save.to_str().unwrap();
    let from_save = fixture.checkout.dir.join("from.sram");
    fs::write(&from_save, b"src").unwrap();

    let cases: &[(&str, &[&str])] = &[
        (
            "no-warmup",
            &[
                "--rss-every",
                "2500",
                "--rss-bound-mb",
                "16",
                "--rss-probe-save",
                probe_str,
            ],
        ),
        (
            "warmup-below-every",
            &[
                "--rss-every",
                "2500",
                "--rss-warmup-frames",
                "2499",
                "--rss-bound-mb",
                "16",
                "--rss-probe-save",
                probe_str,
            ],
        ),
        (
            "no-probe-save",
            &[
                "--rss-every",
                "2500",
                "--rss-warmup-frames",
                "5000",
                "--rss-bound-mb",
                "16",
            ],
        ),
        (
            "coarse-cadence",
            &[
                "--rss-every",
                "25000",
                "--rss-warmup-frames",
                "25000",
                "--rss-bound-mb",
                "16",
                "--rss-probe-save",
                probe_str,
            ],
        ),
        (
            "probe-with-from-save",
            &[
                "--from-save",
                from_save.to_str().unwrap(),
                "--rss-probe-save",
                probe_str,
            ],
        ),
        ("bad-cell", &["--expect-cell", "12,bad"]),
        ("zero-stop-at", &["--stop-at", "0"]),
        ("zero-rss-every", &["--rss-every", "0"]),
    ];

    for (name, extra) in cases {
        let out = fixture.checkout.dir.join(format!("refused-{name}"));
        let output = fixture
            .base_command()
            .arg("--tape")
            .arg(&fixture.tape)
            .arg("--pack")
            .arg(&fixture.pack)
            .arg("--out")
            .arg(&out)
            .args(*extra)
            .output()
            .expect("run refusal case");
        assert_eq!(
            output.status.code(),
            Some(2),
            "case={name} stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!out.exists(), "refused case {name} must not create --out");
    }

    // Non-positive --timeout refused.
    let bad_timeout_out = fixture.checkout.dir.join("refused-timeout");
    let bad_timeout = fixture
        .base_command()
        .args([
            "--tape",
            fixture.tape.to_str().unwrap(),
            "--pack",
            fixture.pack.to_str().unwrap(),
            "--out",
            bad_timeout_out.to_str().unwrap(),
            "--timeout",
            "0",
        ])
        .output()
        .expect("run zero timeout");
    assert_eq!(bad_timeout.status.code(), Some(2));
    assert!(!bad_timeout_out.exists());

    // Existing --out directory refused without clobbering.
    let existing = fixture.checkout.dir.join("existing-out");
    fs::create_dir(&existing).unwrap();
    let existed = fixture
        .base_command()
        .args([
            "--tape",
            fixture.tape.to_str().unwrap(),
            "--pack",
            fixture.pack.to_str().unwrap(),
            "--out",
            existing.to_str().unwrap(),
        ])
        .output()
        .expect("run existing out");
    assert_eq!(existed.status.code(), Some(2));

    // No refusal case should ever have invoked psiv-gate.
    assert!(!fixture.gate_log.exists());
}
