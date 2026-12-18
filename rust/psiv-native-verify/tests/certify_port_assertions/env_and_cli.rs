//! Launch environment isolation (`#957`), CLI lock admission & run-root project
//! setup, receipt interruption controls, and self-relink handoff tests (`#887`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use psiv_native_verify::certification::{
    CaptureBackendKind, CaptureTask, CertificationPlan, CertifyFlags, CertifyReceipt, DisplayMode,
    ExecutionConfig, GATE_BINARY_ENV, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV,
    HEAVY_LOCK_SLOTS_ENV, LaunchRequest, LaunchTimeout, Pair, QUIT_MARGIN, SINGLE_SHOT_ENV_KEYS,
    capture_launch_group, capture_timeout_s, collect_git_provenance, execute_plan, group_tasks,
    write_receipt,
};
use psiv_native_verify::sha256;
use serde_json::{Value, json};

use crate::cargo_artifacts::REPORT;
use crate::run_root_common::Checkout;
use crate::{
    BIN, env_of, resolve_fake_godot, setup_checkout_with_version, setup_fake_gate,
    setup_fake_godot_version_only, setup_fake_xvfb, setup_run_root, solid_retail_png,
    write_executable,
};

#[test]
fn capture_launch_group_strips_caller_psiv_settings_and_preserves_lang_and_schedule() {
    // CaptureEnvironmentTest::test_capture_keeps_scripted_settings_even_with_a_caller_override (#957)
    // + test_one_launch_schedules_every_pair_and_runs_past_the_last
    // + test_a_caller_set_pack_does_not_reach_the_capture
    // + test_a_callers_single_shot_selectors_never_reach_a_launch
    let checkout = Checkout::new("certify-capture-env-957");
    let run_root = setup_run_root(&checkout, 2);
    let receipt = checkout.dir.join("receipt");
    let probe_file = checkout.dir.join("godot-probe.env");
    let timeout_argv_file = checkout.dir.join("timeout-argv.txt");

    let fake_bin = checkout.dir.join("fake-bin");
    write_executable(
        &fake_bin.join("timeout"),
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$@\" > '{}'\nshift\nexec \"$@\"\n",
            timeout_argv_file.display()
        ),
    );
    let godot = resolve_fake_godot(
        &checkout.dir,
        &format!(
            "#!/bin/sh\nset -eu\n\
             if [ \"${{1:-}}\" = '--version' ]; then echo '4.7.1.stable.official.synthetic'; exit 0; fi\n\
             save_count=\"$(find \"$PSIV_SAVE_DIR\" -mindepth 1 -maxdepth 1 | wc -l | tr -d ' ')\"\n\
             {{\n\
               printf 'SAVE_COUNT=%s\\n' \"$save_count\"\n\
               printf 'PSIV_RUNTIME_PACK=%s\\n' \"${{PSIV_RUNTIME_PACK:-}}\"\n\
               printf 'PSIV_DEBUG_SHOT_SCHEDULE=%s\\n' \"${{PSIV_DEBUG_SHOT_SCHEDULE:-}}\"\n\
               printf 'PSIV_SAVE_DIR=%s\\n' \"${{PSIV_SAVE_DIR:-}}\"\n\
               printf 'DISPLAY=%s\\n' \"${{DISPLAY:-}}\"\n\
               printf 'LANG=%s\\n' \"${{LANG:-}}\"\n\
               printf 'HAS_PSIV_SETTINGS=%s\\n' \"${{PSIV_SETTINGS+yes}}\"\n\
               printf 'HAS_XAUTHORITY=%s\\n' \"${{XAUTHORITY+yes}}\"\n\
               printf 'HAS_PSIV_DEBUG_SHOT=%s\\n' \"${{PSIV_DEBUG_SHOT+yes}}\"\n\
               printf 'HAS_PSIV_DEBUG_SHOT_FRAME=%s\\n' \"${{PSIV_DEBUG_SHOT_FRAME+yes}}\"\n\
               printf 'HAS_PSIV_DEBUG_SHOT_LAST=%s\\n' \"${{PSIV_DEBUG_SHOT_LAST+yes}}\"\n\
               printf 'HAS_PSIV_DEBUG_STATE=%s\\n' \"${{PSIV_DEBUG_STATE+yes}}\"\n\
             }} > '{}'\n\
             exit 0\n",
            probe_file.display()
        ),
    );

    let scene = env_of(&[("PSIV_DEBUG_EVENT", "0x7D")]);
    let groups = group_tasks(&[
        CaptureTask {
            name: "page".into(),
            env: scene.clone(),
            tick: 511,
        },
        CaptureTask {
            name: "window".into(),
            env: scene.clone(),
            tick: 514,
        },
        CaptureTask {
            name: "portrait".into(),
            env: scene.clone(),
            tick: 514,
        },
        CaptureTask {
            name: "covered".into(),
            env: scene,
            tick: 526,
        },
    ])
    .unwrap();
    let group = &groups[0];
    let flags = CertifyFlags::bundled().unwrap();

    let mut caller = env_of(&[
        (
            "PATH",
            &format!(
                "{}:{}",
                fake_bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        ),
        ("PSIV_RUNTIME_PACK", "/caller/pack"),
        ("PSIV_SETTINGS", "/caller/preferences.json"),
        ("XAUTHORITY", "/caller/auth"),
        ("LANG", "C"),
    ]);
    for key in SINGLE_SHOT_ENV_KEYS {
        caller.insert(key.to_owned(), "/caller/single".to_owned());
    }

    let project = &run_root.projects[1];
    let output = capture_launch_group(&LaunchRequest {
        group,
        run_root: &run_root,
        godot: &godot,
        flags: &flags,
        receipt: &receipt,
        display: ":7",
        project,
        inherited_env: &caller,
        timeout: LaunchTimeout::Scaled,
    })
    .expect("capture_launch_group");

    assert_eq!(output.godot_exit, 0);
    assert_eq!(output.run_log, receipt.join("page-run.log"));
    assert_eq!(output.godot_log, receipt.join("page-godot.log"));
    assert_eq!(
        output.shots,
        BTreeMap::from([
            ("covered".to_owned(), receipt.join("covered-t526.png")),
            ("page".to_owned(), receipt.join("page-t511.png")),
            ("portrait".to_owned(), receipt.join("portrait-t514.png")),
            ("window".to_owned(), receipt.join("window-t514.png")),
        ])
    );

    let schedule: Value =
        serde_json::from_str(&fs::read_to_string(receipt.join("page-schedule.json")).unwrap())
            .unwrap();
    assert_eq!(
        schedule,
        json!([
            {"tick": 511, "shot": receipt.join("page-t511.png").to_string_lossy(), "state": receipt.join("page-state.json").to_string_lossy()},
            {"tick": 514, "shot": receipt.join("window-t514.png").to_string_lossy(), "state": receipt.join("window-state.json").to_string_lossy()},
            {"tick": 514, "shot": receipt.join("portrait-t514.png").to_string_lossy(), "state": receipt.join("portrait-state.json").to_string_lossy()},
            {"tick": 526, "shot": receipt.join("covered-t526.png").to_string_lossy(), "state": receipt.join("covered-state.json").to_string_lossy()},
        ])
    );

    let probe: BTreeMap<String, String> = fs::read_to_string(&probe_file)
        .unwrap()
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    assert_eq!(probe["SAVE_COUNT"], "0");
    assert_eq!(
        probe["PSIV_RUNTIME_PACK"],
        run_root.pack().to_string_lossy()
    );
    assert_eq!(
        probe["PSIV_DEBUG_SHOT_SCHEDULE"],
        receipt.join("page-schedule.json").to_string_lossy()
    );
    assert_eq!(
        probe["PSIV_SAVE_DIR"],
        receipt.join("page-saves").to_string_lossy()
    );
    assert_eq!(probe["DISPLAY"], ":7");
    assert_eq!(probe["LANG"], "C");
    for absent in [
        "HAS_PSIV_SETTINGS",
        "HAS_XAUTHORITY",
        "HAS_PSIV_DEBUG_SHOT",
        "HAS_PSIV_DEBUG_SHOT_FRAME",
        "HAS_PSIV_DEBUG_SHOT_LAST",
        "HAS_PSIV_DEBUG_STATE",
    ] {
        assert_eq!(probe[absent], "", "{absent} must not reach Godot");
    }

    let argv: Vec<String> = fs::read_to_string(&timeout_argv_file)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(argv[0], format!("{}s", capture_timeout_s(526)));
    assert_eq!(argv[1], godot.path().to_string_lossy());
    let path_idx = argv.iter().position(|a| a == "--path").unwrap();
    assert_eq!(argv[path_idx + 1], project.to_string_lossy());
    let log_idx = argv.iter().position(|a| a == "--log-file").unwrap();
    assert_eq!(argv[log_idx + 1], output.godot_log.to_string_lossy());
    let quit_idx = argv.iter().position(|a| a == "--quit-after").unwrap();
    assert_eq!(argv[quit_idx + 1], (526 + QUIT_MARGIN).to_string());

    run_root.release().unwrap();
}

#[test]
fn cli_admission_lock_classes_slot_counts_projects_and_prepare_refusal() {
    // MainLocksTest:
    // - test_the_build_is_extension_class_and_the_captures_hold_one_slot_per_worker
    // - test_no_build_takes_only_the_godot_slots
    // - test_pairs_sharing_an_environment_share_one_launch_and_one_worker
    // - test_the_captures_run_from_one_run_root_with_a_project_per_worker
    // - test_a_project_that_cannot_be_prepared_is_refused
    let checkout = setup_checkout_with_version("certify-cli-locks-and-projects");
    let lock_file = checkout.dir.join("heavy.lock");
    let fake_godot = setup_fake_godot_version_only(&checkout.dir);
    let fake_xvfb = setup_fake_xvfb(&checkout.dir);

    // 1. Build uses extension class, captures hold `--slots 2` for `--jobs 2` across 3 pairs.
    let gate_log_1 = checkout.dir.join("gate-1.log");
    let cargo_log_1 = checkout.dir.join("cargo-1.log");
    let receipt_1 = checkout.dir.join("receipt-1");
    let fake_gate_1 = setup_fake_gate(&checkout.dir, 3, &gate_log_1, &lock_file);
    let fake_cargo = checkout.dir.join("bin/fake-cargo");
    write_executable(
        &fake_cargo,
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$*\" >> '{}'\nln -s '{BIN}' rust/target/debug/psiv-native-verify\n{REPORT}",
            cargo_log_1.display()
        ),
    );
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--only",
            "title",
            "camp-root",
            "battle-0x88",
            "--jobs",
            "2",
            "--no-oracle-regen",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt_1.to_str().unwrap(),
            "--cargo-bin",
            fake_cargo.to_str().unwrap(),
            "--xvfb-bin",
            fake_xvfb.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &fake_godot)
        .env(GATE_BINARY_ENV, &fake_gate_1)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .env_remove(HEAVY_LOCK_CLASS_ENV)
        .env_remove(HEAVY_LOCK_SLOTS_ENV)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let gate_lines: Vec<String> = fs::read_to_string(&gate_log_1)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let ext_pos = gate_lines
        .iter()
        .position(|l| l.starts_with("lock run --class extension -- "))
        .expect("extension lock run");
    let godot_pos = gate_lines
        .iter()
        .position(|l| l.starts_with("lock run --class godot --slots 2 -- "))
        .expect("godot --slots 2 lock run");
    assert!(ext_pos < godot_pos, "extension build must precede captures");
    let cargo_lines: Vec<String> = fs::read_to_string(&cargo_log_1)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(cargo_lines.len(), 1);
    let r1: Value =
        serde_json::from_str(&fs::read_to_string(receipt_1.join("certify.json")).unwrap()).unwrap();
    assert_eq!(r1["jobs"], 2);
    assert_eq!(r1["launches"], 3);
    assert_eq!(r1["interrupted"], Value::Null);
    assert_eq!(r1["run_root"]["projects"].as_array().unwrap().len(), 2);

    // 2. --no-build --only title camp-root takes only godot --slots 2 (default 3 capped by 2).
    let gate_log_2 = checkout.dir.join("gate-2.log");
    let receipt_2 = checkout.dir.join("receipt-2");
    let fake_gate_2 = setup_fake_gate(&checkout.dir, 3, &gate_log_2, &lock_file);
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--only",
            "title",
            "camp-root",
            "--no-oracle-regen",
            "--display",
            ":41,:42",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt_2.to_str().unwrap(),
            "--gate-bin",
            fake_gate_2.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &fake_godot)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let gate_2 = fs::read_to_string(&gate_log_2).unwrap();
    assert!(!gate_2.contains("--class extension"), "{gate_2}");
    assert!(
        gate_2.contains("lock run --class godot --slots 2 -- "),
        "{gate_2}"
    );

    // 3. Shared-env pairs (4 pairs, 2 launches) take 2 slots and record launches=2, jobs=2.
    let gate_log_3 = checkout.dir.join("gate-3.log");
    let receipt_3 = checkout.dir.join("receipt-3");
    let fake_gate_3 = setup_fake_gate(&checkout.dir, 3, &gate_log_3, &lock_file);
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--only",
            "retained-window-press",
            "retained-portrait-press",
            "teleport-close",
            "teleport-close-towns",
            "--no-oracle-regen",
            "--display",
            ":43,:44",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt_3.to_str().unwrap(),
            "--gate-bin",
            fake_gate_3.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &fake_godot)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let gate_3 = fs::read_to_string(&gate_log_3).unwrap();
    assert!(
        gate_3.contains("lock run --class godot --slots 2 -- "),
        "{gate_3}"
    );
    let r3: Value =
        serde_json::from_str(&fs::read_to_string(receipt_3.join("certify.json")).unwrap()).unwrap();
    assert_eq!(r3["launches"], 2);
    assert_eq!(r3["jobs"], 2);
    assert_eq!(r3["run_root"]["projects"].as_array().unwrap().len(), 2);

    // 4. --jobs 3 prepares one run-root with 3 distinct projects recorded in certify.json.
    let gate_log_4 = checkout.dir.join("gate-4.log");
    let receipt_4 = checkout.dir.join("receipt-4");
    let fake_gate_4 = setup_fake_gate(&checkout.dir, 3, &gate_log_4, &lock_file);
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--only",
            "title",
            "camp-root",
            "battle-0x88",
            "--jobs",
            "3",
            "--no-oracle-regen",
            "--display",
            ":45,:46,:47",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt_4.to_str().unwrap(),
            "--gate-bin",
            fake_gate_4.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &fake_godot)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let r4: Value =
        serde_json::from_str(&fs::read_to_string(receipt_4.join("certify.json")).unwrap()).unwrap();
    assert_eq!(
        r4["run_root"]["root"].as_str(),
        Some(receipt_4.join("run-root").to_string_lossy().as_ref())
    );
    let projs: BTreeSet<&str> = r4["run_root"]["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(projs.len(), 3);

    // 5. A project / run-root that cannot be prepared is refused with exit 2.
    let receipt_5 = checkout.dir.join("receipt-5");
    fs::create_dir_all(&receipt_5).unwrap();
    fs::write(receipt_5.join("run-root"), b"blocker file").unwrap();
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--only",
            "title",
            "--no-oracle-regen",
            "--display",
            ":48",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt_5.to_str().unwrap(),
            "--gate-bin",
            fake_gate_4.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &fake_godot)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("certify: refused, "),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!receipt_5.join("certify.json").exists());
}

#[test]
fn interrupted_and_clean_execution_receipts_and_single_godot_resolution() {
    // MainLocksTest:
    // - test_godot_is_resolved_once_and_the_project_prepared_before_captures
    // - test_negative_control_a_finished_run_is_not_marked_interrupted
    // - test_an_interrupted_run_still_writes_its_receipt_then_reraises (library receipt path)
    // - test_pairs_sharing_an_environment_share_one_launch_and_one_worker (passing receipt verdicts)
    let checkout = setup_checkout_with_version("certify-receipts-and-resolve-once");
    let run_root = setup_run_root(&checkout, 2);
    let version_count_file = checkout.dir.join("version-calls.log");
    let launch_count_file = checkout.dir.join("launch-calls.log");
    let second_running_marker = checkout.dir.join("second-running");

    let png = solid_retail_png([12, 34, 56]);
    let sha = sha256(&png);
    let fixtures = checkout.dir.join("fixtures");
    fs::create_dir_all(&fixtures).unwrap();
    for shot in [
        "ev-a-t200.png",
        "ev-b-t210.png",
        "tp-a-t100.png",
        "tp-b-t110.png",
    ] {
        fs::write(fixtures.join(shot), &png).unwrap();
    }

    let godot = resolve_fake_godot(
        &checkout.dir,
        &format!(
            "#!/bin/sh\nset -eu\n\
             if [ \"${{1:-}}\" = '--version' ]; then\n\
               echo probe >> '{ver}'\n\
               echo '4.7.1.stable.official.synthetic'\n\
               exit 0\n\
             fi\n\
             echo launch >> '{launches}'\n\
             sed -n 's/^[[:space:]]*\"shot\":[[:space:]]*\"\\([^\"]*\\)\".*/\\1/p' \"$PSIV_DEBUG_SHOT_SCHEDULE\" | while IFS= read -r shot; do\n\
               cp \"$FAKE_SHOT_FIXTURES/$(basename \"$shot\")\" \"$shot\"\n\
             done\n\
             if [ -n \"${{CANCEL_CAMP_LAUNCH:-}}\" ] && [ \"${{PSIV_DEBUG_CAMP:-}}\" = telepipe-close ]; then\n\
               : > '{marker}'\n\
               exec sleep 10\n\
             fi\n\
             exit 0\n",
            ver = version_count_file.display(),
            launches = launch_count_file.display(),
            marker = second_running_marker.display(),
        ),
    );
    assert_eq!(
        fs::read_to_string(&version_count_file)
            .unwrap()
            .lines()
            .count(),
        1,
        "resolve() should probe --version exactly once"
    );

    let env_ev: &[(&str, &str)] = &[("PSIV_DEBUG_EVENT", "0x7D")];
    let env_tp: &[(&str, &str)] = &[("PSIV_DEBUG_CAMP", "telepipe-close")];
    let pairs = vec![
        Pair {
            name: "ev-a",
            env: env_ev,
            tick: 200,
            oracle_frame: "expected/frame_1.png",
            oracle_sha256: &sha,
            recipe: None,
        },
        Pair {
            name: "ev-b",
            env: env_ev,
            tick: 210,
            oracle_frame: "expected/frame_1.png",
            oracle_sha256: &sha,
            recipe: None,
        },
        Pair {
            name: "tp-a",
            env: env_tp,
            tick: 100,
            oracle_frame: "expected/frame_1.png",
            oracle_sha256: &sha,
            recipe: None,
        },
        Pair {
            name: "tp-b",
            env: env_tp,
            tick: 110,
            oracle_frame: "expected/frame_1.png",
            oracle_sha256: &sha,
            recipe: None,
        },
    ];
    fs::create_dir_all(checkout.dir.join("expected")).unwrap();
    fs::write(checkout.dir.join("expected/frame_1.png"), &png).unwrap();

    let flags = CertifyFlags::bundled().unwrap();
    let plan = CertificationPlan::from_pairs(pairs, flags.clone()).unwrap();
    let inherited = env_of(&[
        ("PATH", &std::env::var("PATH").unwrap_or_default()),
        ("FAKE_SHOT_FIXTURES", fixtures.to_str().unwrap()),
    ]);

    // Clean run: 4 pairs in 2 launches, all pass, receipt interrupted == null, no extra --version probes.
    let clean_receipt_dir = checkout.dir.join("receipt-clean");
    let clean_cfg = ExecutionConfig::new(&checkout.dir, &clean_receipt_dir, 2, &flags)
        .with_display(DisplayMode::configured_displays([":51", ":52"]))
        .with_launch_timeout(LaunchTimeout::ScaledInProcess)
        .with_inherited_env(inherited.clone());
    let clean = execute_plan(&plan, &run_root, &godot, &clean_cfg).unwrap();
    assert!(clean.all_passed());
    assert_eq!(
        fs::read_to_string(&version_count_file)
            .unwrap()
            .lines()
            .count(),
        1,
        "launches must not re-probe godot --version"
    );
    assert_eq!(
        fs::read_to_string(&launch_count_file)
            .unwrap()
            .lines()
            .count(),
        2
    );

    let clean_receipt = CertifyReceipt {
        backend: CaptureBackendKind::Godot,
        git: collect_git_provenance(&checkout.source),
        jobs: clean.workers,
        launches: clean.planned_launches,
        oracle_s: clean.oracle_s,
        capture_s: clean.capture_s,
        interrupted: clean.interrupted.clone(),
        run_root: Some(run_root.record.clone()),
        bevy: None,
        pairs: clean.verdicts.clone(),
    };
    let clean_path = write_receipt(&clean_receipt_dir, &clean_receipt).unwrap();
    let clean_json: Value = serde_json::from_str(&fs::read_to_string(clean_path).unwrap()).unwrap();
    assert_eq!(clean_json["interrupted"], Value::Null);
    assert_eq!(clean_json["launches"], 2);
    assert_eq!(clean_json["jobs"], 2);
    let groups: BTreeMap<&str, &str> = clean_json["pairs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            assert_eq!(entry["pass"], true);
            assert!(
                entry["capture_sha256"]
                    .as_str()
                    .is_some_and(|s| s.len() == 64)
            );
            (
                entry["pair"].as_str().unwrap(),
                entry["capture_group"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        groups,
        BTreeMap::from([
            ("ev-a", "ev-a"),
            ("ev-b", "ev-a"),
            ("tp-a", "tp-a"),
            ("tp-b", "tp-a"),
        ])
    );

    // One worker makes starting the camp launch proof that the event launch
    // has exited successfully. Interrupt the camp process after it writes its
    // PNGs. Those files alone cannot prove a successful capture.
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_bg = Arc::clone(&cancel);
    let marker_bg = second_running_marker.clone();
    let watcher = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if marker_bg.exists() {
                cancel_bg.store(true, Ordering::Release);
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });

    let mut cancel_env = inherited;
    cancel_env.insert("CANCEL_CAMP_LAUNCH".to_owned(), "1".to_owned());
    let partial_receipt_dir = checkout.dir.join("receipt-interrupted");
    let partial_cfg = ExecutionConfig::new(&checkout.dir, &partial_receipt_dir, 1, &flags)
        .with_display(DisplayMode::configured(":53"))
        .with_launch_timeout(LaunchTimeout::ScaledInProcess)
        .with_inherited_env(cancel_env)
        .with_cancel(cancel);
    let partial = execute_plan(&plan, &run_root, &godot, &partial_cfg).unwrap();
    watcher.join().unwrap();

    assert!(second_running_marker.exists());
    assert_eq!(
        fs::read_to_string(&launch_count_file)
            .unwrap()
            .lines()
            .count(),
        4
    );
    assert!(partial.interrupted.is_some());
    let partial_receipt = CertifyReceipt {
        backend: CaptureBackendKind::Godot,
        git: collect_git_provenance(&checkout.source),
        jobs: partial.workers,
        launches: partial.planned_launches,
        oracle_s: partial.oracle_s,
        capture_s: partial.capture_s,
        interrupted: partial.interrupted.clone(),
        run_root: Some(run_root.record.clone()),
        bevy: None,
        pairs: partial.verdicts.clone(),
    };
    let partial_path = write_receipt(&partial_receipt_dir, &partial_receipt).unwrap();
    let partial_json: Value =
        serde_json::from_str(&fs::read_to_string(partial_path).unwrap()).unwrap();
    assert!(partial_json["interrupted"].is_string());
    let by_name: BTreeMap<&str, &Value> = partial_json["pairs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry["pair"].as_str().unwrap(), entry))
        .collect();
    assert_eq!(by_name["ev-a"]["pass"], true);
    assert_eq!(by_name["ev-b"]["pass"], true);
    for pair in ["ev-a", "ev-b"] {
        assert_eq!(by_name[pair]["capture_sha256"], sha);
    }
    assert_eq!(by_name["tp-a"]["pass"], false);
    assert_eq!(by_name["tp-b"]["pass"], false);
    assert!(
        by_name["tp-a"]["error"]
            .as_str()
            .is_some_and(|e| e.contains("interrupted"))
    );
    assert!(
        by_name["tp-b"]["error"]
            .as_str()
            .is_some_and(|e| e.contains("interrupted"))
    );

    run_root.release().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn default_build_relinking_self_binary_still_hands_off_to_locked_capture() {
    // Regression test: `cargo build -p psiv-native-verify` unlinks and replaces
    // the running binary. The worker must use the new artifact even when
    // Linux reports the original /proc/self/exe path as deleted.
    let checkout = setup_checkout_with_version("certify-self-relink");
    let copied_bin = checkout.source.join("rust/target/debug/psiv-native-verify");
    crate::cargo_artifacts::copy_verifier(&copied_bin);

    let gate_log = checkout.dir.join("gate.log");
    let lock_file = checkout.dir.join("heavy.lock");
    let receipt = checkout.dir.join("receipt-relink");
    let fake_gate = setup_fake_gate(&checkout.dir, 2, &gate_log, &lock_file);
    let fake_godot = setup_fake_godot_version_only(&checkout.dir);

    // Fake cargo mimics `cargo build -p psiv-native-verify` unlinking and replacing the binary.
    let fake_cargo = checkout.dir.join("bin/fake-cargo-relink");
    write_executable(
        &fake_cargo,
        &format!(
            "#!/bin/sh\nset -eu\n\
             cp '{target}' '{target}.new'\n\
             chmod 755 '{target}.new'\n\
             mv -f '{target}.new' '{target}'\n{REPORT}",
            target = copied_bin.display()
        ),
    );

    let out = Command::new(&copied_bin)
        .args([
            "certify",
            "--backend",
            "godot",
            "--only",
            "title",
            "--no-oracle-regen",
            "--display",
            ":59",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
            "--cargo-bin",
            fake_cargo.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &fake_godot)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .expect("run copied psiv-native-verify");

    // Oracle frame is absent -> exit 1 with certify.json written (NOT exit 127 ENOENT on `(deleted)`).
    assert_eq!(
        out.status.code(),
        Some(1),
        "handoff after self-relink failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        receipt.join("certify.json").is_file(),
        "locked capture must have executed after self-relink"
    );
}
