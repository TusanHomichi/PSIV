//! End-to-end synthetic CLI tests for `psiv-native-verify flash-attack` (`#887`):
//! help, preflight refusals (exit 2), default build + extension lock + cargo
//! exit-code propagation, healthy run + run-root cleanup + receipt schema,
//! frozen inputs under mid-run mutations, negative controls (exit 1), exit
//! leaks (in-process and external), and stubborn process-group timeout cleanup.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use psiv_native_verify::certification::{
    GATE_BINARY_ENV, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV,
};
use psiv_native_verify::flash_attack::{
    DRIVER_RELATIVE_PATH, FlashAttackAction, RECEIPTS_RELATIVE_PATH, parse_flash_attack_args,
};
use serde_json::{Value, json};

use crate::cargo_artifacts::REPORT;
use crate::run_root_common::sorted_names;
#[cfg(target_os = "linux")]
use crate::signal_helpers::assert_lock_released;
use crate::{
    BIN, DRIVER_TEXT, FlashAttackFixture, assert_only_driver_psiv_env, read_receipt,
    setup_fake_cargo, wait_for_file, wait_for_pid_gone, write_executable,
};

fn lock_run_lines(gate_log: &Path) -> Vec<String> {
    fs::read_to_string(gate_log)
        .expect("read gate log")
        .lines()
        .filter(|line| line.starts_with("lock run "))
        .map(str::to_owned)
        .collect()
}

#[test]
fn cli_help_and_parser_never_invoke_cargo_or_tools() {
    let parsed = parse_flash_attack_args(&[
        "--no-build".to_owned(),
        "--case".to_owned(),
        "zoran=8a".to_owned(),
        "--case=extra=0x105".to_owned(),
        "--case-timeout".to_owned(),
        "45".to_owned(),
    ])
    .expect("parse flash-attack args");
    let FlashAttackAction::Run(args) = parsed else {
        panic!("expected Run action");
    };
    assert!(args.no_build);
    assert_eq!(args.case_timeout_secs, 45);
    assert_eq!(args.cases.len(), 2);
    assert_eq!(args.cases[0].name, "zoran");
    assert_eq!(args.cases[0].formation, 0x8A);
    assert_eq!(args.cases[1].name, "extra");
    assert_eq!(args.cases[1].formation, 0x105);

    let root_help = Command::new(BIN).arg("--help").output().expect("root help");
    assert!(root_help.status.success());
    assert!(
        String::from_utf8_lossy(&root_help.stdout)
            .contains("psiv-native-verify flash-attack [OPTIONS]")
    );

    let scratch = psiv_testkit::scratch_dir("flash-help-no-cargo");
    let fake_cargo = scratch.join("cargo");
    write_executable(
        &fake_cargo,
        "#!/bin/sh\necho unexpected cargo >&2\nexit 99\n",
    );
    let path_env = format!(
        "{}:{}",
        scratch.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let help = Command::new(BIN)
        .args(["flash-attack", "--help"])
        .env("PATH", path_env)
        .env_remove("PSIV_GODOT")
        .env_remove("PSIV_GATE_BINARY")
        .output()
        .expect("flash-attack --help");
    assert!(
        help.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&help.stderr)
    );
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("--no-build"));
    assert!(stdout.contains("--case NAME=FORMATION"));
}

#[test]
fn preflight_refusals_exit_two_before_build_or_lock() {
    let fixture = FlashAttackFixture::new("flash-preflight-refuse");

    // 1. CLI errors exit 2 without touching gate or cargo.
    for bad_args in [
        vec!["--unknown-flag"],
        vec!["positional"],
        vec!["--case", "missing-equals"],
        vec!["--case", "dup=12", "--case", "dup=13"],
        vec!["--case", "../escape=12"],
        vec!["--case-timeout", "0"],
    ] {
        let mut cmd = fixture.base_command();
        cmd.args(&bad_args);
        let out = cmd.output().expect("run bad cli args");
        assert_eq!(out.status.code(), Some(2), "{bad_args:?}");
    }
    assert!(!fixture.gate_log.exists(), "CLI error must not call gate");
    assert!(!fixture.cargo_log.exists(), "CLI error must not call cargo");

    // 2. Bad Godot version refuses with exit 2 before build/lock.
    let wrong_godot = fixture.checkout.dir.join("bin/wrong-godot");
    write_executable(
        &wrong_godot,
        "#!/bin/sh\nif [ \"${1:-}\" = '--version' ]; then echo '4.2.0.stable'; exit 0; fi\nexit 0\n",
    );
    let mut cmd = fixture.base_command();
    cmd.env("PSIV_GODOT", &wrong_godot);
    let out = cmd.output().expect("run wrong godot");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("flash attack: refused,"));
    assert!(!fixture.gate_log.exists());
    assert!(!fixture.cargo_log.exists());

    // 3. Non-executable --exit-leaks-bin refuses with exit 2.
    let bad_leaks = fixture.checkout.dir.join("not-executable-leaks");
    fs::write(&bad_leaks, "plain text").expect("write non-executable");
    let (out, _) = fixture.run_flash(
        "refused-leaks",
        &["--exit-leaks-bin", bad_leaks.to_str().unwrap()],
        &[],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(!fixture.gate_log.exists());

    // 4. Non-empty and symlink --receipt-dir refuse with exit 2.
    let non_empty = fixture.checkout.dir.join("existing-non-empty");
    fs::create_dir_all(&non_empty).expect("create non-empty receipt dir");
    fs::write(non_empty.join("stale.txt"), b"x").expect("write stale file");
    let mut cmd = fixture.base_command();
    cmd.args(["--no-build", "--receipt-dir", non_empty.to_str().unwrap()]);
    let out = cmd.output().expect("run non-empty receipt-dir");
    assert_eq!(out.status.code(), Some(2));

    let symlink_target = fixture.checkout.dir.join("sym-target");
    fs::create_dir_all(&symlink_target).expect("create symlink target");
    let symlink_receipt = fixture.checkout.dir.join("sym-receipt");
    std::os::unix::fs::symlink(&symlink_target, &symlink_receipt).expect("create symlink");
    let mut cmd = fixture.base_command();
    cmd.args([
        "--no-build",
        "--receipt-dir",
        symlink_receipt.to_str().unwrap(),
    ]);
    let out = cmd.output().expect("run symlink receipt-dir");
    assert_eq!(out.status.code(), Some(2));

    // 5. --internal-held-flash-attack without HEAVY_LOCK_HELD_ENV refuses with exit 2.
    let mut cmd = fixture.base_command();
    cmd.args(["--internal-held-flash-attack", "--no-build"]);
    let out = cmd.output().expect("run internal without held env");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains(HEAVY_LOCK_HELD_ENV));

    // 6. Missing or broken receipts JSON refuses with exit 2.
    let receipts_path = fixture.checkout.source.join(RECEIPTS_RELATIVE_PATH);
    let saved_receipts = fs::read(&receipts_path).expect("backup receipts");
    fs::write(&receipts_path, "{broken").expect("corrupt receipts");
    let (out, _) = fixture.run_flash("refused-bad-receipts", &[], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!fixture.gate_log.exists());
    fs::write(&receipts_path, saved_receipts).expect("restore receipts");

    // 7. Missing driver script refuses with exit 2.
    let driver_path = fixture.checkout.source.join(DRIVER_RELATIVE_PATH);
    let saved_driver = fs::read(&driver_path).expect("backup driver");
    fs::remove_file(&driver_path).expect("remove driver");
    let (out, _) = fixture.run_flash("refused-missing-driver", &[], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!fixture.gate_log.exists());
    fs::write(&driver_path, saved_driver).expect("restore driver");

    // 8. Missing extension library causes create_run_root refusal (exit 2).
    fs::remove_file(&fixture.checkout.library).expect("remove library");
    let (out, receipt) = fixture.run_flash("refused-missing-lib", &[], &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("flash attack: refused,"));
    assert!(!receipt.join(".driver").exists());
    #[cfg(target_os = "linux")]
    assert_lock_released(&fixture.lock_file);
}

#[test]
fn default_build_runs_under_extension_lock_and_propagates_cargo_exit_code() {
    let fixture = FlashAttackFixture::new("flash-build-lock");
    let receipt = fixture.checkout.dir.join("receipt-with-build");

    let mut cmd = fixture.base_command();
    cmd.arg("--receipt-dir")
        .arg(&receipt)
        .env("CARGO_TARGET_DIR", fixture.checkout.dir.join("elsewhere"));
    let out = cmd.output().expect("run default with build");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );

    let cargo_log = fs::read_to_string(&fixture.cargo_log).expect("read cargo log");
    assert_eq!(
        cargo_log.trim(),
        "build -p psiv-godot -p psiv-native-verify --manifest-path rust/Cargo.toml --target-dir rust/target --locked --message-format=json-render-diagnostics"
    );

    let gate_lines = lock_run_lines(&fixture.gate_log);
    assert_eq!(gate_lines.len(), 2, "{gate_lines:?}");
    assert!(
        gate_lines[0].starts_with("lock run --class extension -- "),
        "{}",
        gate_lines[0]
    );
    let built = fixture
        .checkout
        .source
        .canonicalize()
        .expect("canonicalize checkout")
        .join("rust/target/debug/psiv-native-verify");
    assert!(
        gate_lines[1].starts_with(&format!(
            "lock run --class godot --slots 1 -- {} flash-attack --internal-held-flash-attack",
            built.display()
        )),
        "{}",
        gate_lines[1]
    );
    #[cfg(target_os = "linux")]
    assert_lock_released(&fixture.lock_file);

    // Non-zero cargo exit code propagates directly without taking the godot lock.
    let failing_fixture = FlashAttackFixture::new("flash-build-fail");
    let fail_cargo = setup_fake_cargo(
        &failing_fixture.checkout.dir,
        &failing_fixture.cargo_log,
        101,
    );
    assert_eq!(fail_cargo, failing_fixture.cargo_bin);
    let fail_receipt = failing_fixture.checkout.dir.join("receipt-build-fail");
    let mut cmd = failing_fixture.base_command();
    cmd.arg("--receipt-dir").arg(&fail_receipt);
    let out = cmd.output().expect("run failing build");
    assert_eq!(
        out.status.code(),
        Some(101),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fs::read_to_string(&failing_fixture.cargo_log).unwrap(),
        cargo_log
    );
    assert!(!fail_receipt.exists());
    let gate_log = fs::read_to_string(&failing_fixture.gate_log).expect("read failing gate log");
    assert!(gate_log.contains("--class extension"));
    assert!(!gate_log.contains("--class godot"));
    #[cfg(target_os = "linux")]
    assert_lock_released(&failing_fixture.lock_file);
}

#[test]
fn missing_or_diverted_cargo_artifacts_refuse_before_godot_lock() {
    let fixture = FlashAttackFixture::new("flash-missing-cargo-artifacts");
    let worker = fixture
        .checkout
        .source
        .join("rust/target/debug/psiv-native-verify");
    let stale_ran = fixture.checkout.dir.join("stale-worker-ran");
    write_executable(
        &worker,
        &format!("#!/bin/sh\n: > '{}'\nexit 99\n", stale_ran.display()),
    );
    assert!(fixture.checkout.library.is_file());

    for (name, report) in [
        ("silent", String::new()),
        (
            "other-worker",
            REPORT.replace("debug/psiv-native-verify", "other/psiv-native-verify"),
        ),
        (
            "other-library",
            REPORT.replace("debug/libpsiv_godot", "other/libpsiv_godot"),
        ),
        (
            "other-package",
            REPORT.replace("psiv-godot/Cargo.toml", "psiv-frame/Cargo.toml"),
        ),
        (
            "incomplete",
            REPORT.lines().take(4).collect::<Vec<_>>().join("\n"),
        ),
    ] {
        let _ = fs::remove_file(&fixture.gate_log);
        write_executable(
            &fixture.cargo_bin,
            &format!("#!/bin/sh\nset -eu\n{report}\nexit 0\n"),
        );
        let receipt = fixture.checkout.dir.join(format!("receipt-{name}"));
        let out = fixture
            .base_command()
            .arg("--receipt-dir")
            .arg(&receipt)
            .output()
            .expect("run diverted cargo report");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{name}: {stderr}");
        assert!(
            stderr.contains("flash attack: refused,") && stderr.contains("Cargo"),
            "{name}: {stderr}"
        );
        assert!(!stale_ran.exists(), "{name}: stale worker executed");
        assert!(!receipt.exists(), "{name}: receipt created");
        let gate_log = fs::read_to_string(&fixture.gate_log).expect("read gate log");
        assert!(gate_log.contains("--class extension"), "{name}: {gate_log}");
        assert!(!gate_log.contains("--class godot"), "{name}: {gate_log}");
        #[cfg(target_os = "linux")]
        assert_lock_released(&fixture.lock_file);
    }

    // Valid Cargo JSON report still refuses if either expected artifact file is absent on disk.
    write_executable(
        &fixture.cargo_bin,
        &format!("#!/bin/sh\nset -eu\n{REPORT}\nexit 0\n"),
    );

    fs::remove_file(&worker).expect("remove built worker");
    let _ = fs::remove_file(&fixture.gate_log);
    let receipt_no_worker = fixture.checkout.dir.join("receipt-missing-worker");
    let out = fixture
        .base_command()
        .arg("--receipt-dir")
        .arg(&receipt_no_worker)
        .output()
        .expect("run missing worker artifact");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("Cargo") && stderr.contains("psiv-native-verify"),
        "{stderr}"
    );
    assert!(!receipt_no_worker.exists());
    let gate_log = fs::read_to_string(&fixture.gate_log).expect("read gate log");
    assert!(!gate_log.contains("--class godot"), "{gate_log}");
    #[cfg(target_os = "linux")]
    assert_lock_released(&fixture.lock_file);

    std::os::unix::fs::symlink(BIN, &worker).expect("restore worker symlink");
    fs::remove_file(&fixture.checkout.library).expect("remove built library");
    let _ = fs::remove_file(&fixture.gate_log);
    let receipt_no_lib = fixture.checkout.dir.join("receipt-missing-library");
    let out = fixture
        .base_command()
        .arg("--receipt-dir")
        .arg(&receipt_no_lib)
        .output()
        .expect("run missing library artifact");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("Cargo") && stderr.contains("psiv-godot"),
        "{stderr}"
    );
    assert!(!receipt_no_lib.exists());
    let gate_log = fs::read_to_string(&fixture.gate_log).expect("read gate log");
    assert!(!gate_log.contains("--class godot"), "{gate_log}");
    #[cfg(target_os = "linux")]
    assert_lock_released(&fixture.lock_file);
}

#[test]
fn healthy_default_run_holds_godot_slot_isolates_saves_releases_run_root_and_writes_receipt() {
    let fixture = FlashAttackFixture::new("flash-healthy");
    let trace_dir = fixture.checkout.dir.join("traces");
    let (out, receipt_dir) = fixture.run_flash(
        "receipt-pass",
        &[],
        &[
            ("FAKE_TRACE_DIR", trace_dir.display().to_string()),
            ("PSIV_DEBUG_CAMP", "1".to_owned()),
            ("PSIV_LOAD_SLOT", "2".to_owned()),
            ("PSIV_RUNTIME_PACK", "/wrong/pack".to_owned()),
            ("PSIV_AUTOSTART", "must-be-stripped".to_owned()),
            ("PSIV_RETAIL_PACE", "1".to_owned()),
            (
                "PSIV_SETTINGS",
                fixture
                    .checkout
                    .dir
                    .join("host-settings.json")
                    .display()
                    .to_string(),
            ),
            ("PSIV_CUSTOM_LEAK", "must-be-stripped".to_owned()),
        ],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );

    assert!(!fixture.cargo_log.exists(), "--no-build must skip cargo");
    let gate_log = fs::read_to_string(&fixture.gate_log).expect("gate log");
    assert!(gate_log.contains("lock run --class godot --slots 1 -- "));
    #[cfg(target_os = "linux")]
    assert_lock_released(&fixture.lock_file);
    assert!(stdout.contains("locusta    PASS formation 0x012 3 flash attacks,"));
    assert!(stdout.contains("sand-newt  PASS formation 0x013 3 flash attacks,"));
    assert!(stdout.contains("flash attack: 2/2 cases pass; receipt="));

    // Run root released (leaving only run-root.json) and frozen driver dir removed.
    assert_eq!(
        sorted_names(&receipt_dir.join("run-root")),
        vec!["run-root.json"]
    );
    assert!(!receipt_dir.join(".driver").exists());

    // Receipt JSON matches tools/verify_native_flash_attack.py schema.
    let receipt = read_receipt(&receipt_dir);
    assert!(receipt["candidate_sha"].as_str().is_some());
    assert!(receipt["short_sha"].as_str().is_some());
    assert_eq!(receipt["dirty"], json!(false));
    assert_eq!(receipt["attacks"], json!(3));
    assert!(receipt.get("interrupted").is_none());
    assert_eq!(
        receipt["run_root"]["library_sha256"],
        json!(fixture.library_sha256)
    );
    let cases = receipt["cases"].as_array().expect("cases array");
    assert_eq!(cases.len(), 2);
    assert_eq!(cases[0]["case"], json!("locusta"));
    assert_eq!(cases[0]["formation"], json!("0x012"));
    assert_eq!(cases[0]["godot_exit"], json!(0));
    assert_eq!(cases[0]["flash_attacks"], json!(3));
    assert_eq!(cases[0]["failures"], json!([]));
    assert_eq!(cases[0]["pass"], json!(true));
    assert_eq!(cases[1]["case"], json!("sand-newt"));
    assert_eq!(cases[1]["formation"], json!("0x013"));
    assert_eq!(cases[1]["pass"], json!(true));

    // Verify both cases saw isolated empty save dirs, run-root pack/project, headless flags,
    // and every inherited PSIV_* key stripped except the driver-built keys.
    for (formation, name) in [("12", "locusta"), ("13", "sand-newt")] {
        let trace: Value = serde_json::from_str(
            &fs::read_to_string(trace_dir.join(format!("formation-{formation}.json")))
                .expect("read trace"),
        )
        .expect("parse trace");
        let argv: Vec<&str> = trace["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        for flag in [
            "--path",
            "--headless",
            "--disable-render-loop",
            "--audio-driver",
            "Dummy",
            "--fixed-fps",
            "60",
            "--log-file",
            "--script",
        ] {
            assert!(argv.contains(&flag), "missing {flag} in {argv:?}");
        }
        let path_idx = argv.iter().position(|&a| a == "--path").unwrap();
        assert_eq!(
            argv[path_idx + 1],
            receipt_dir.join("run-root/godot").to_str().unwrap()
        );
        let env = trace["env"].as_object().unwrap();
        assert_only_driver_psiv_env(env);
        assert_eq!(env["PSIV_DEBUG_BATTLE_WINDOW"], json!("top"));
        assert_eq!(env["PSIV_DEBUG_BATTLE_FORMATION"], json!(formation));
        assert_eq!(env["PSIV_DEBUG_ROUTE"], json!("1"));
        assert_eq!(env["PSIV_FLASH_ATTACKS"], json!("3"));
        assert_eq!(
            env["PSIV_RUNTIME_PACK"],
            json!(receipt_dir.join("run-root/runtime-pack").to_str().unwrap())
        );
        assert_eq!(
            env["PSIV_SAVE_DIR"],
            json!(receipt_dir.join(format!("{name}-saves")).to_str().unwrap())
        );
        assert_eq!(trace["saves_before"], json!([]));
        assert_eq!(trace["driver_text"], json!(DRIVER_TEXT));
        assert_eq!(trace["pack_manifest"], json!("v1"));
        assert_eq!(trace["library_sha256"], json!(fixture.library_sha256));
    }
}

#[test]
fn frozen_inputs_survive_mid_run_mutations_to_checkout_library_pack_driver_and_receipts() {
    let fixture = FlashAttackFixture::new("flash-frozen-inputs");
    let trace_dir = fixture.checkout.dir.join("traces");
    let (out, receipt_dir) = fixture.run_flash(
        "receipt-frozen",
        &[],
        &[
            ("FAKE_TRACE_DIR", trace_dir.display().to_string()),
            ("FAKE_MUTATE_ON_FORMATION", "12".to_owned()),
            (
                "FAKE_MUTATE_CHECKOUT_ROOT",
                fixture.checkout.source.display().to_string(),
            ),
        ],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );

    // Confirm checkout files truly changed during case 1.
    assert!(
        fs::read_to_string(fixture.checkout.source.join(DRIVER_RELATIVE_PATH))
            .unwrap()
            .contains("mutated")
    );
    assert!(
        fs::read_to_string(fixture.checkout.source.join(RECEIPTS_RELATIVE_PATH))
            .unwrap()
            .contains("999")
    );
    assert_eq!(
        fs::read_to_string(fixture.checkout.source.join("runtime-pack/manifest.json")).unwrap(),
        "v2"
    );

    // Case 2 (sand-newt, formation 13) still observed the original frozen driver,
    // frozen pack manifest, frozen extension library, and passed against the
    // original frozen receipts set (containing enemy 56, not 999).
    let trace2: Value = serde_json::from_str(
        &fs::read_to_string(trace_dir.join("formation-13.json")).expect("read case 2 trace"),
    )
    .expect("parse case 2 trace");
    assert_eq!(trace2["driver_text"], json!(DRIVER_TEXT));
    assert_eq!(trace2["pack_manifest"], json!("v1"));
    assert_eq!(trace2["library_sha256"], json!(fixture.library_sha256));

    let receipt = read_receipt(&receipt_dir);
    assert_eq!(receipt["cases"][0]["pass"], json!(true));
    assert_eq!(receipt["cases"][1]["pass"], json!(true));
    assert_eq!(
        sorted_names(&receipt_dir.join("run-root")),
        vec!["run-root.json"]
    );
}

#[test]
fn negative_controls_exit_one_and_still_release_run_root_and_write_receipt() {
    let fixture = FlashAttackFixture::new("flash-negative-controls");

    // 1. Sheet enemy negative control (--case zoran=8a).
    let (out, r_sheet) = fixture.run_flash(
        "neg-sheet",
        &["--case", "zoran=8a"],
        &[("FAKE_REPORT_MODE", "sheet".to_owned())],
    );
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        sorted_names(&r_sheet.join("run-root")),
        vec!["run-root.json"]
    );
    let receipt = read_receipt(&r_sheet);
    assert_eq!(receipt["cases"][0]["case"], json!("zoran"));
    assert_eq!(receipt["cases"][0]["formation"], json!("0x08a"));
    assert_eq!(receipt["cases"][0]["pass"], json!(false));
    assert_eq!(receipt["cases"][0]["flash_attacks"], json!(0));
    let failures = receipt["cases"][0]["failures"].as_array().unwrap();
    assert!(failures.iter().any(|f| f == "0 flash attacks, not 3"));
    assert!(
        failures
            .iter()
            .any(|f| f.as_str().unwrap().contains("drew a sheet attack"))
    );

    // 2. Non-zero Godot exit code fails even when report itself passed.
    let (out, r_exit) = fixture.run_flash(
        "neg-exit",
        &["--case", "locusta=12"],
        &[("FAKE_EXIT_CODE", "7".to_owned())],
    );
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        sorted_names(&r_exit.join("run-root")),
        vec!["run-root.json"]
    );
    let receipt = read_receipt(&r_exit);
    assert_eq!(receipt["cases"][0]["godot_exit"], json!(7));
    assert_eq!(receipt["cases"][0]["pass"], json!(false));
    assert_eq!(receipt["cases"][0]["failures"], json!(["godot exited 7"]));

    // 3. Missing report fails with "no report (godot exit 0)".
    let (out, r_none) = fixture.run_flash(
        "neg-none",
        &["--case", "locusta=12"],
        &[("FAKE_REPORT_MODE", "none".to_owned())],
    );
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        sorted_names(&r_none.join("run-root")),
        vec!["run-root.json"]
    );
    let receipt = read_receipt(&r_none);
    assert_eq!(receipt["cases"][0]["pass"], json!(false));
    assert_eq!(
        receipt["cases"][0]["failures"],
        json!(["no report (godot exit 0)"])
    );

    // 4. Truncated JSON report names both the report file and run log.
    let (out, r_trunc) = fixture.run_flash(
        "neg-trunc",
        &["--case", "locusta=12"],
        &[("FAKE_REPORT_MODE", "truncated".to_owned())],
    );
    assert_eq!(out.status.code(), Some(1));
    let receipt = read_receipt(&r_trunc);
    assert_eq!(receipt["cases"][0]["pass"], json!(false));
    let msg = receipt["cases"][0]["failures"][0].as_str().unwrap();
    assert!(
        msg.contains("locusta-report.json is not valid JSON"),
        "{msg}"
    );
    assert!(msg.contains("locusta-run.log"), "{msg}");

    // 5. Non-object JSON report and symlink report fail closed.
    let (out, r_arr) = fixture.run_flash(
        "neg-array",
        &["--case", "locusta=12"],
        &[("FAKE_REPORT_MODE", "non_object".to_owned())],
    );
    assert_eq!(out.status.code(), Some(1));
    let receipt = read_receipt(&r_arr);
    assert_eq!(
        receipt["cases"][0]["failures"],
        json!(["report is not a JSON object"])
    );

    let (out, r_sym) = fixture.run_flash(
        "neg-symlink",
        &["--case", "locusta=12"],
        &[("FAKE_REPORT_MODE", "symlink".to_owned())],
    );
    assert_eq!(out.status.code(), Some(1));
    let receipt = read_receipt(&r_sym);
    assert!(
        receipt["cases"][0]["failures"][0]
            .as_str()
            .unwrap()
            .contains("symbolic link")
    );
}

#[test]
fn exit_leaks_in_process_and_external_binary_fail_case_with_exit_one() {
    let fixture = FlashAttackFixture::new("flash-exit-leaks");

    // In-process scan catches leak in *-run.log.
    let (out, r_run) = fixture.run_flash(
        "leak-run-log",
        &["--case", "locusta=12"],
        &[(
            "FAKE_RUN_LOG_TEXT",
            "ERROR: 1 ObjectDB instance was leaked at exit\n".to_owned(),
        )],
    );
    assert_eq!(out.status.code(), Some(1));
    let receipt = read_receipt(&r_run);
    assert_eq!(receipt["cases"][0]["pass"], json!(false));
    assert!(
        receipt["cases"][0]["failures"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f
                .as_str()
                .unwrap()
                .contains("ObjectDB instance was leaked at exit"))
    );

    // In-process scan catches leak in *-godot.log.
    let (out, r_godot) = fixture.run_flash(
        "leak-godot-log",
        &["--case", "locusta=12"],
        &[(
            "FAKE_GODOT_LOG_TEXT",
            "2 resources still in use at exit\n".to_owned(),
        )],
    );
    assert_eq!(out.status.code(), Some(1));
    let receipt = read_receipt(&r_godot);
    assert_eq!(receipt["cases"][0]["pass"], json!(false));
    assert!(
        receipt["cases"][0]["failures"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f
                .as_str()
                .unwrap()
                .contains("resources still in use at exit"))
    );

    // External --exit-leaks-bin override is honored.
    let fake_leaks = fixture.checkout.dir.join("bin/fake-exit-leaks");
    write_executable(
        &fake_leaks,
        "#!/bin/sh\necho 'synthetic external leak report'\nexit 1\n",
    );
    let (out, r_ext) = fixture.run_flash(
        "leak-external",
        &[
            "--case",
            "locusta=12",
            "--exit-leaks-bin",
            fake_leaks.to_str().unwrap(),
        ],
        &[],
    );
    assert_eq!(out.status.code(), Some(1));
    let receipt = read_receipt(&r_ext);
    assert_eq!(
        receipt["cases"][0]["failures"],
        json!(["synthetic external leak report"])
    );
}

#[test]
fn case_timeout_kills_stubborn_process_group_records_124_and_releases_run_root() {
    let fixture = FlashAttackFixture::new("flash-timeout");
    let grand_pid_file = fixture.checkout.dir.join("timeout-grand.pid");

    let (out, receipt_dir) = fixture.run_flash(
        "timeout-case",
        &["--case", "locusta=12", "--case-timeout", "1"],
        &[
            ("FAKE_STUBBORN", "1".to_owned()),
            ("FAKE_HOLD_FOREVER", "1".to_owned()),
            ("FAKE_REPORT_MODE", "none".to_owned()),
            ("FAKE_GRAND_PID_FILE", grand_pid_file.display().to_string()),
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        wait_for_file(&grand_pid_file, Duration::from_secs(2)),
        "stubborn grandchild pid file should exist"
    );
    let grand_pid: u32 = fs::read_to_string(&grand_pid_file)
        .expect("read grand pid")
        .trim()
        .parse()
        .expect("parse grand pid");
    assert!(
        wait_for_pid_gone(grand_pid, Duration::from_secs(5)),
        "stubborn grandchild pid {grand_pid} survived timeout cleanup"
    );

    assert_eq!(
        sorted_names(&receipt_dir.join("run-root")),
        vec!["run-root.json"]
    );
    assert!(!receipt_dir.join(".driver").exists());

    let receipt = read_receipt(&receipt_dir);
    assert_eq!(receipt["cases"][0]["godot_exit"], json!(124));
    assert_eq!(receipt["cases"][0]["pass"], json!(false));
    let failures: Vec<&str> = receipt["cases"][0]["failures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        failures.contains(&"no report (godot exit 124)"),
        "{failures:?}"
    );
    assert!(failures.contains(&"godot exited 124"), "{failures:?}");
}

#[test]
fn repeated_cargo_option_is_rejected_before_locking() {
    let fixture = FlashAttackFixture::new("flash-duplicate-option");
    let output = fixture
        .base_command()
        .arg("--cargo-bin")
        .arg(&fixture.cargo_bin)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("duplicate option --cargo-bin"));
    assert!(!fixture.gate_log.exists());
    assert!(!fixture.cargo_log.exists());
}

#[test]
fn no_build_skips_cargo_check_and_custom_cases_override_defaults() {
    let fixture = FlashAttackFixture::new("flash-no-build-custom");
    fs::remove_file(fixture.checkout.source.join("rust/Cargo.toml"))
        .expect("remove synthetic Cargo.toml");

    let build_refused = Command::new(BIN)
        .args([
            "flash-attack",
            "--root",
            fixture.checkout.source.to_str().unwrap(),
            "--gate-bin",
            fixture.gate_bin.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &fixture.godot_bin)
        .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .env_remove(HEAVY_LOCK_CLASS_ENV)
        .env_remove(HEAVY_LOCK_SLOTS_ENV)
        .env_remove(GATE_BINARY_ENV)
        .output()
        .expect("run default without Cargo.toml");
    assert_eq!(build_refused.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&build_refused.stderr).contains("missing Cargo manifest"));
    assert!(!fixture.gate_log.exists());

    let receipt_dir = fixture.checkout.dir.join("receipt-custom");
    let custom = Command::new(BIN)
        .args([
            "flash-attack",
            "--no-build",
            "--root",
            fixture.checkout.source.to_str().unwrap(),
            "--gate-bin",
            fixture.gate_bin.to_str().unwrap(),
            "--receipt-dir",
            receipt_dir.to_str().unwrap(),
            "--case",
            "alpha=12",
            "--case=beta=0x13",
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
        .env_remove(GATE_BINARY_ENV)
        .output()
        .expect("run --no-build with custom cases");
    let stdout = String::from_utf8_lossy(&custom.stdout);
    let stderr = String::from_utf8_lossy(&custom.stderr);
    assert_eq!(
        custom.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );

    let gate_lines = lock_run_lines(&fixture.gate_log);
    assert_eq!(gate_lines.len(), 1, "{gate_lines:?}");
    assert!(
        gate_lines[0].starts_with("lock run --class godot --slots 1 -- "),
        "{}",
        gate_lines[0]
    );
    #[cfg(target_os = "linux")]
    assert_lock_released(&fixture.lock_file);

    let receipt = read_receipt(&receipt_dir);
    let cases = receipt["cases"].as_array().expect("cases array");
    assert_eq!(cases.len(), 2);
    assert_eq!(cases[0]["case"], json!("alpha"));
    assert_eq!(cases[0]["formation"], json!("0x012"));
    assert_eq!(cases[0]["pass"], json!(true));
    assert_eq!(cases[1]["case"], json!("beta"));
    assert_eq!(cases[1]["formation"], json!("0x013"));
    assert_eq!(cases[1]["pass"], json!(true));
    assert!(receipt_dir.join("alpha-saves").is_dir());
    assert!(receipt_dir.join("beta-saves").is_dir());
    assert!(!receipt_dir.join("locusta-saves").exists());
    assert!(!receipt_dir.join("sand-newt-saves").exists());
}

#[test]
fn successful_external_gate_must_not_skip_the_worker() {
    let fx = FlashAttackFixture::new("flash-skipped-worker");
    // This helper can answer lock queries but never runs its command.
    write_executable(
        &fx.gate_bin,
        &format!(
            "#!/bin/sh\nif [ $# -eq 1 ]; then echo '{}'; fi\nexit 0\n",
            fx.lock_file.display()
        ),
    );
    let (result, dir) = fx.run_flash("skipped", &[], &[]);
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("worker"));
    assert!(!dir.join("receipt.json").exists());
}

#[test]
fn previous_case_cannot_provide_a_later_cases_report() {
    let fx = FlashAttackFixture::new("flash-stale-case");
    let (result, dir) = fx.run_flash("stale", &[], &[("FAKE_REPORT_MODE", "stale-next".into())]);
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    let receipt = read_receipt(&dir);
    assert_eq!(receipt["cases"][0]["pass"], true);
    let stale = &receipt["cases"][1];
    assert_eq!(stale["case"], "sand-newt");
    assert_eq!(stale["pass"], false);
    assert!(stale["godot_exit"].is_null());
    assert_eq!(stale["flash_attacks"], 0);
    assert!(stale["failures"].to_string().contains("already exists"));
    assert_eq!(sorted_names(&dir.join("run-root")), ["run-root.json"]);
}

#[test]
fn overflowing_formation_never_reaches_admission() {
    let fx = FlashAttackFixture::new("flash-overflow");
    let (result, dir) = fx.run_flash("overflow", &["--case", "overflow=10000"], &[]);
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("formation"));
    assert!(!dir.exists());
    assert!(!fx.gate_log.exists());
}

#[test]
fn skipped_helper_cannot_claim_a_concurrent_workers_matching_receipt() {
    let fx = FlashAttackFixture::new("flash-other-worker");
    let (out, passed) = fx.run_flash("passed", &[], &[]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let missing = fx.checkout.dir.join("no-worker");
    // Install a real passing receipt between the caller's freshness check
    // and its gate returning, without starting the requested worker.
    write_executable(
        &fx.gate_bin,
        &format!(
            r#"#!/bin/sh
set -eu
if [ "$#" -eq 1 ]; then echo '{}'; exit 0; fi
mkdir '{}'
cp '{}/receipt.json' '{}/receipt.json'
"#,
            fx.lock_file.display(),
            missing.display(),
            passed.display(),
            missing.display()
        ),
    );
    let (result, dir) = fx.run_flash("no-worker", &[], &[]);
    assert_eq!(read_receipt(&dir), read_receipt(&passed));
    assert_eq!(result.status.code(), Some(2), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stderr).contains("worker"));
}
