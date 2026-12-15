//! CLI parsing, help, preflight refusals (exit 2), extension build admission,
//! heavy-lock handoff, and production oracle contract checks for
//! `psiv-native-verify ending <staff|credits>` (`#887`).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use psiv_native_verify::certification::{
    GATE_BINARY_ENV, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV,
};
use psiv_native_verify::ending::{
    DEFAULT_NATIVE_TIMEOUT_SECS, EndingAction, EndingScene, parse_ending_args,
};

use crate::cargo_artifacts::REPORT;
#[cfg(target_os = "linux")]
use crate::signal_helpers::assert_lock_released;
use crate::{
    BIN, EndingFixture, lock_run_lines, setup_fake_cargo, sh_single_quote, write_executable,
};

#[test]
fn cli_parser_and_help_never_invoke_cargo_or_tools() {
    let parsed = parse_ending_args(&[
        "staff".to_owned(),
        "--no-build".to_owned(),
        "--native-timeout".to_owned(),
        "90".to_owned(),
        "--oracle-timeout=30".to_owned(),
        "--display".to_owned(),
        ":42".to_owned(),
        "--receipt-dir".to_owned(),
        "out/staff".to_owned(),
    ])
    .expect("parse ending staff args");
    let EndingAction::Run(args) = parsed else {
        panic!("expected Run action");
    };
    assert_eq!(args.scene, EndingScene::Staff);
    assert!(args.no_build);
    assert_eq!(args.native_timeout_secs, 90);
    assert_eq!(args.oracle_timeout_secs, Some(30));
    assert_eq!(args.display.as_deref(), Some(":42"));
    assert_eq!(args.receipt_dir, Some(PathBuf::from("out/staff")));

    let credits = parse_ending_args(&["--no-build".to_owned(), "credits".to_owned()])
        .expect("parse ending credits args");
    let EndingAction::Run(credits) = credits else {
        panic!("expected Run action");
    };
    assert_eq!(credits.scene, EndingScene::Credits);
    assert_eq!(credits.native_timeout_secs, DEFAULT_NATIVE_TIMEOUT_SECS);
    assert_eq!(EndingScene::Staff.output_env(), "PSIV_STAFF_OUTPUT");
    assert_eq!(EndingScene::Staff.quit_after(), 45_200);
    assert_eq!(EndingScene::Credits.output_env(), "PSIV_CREDITS_OUTPUT");
    assert_eq!(EndingScene::Credits.quit_after(), 62_200);

    // Root usage lists the single parameterized ending command.
    let root_help = Command::new(BIN).arg("--help").output().expect("root help");
    assert!(root_help.status.success());
    assert!(
        String::from_utf8_lossy(&root_help.stdout)
            .contains("psiv-native-verify ending <staff|credits> [OPTIONS]")
    );

    // Subcommand help works before or after scene and never runs cargo/godot/python.
    let scratch = psiv_testkit::scratch_dir("ending-help-no-tools");
    for tool in ["cargo", "godot", "Xvfb", "python3"] {
        write_executable(
            &scratch.join(tool),
            &format!("#!/bin/sh\necho unexpected {tool} >&2\nexit 99\n"),
        );
    }
    let path_env = format!(
        "{}:{}",
        scratch.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    for help_args in [
        &["ending", "--help"][..],
        &["ending", "staff", "--help"][..],
        &["ending", "credits", "-h"][..],
    ] {
        let out = Command::new(BIN)
            .args(help_args)
            .env("PATH", &path_env)
            .env_remove("PSIV_GODOT")
            .env_remove(GATE_BINARY_ENV)
            .output()
            .expect("run ending help");
        assert!(
            out.status.success(),
            "args={help_args:?} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("staff"));
        assert!(stdout.contains("credits"));
        assert!(stdout.contains("--no-build"));
    }
}

#[test]
fn cli_validation_errors_exit_two_without_touching_gate_or_cargo() {
    let fixture = EndingFixture::new("ending-cli-errors");

    for bad_args in [
        vec!["ending"],
        vec!["ending", "unknown"],
        vec!["ending", "staff", "credits"],
        vec!["ending", "staff", "--unknown-flag"],
        vec!["ending", "staff", "--no-build=1"],
        vec!["ending", "staff", "--native-timeout", "0"],
        vec!["ending", "staff", "--native-timeout", "abc"],
        vec![
            "ending",
            "staff",
            "--native-timeout",
            "10",
            "--native-timeout",
            "20",
        ],
        vec!["ending", "staff", "--oracle-timeout", "0"],
        vec!["ending", "staff", "--display", "not-a-display"],
        vec![
            "ending",
            "staff",
            "--display",
            ":5",
            "--xvfb-bin",
            "/bin/true",
        ],
        vec!["ending", "staff", "--receipt-dir", ""],
        vec![
            "ending",
            "staff",
            "--cargo-bin",
            "/bin/true",
            "--cargo-bin",
            "/bin/true",
        ],
    ] {
        let out = Command::new(BIN)
            .args(&bad_args)
            .env("PSIV_GODOT", &fixture.godot_bin)
            .output()
            .expect("run bad ending cli args");
        assert_eq!(out.status.code(), Some(2), "{bad_args:?}");
    }
    assert!(!fixture.gate_log.exists(), "CLI error must not call gate");
    assert!(!fixture.cargo_log.exists(), "CLI error must not call cargo");
}

#[test]
fn preflight_refusals_exit_two_before_build_or_lock() {
    let fixture = EndingFixture::new("ending-preflight-refusals");

    // 1. Bad Godot version refuses before build/lock.
    let wrong_godot = fixture.checkout.dir.join("bin/wrong-godot");
    write_executable(
        &wrong_godot,
        "#!/bin/sh\nif [ \"${1:-}\" = '--version' ]; then echo '4.2.0.stable'; exit 0; fi\nexit 0\n",
    );
    let out = fixture
        .base_command("staff")
        .env("PSIV_GODOT", &wrong_godot)
        .output()
        .expect("wrong godot");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("ending staff: refused,"));

    // 2. Non-executable tool overrides refuse before build/lock.
    let plain = fixture.checkout.dir.join("not-executable");
    fs::write(&plain, "plain text").expect("write non-executable");
    let plain_str = plain.to_str().unwrap();
    for extra in [
        &["--compare-bin", plain_str][..],
        &["--exit-leaks-bin", plain_str][..],
        &["--oracle-host", plain_str][..],
    ] {
        let (out, _) = fixture.run_ending("staff", "refused-tool", extra);
        assert_eq!(out.status.code(), Some(2), "{extra:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("ending staff: refused,"));
    }

    // 3. Non-empty and symlink receipt directories refuse before build/lock.
    let nonempty = fixture.checkout.dir.join("nonempty-receipt");
    fs::create_dir_all(&nonempty).expect("create nonempty");
    fs::write(nonempty.join("existing.txt"), "keep").expect("write existing");
    let out = fixture
        .base_command("credits")
        .args(["--no-build", "--receipt-dir", nonempty.to_str().unwrap()])
        .output()
        .expect("nonempty receipt");
    assert_eq!(out.status.code(), Some(2));

    let symlink_receipt_target = fixture.checkout.dir.join("sym-receipt-target");
    fs::create_dir_all(&symlink_receipt_target).expect("create symlink receipt target");
    let symlink_receipt = fixture.checkout.dir.join("sym-receipt");
    std::os::unix::fs::symlink(&symlink_receipt_target, &symlink_receipt)
        .expect("symlink receipt dir");
    let out = fixture
        .base_command("credits")
        .args([
            "--no-build",
            "--receipt-dir",
            symlink_receipt.to_str().unwrap(),
        ])
        .output()
        .expect("symlink receipt");
    assert_eq!(out.status.code(), Some(2));

    // 4. Symlink driver script refuses before build/lock.
    let target = fixture.checkout.dir.join("symlink-target");
    fs::write(&target, "# symlink target\n").expect("write target");
    let staff_driver = fixture.checkout.source.join(EndingScene::Staff.driver());
    fs::remove_file(&staff_driver).expect("remove driver");
    std::os::unix::fs::symlink(&target, &staff_driver).expect("symlink driver");
    let (out, _) = fixture.run_ending("staff", "refused-symlink-driver", &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("symbolic link"));

    // 5. Missing Cargo.toml without --no-build refuses before lock.
    fs::remove_file(fixture.checkout.source.join("rust/Cargo.toml")).expect("remove Cargo.toml");
    let out = fixture
        .base_command("credits")
        .output()
        .expect("missing cargo manifest");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Cargo manifest"));

    // 6. --internal-held-ending without PSIV_HEAVY_LOCK_HELD refuses with exit 2.
    let out = fixture
        .base_command("credits")
        .args(["--internal-held-ending", "--no-build"])
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .output()
        .expect("missing held lock env");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains(HEAVY_LOCK_HELD_ENV));

    assert!(!fixture.gate_log.exists(), "preflight must not call gate");
    assert!(!fixture.cargo_log.exists(), "preflight must not call cargo");
}

#[test]
fn default_build_runs_under_extension_lock_and_propagates_cargo_failure() {
    let fixture = EndingFixture::new("ending-build-failure");
    let failing_cargo_log = fixture.checkout.dir.join("failing-cargo.log");
    let failing_cargo = setup_fake_cargo(&fixture.checkout.dir, &failing_cargo_log, 101);

    let receipt = fixture.checkout.dir.join("build-fail-receipt");
    let out = Command::new(BIN)
        .args([
            "ending",
            "staff",
            "--root",
            fixture.checkout.source.to_str().unwrap(),
            "--gate-bin",
            fixture.gate_bin.to_str().unwrap(),
            "--xvfb-bin",
            fixture.xvfb_bin.to_str().unwrap(),
            "--cargo-bin",
            failing_cargo.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &fixture.godot_bin)
        .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
        .env("HOME", &fixture.checkout.home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", fixture.checkout.home.join("gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", &fixture.checkout.dir)
        .env("CARGO_TARGET_DIR", fixture.checkout.dir.join("elsewhere"))
        .env_remove(GATE_BINARY_ENV)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .env_remove(HEAVY_LOCK_CLASS_ENV)
        .env_remove(HEAVY_LOCK_SLOTS_ENV)
        .output()
        .expect("run failing build");
    assert_eq!(
        out.status.code(),
        Some(101),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    let gate_lines = lock_run_lines(&fixture.gate_log);
    assert_eq!(
        gate_lines.len(),
        1,
        "must not acquire godot lock after failed build: {gate_lines:?}"
    );
    assert!(
        gate_lines[0].starts_with("lock run --class extension -- "),
        "{}",
        gate_lines[0]
    );
    let cargo_line = fs::read_to_string(&failing_cargo_log).expect("read cargo.log");
    assert_eq!(
        cargo_line.trim(),
        "build -p psiv-godot -p psiv-compare -p psiv-native-verify --manifest-path rust/Cargo.toml --target-dir rust/target --locked --message-format=json-render-diagnostics"
    );
    assert!(
        !receipt.exists(),
        "failed build must not create receipt dir"
    );
    #[cfg(target_os = "linux")]
    assert_lock_released(&fixture.lock_file);
}

#[test]
fn missing_or_diverted_cargo_artifacts_refuse_before_godot_lock() {
    let fixture = EndingFixture::new("ending-missing-cargo-artifacts");
    let worker = fixture
        .checkout
        .source
        .join("rust/target/debug/psiv-native-verify");
    let stale_ran = fixture.checkout.dir.join("stale-worker-ran");
    write_executable(
        &worker,
        &format!(
            "#!/bin/sh\n: > {}\nexit 99\n",
            sh_single_quote(&stale_ran.to_string_lossy())
        ),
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
            .base_command("staff")
            .arg("--receipt-dir")
            .arg(&receipt)
            .output()
            .expect("run diverted cargo report");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{name}: {stderr}");
        assert!(
            stderr.contains("ending staff: refused,") && stderr.contains("Cargo"),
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
        .base_command("staff")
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
        .base_command("staff")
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
fn cli_oracle_contract_checks_args_and_rejects_mismatched_bytes_before_godot() {
    for (scene, expected_tape, expected_frames) in [
        (
            "staff",
            "oracle/tapes/47_ending_staff.tape",
            "42503,42525,42555,42945,42963,42966",
        ),
        (
            "credits",
            "oracle/tapes/48_ending_credits.tape",
            "43275,46000,51421,53108,53157,53216,53230,53242",
        ),
    ] {
        let fixture = EndingFixture::new(&format!("ending-cli-oracle-{scene}"));
        let oracle_args_log = fixture.checkout.dir.join("oracle-args.log");
        let godot_called = fixture.checkout.dir.join("godot-called");

        // Fake Godot records if it is ever launched beyond --version.
        let sentinel_godot = fixture.checkout.dir.join("bin/sentinel-godot");
        write_executable(
            &sentinel_godot,
            &format!(
                "#!/bin/sh\n\
                 if [ \"${{1:-}}\" = '--version' ]; then echo '4.7.1.stable'; exit 0; fi\n\
                 touch {called}\n\
                 exit 0\n",
                called = sh_single_quote(&godot_called.to_string_lossy()),
            ),
        );

        // Fake oracle host records its exact argv and dumps wrong synthetic bytes.
        let fake_oracle = fixture.checkout.dir.join("bin/fake-oracle");
        write_executable(
            &fake_oracle,
            &format!(
                "#!/bin/sh\n\
                 set -eu\n\
                 printf '%s\\n' \"$*\" > {log}\n\
                 out_dir=''\n\
                 frames=''\n\
                 while [ \"$#\" -gt 0 ]; do\n\
                   case \"$1\" in\n\
                     --dump-frames-dir) out_dir=\"$2\"; shift 2 ;;\n\
                     --dump-frames) frames=\"$2\"; shift 2 ;;\n\
                     *) shift ;;\n\
                   esac\n\
                 done\n\
                 old_ifs=\"$IFS\"; IFS=','\n\
                 for f in $frames; do\n\
                   printf 'not-retail-frame-%s' \"$f\" > \"$out_dir/frame_${{f}}.png\"\n\
                 done\n\
                 IFS=\"$old_ifs\"\n",
                log = sh_single_quote(&oracle_args_log.to_string_lossy()),
            ),
        );

        let receipt = fixture.checkout.dir.join("oracle-mismatch-receipt");
        let out = fixture
            .base_command(scene)
            .env("PSIV_GODOT", &sentinel_godot)
            .env("CARGO_TARGET_DIR", fixture.checkout.dir.join("elsewhere"))
            .args([
                "--receipt-dir",
                receipt.to_str().unwrap(),
                "--oracle-host",
                fake_oracle.to_str().unwrap(),
            ])
            .output()
            .expect("run ending with mismatched oracle");
        assert_eq!(
            out.status.code(),
            Some(1),
            "scene={scene} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("oracle identity changed"),
            "scene={scene} stderr={stderr}"
        );
        assert!(
            !godot_called.exists(),
            "oracle mismatch must fail before Godot starts"
        );
        assert!(
            !receipt.join("receipt.json").exists(),
            "failed run must not write receipt.json"
        );
        assert!(
            !receipt.join(".driver").exists(),
            "frozen driver guard must clean up on oracle failure"
        );

        let cargo_line = fs::read_to_string(&fixture.cargo_log).expect("read cargo.log");
        assert_eq!(
            cargo_line.trim(),
            "build -p psiv-godot -p psiv-compare -p psiv-native-verify --manifest-path rust/Cargo.toml --target-dir rust/target --locked --message-format=json-render-diagnostics"
        );

        // Verify both locks (extension build + godot slot 1) were taken in order,
        // handing off to the built verifier beside the snapshotted extension.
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
                "lock run --class godot --slots 1 -- {} ending {scene} --internal-held-ending --no-build",
                built.display()
            )),
            "{}",
            gate_lines[1]
        );
        #[cfg(target_os = "linux")]
        assert_lock_released(&fixture.lock_file);

        // Verify exact oracle host arguments.
        let oracle_args = fs::read_to_string(&oracle_args_log).expect("read oracle args");
        assert!(oracle_args.contains("--core oracle/core/genesis_plus_gx_libretro.so"));
        assert!(oracle_args.contains("--rom Phantasy Star IV (USA).md"));
        assert!(oracle_args.contains("--map oracle/ram_map.tsv"));
        assert!(oracle_args.contains(&format!("--tape {expected_tape}")));
        assert!(oracle_args.contains("--out /dev/null"));
        assert!(oracle_args.contains(&format!("--dump-frames {expected_frames}")));
        assert!(oracle_args.contains("--ram-patch 7200:FFFFECA8:8021"));
        assert!(oracle_args.contains("--ram-patch 7200:FFFFEC20:000C"));
    }
}
