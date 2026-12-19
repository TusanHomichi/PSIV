//! CLI parsing, help, preflight refusals (exit 2), extension build admission,
//! heavy-lock handoff, and production oracle contract checks for
//! `psiv-native-verify ending <staff|credits>` (`#887`).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use psiv_native_verify::certification::{
    BEVY_HOST_ENV, GATE_BINARY_ENV, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV,
};
use psiv_native_verify::ending::{
    DEFAULT_NATIVE_TIMEOUT_SECS, EndingAction, EndingScene, parse_ending_args,
};

#[cfg(target_os = "linux")]
use crate::signal_helpers::assert_lock_released;
use crate::{BIN, EndingFixture, lock_run_lines, sh_single_quote, write_executable};

#[test]
fn cli_parser_and_help_never_invoke_cargo_or_tools() {
    let parsed = parse_ending_args(&[
        "staff".to_owned(),
        "--no-build".to_owned(),
        "--native-timeout".to_owned(),
        "90".to_owned(),
        "--oracle-timeout=30".to_owned(),
        "--bevy-host".to_owned(),
        "/tmp/host".to_owned(),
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
    assert_eq!(args.bevy_host, Some(PathBuf::from("/tmp/host")));
    assert_eq!(args.receipt_dir, Some(PathBuf::from("out/staff")));

    let credits = parse_ending_args(&["--no-build".to_owned(), "credits".to_owned()])
        .expect("parse ending credits args");
    let EndingAction::Run(credits) = credits else {
        panic!("expected Run action");
    };
    assert_eq!(credits.scene, EndingScene::Credits);
    assert_eq!(credits.native_timeout_secs, DEFAULT_NATIVE_TIMEOUT_SECS);
    assert_eq!(EndingScene::Staff.as_str(), "staff");
    assert_eq!(EndingScene::Credits.as_str(), "credits");

    // Root usage lists the single parameterized ending command.
    let root_help = Command::new(BIN).arg("--help").output().expect("root help");
    assert!(root_help.status.success());
    assert!(
        String::from_utf8_lossy(&root_help.stdout)
            .contains("psiv-native-verify ending <staff|credits> [OPTIONS]")
    );

    // Subcommand help works before or after scene and never runs cargo/python.
    let scratch = psiv_testkit::scratch_dir("ending-help-no-tools");
    for tool in ["cargo", "python3"] {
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
            .env_remove(BEVY_HOST_ENV)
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
fn cli_validation_errors_exit_two_without_touching_gate() {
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
        vec!["ending", "staff", "--display", ":5"],
        vec!["ending", "staff", "--xvfb-bin", "/bin/true"],
        vec!["ending", "staff", "--exit-leaks-bin", "/bin/true"],
        vec!["ending", "staff", "--cargo-bin", "/bin/true"],
        vec!["ending", "staff", "--backend", "godot"],
        vec!["ending", "staff", "--receipt-dir", ""],
    ] {
        let out = Command::new(BIN)
            .args(&bad_args)
            .output()
            .expect("run bad ending cli args");
        assert_eq!(out.status.code(), Some(2), "{bad_args:?}");
    }
    assert!(!fixture.gate_log.exists(), "CLI error must not call gate");
}

#[test]
fn preflight_refusals_exit_two_before_lock() {
    let fixture = EndingFixture::new("ending-preflight-refusals");

    // 1. Non-executable tool overrides refuse before lock.
    let plain = fixture.checkout.dir.join("not-executable");
    fs::write(&plain, "plain text").expect("write non-executable");
    let plain_str = plain.to_str().unwrap();
    for extra in [
        &["--compare-bin", plain_str][..],
        &["--oracle-host", plain_str][..],
    ] {
        let (out, _) = fixture.run_ending("staff", "refused-tool", extra);
        assert_eq!(out.status.code(), Some(2), "{extra:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("ending staff: refused,"));
    }

    // 2. Non-empty and symlink receipt directories refuse before lock.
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

    // 3. --internal-held-ending without PSIV_HEAVY_LOCK_HELD refuses with exit 2.
    let out = fixture
        .base_command("credits")
        .args(["--internal-held-ending", "--no-build"])
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .output()
        .expect("missing held lock env");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains(HEAVY_LOCK_HELD_ENV));

    assert!(!fixture.gate_log.exists(), "preflight must not call gate");
}

#[test]
fn cli_oracle_contract_checks_args_and_rejects_mismatched_bytes_before_bevy() {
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
        let host_called = fixture.checkout.dir.join("host-called");

        let sentinel_host = fixture.checkout.dir.join("bin/sentinel-host");
        write_executable(
            &sentinel_host,
            &format!(
                "#!/bin/sh\ntouch {}\nexit 0\n",
                sh_single_quote(&host_called.to_string_lossy()),
            ),
        );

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
            .env(BEVY_HOST_ENV, &sentinel_host)
            .args([
                "--no-build",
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
            !host_called.exists(),
            "oracle mismatch must fail before Bevy starts"
        );
        assert!(
            !receipt.join("receipt.json").exists(),
            "failed run must not write receipt.json"
        );

        let gate_lines = lock_run_lines(&fixture.gate_log);
        assert_eq!(gate_lines.len(), 1, "{gate_lines:?}");
        assert!(
            gate_lines[0].contains("lock run --class capture --slots 1 -- "),
            "{}",
            gate_lines[0]
        );
        #[cfg(target_os = "linux")]
        assert_lock_released(&fixture.lock_file);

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

#[test]
fn ending_default_host_auto_builds_under_extension_lock() {
    let fixture = EndingFixture::new("ending-auto-build");
    let scratch = fixture.checkout.dir.canonicalize().unwrap();
    let root = fixture.checkout.source.canonicalize().unwrap();
    let manifest = root.join("bevy/Cargo.toml");
    let target_dir = scratch.join("bevy-target");
    let cargo_log = scratch.join("cargo.log");
    let cargo = scratch.join("bin/cargo");
    write_executable(
        &cargo,
        &format!(
            "#!/bin/sh\nset -eu\nprintf '%s\\n' \"$*\" >> '{log}'\n\
             target=''\nprev=''\nfor arg in \"$@\"; do\n\
               if [ \"$prev\" = '--target-dir' ]; then target=\"$arg\"; fi\n\
               prev=\"$arg\"\n\
             done\n\
             mkdir -p \"$target/debug\"\n\
             host=\"$target/debug/psiv-bevy-capture\"\n\
             printf '#!/bin/sh\\nexit 1\\n' > \"$host\"\n\
             chmod 755 \"$host\"\n\
             printf '{{\"reason\":\"compiler-artifact\",\"manifest_path\":\"{manifest}\",\"target\":{{\"name\":\"psiv-bevy-capture\"}},\"executable\":\"%s\"}}\\n' \"$host\"\n\
             printf '{{\"reason\":\"build-finished\",\"success\":true}}\\n'\n",
            log = cargo_log.display(),
            manifest = manifest.display(),
        ),
    );
    let path_env = format!(
        "{}:{}",
        scratch.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let fake_oracle = scratch.join("bin/fake-oracle");
    write_executable(&fake_oracle, "#!/bin/sh\nexit 7\n");
    let receipt = scratch.join("receipt-auto");

    let out = Command::new(BIN)
        .args([
            "ending",
            "staff",
            "--root",
            root.to_str().unwrap(),
            "--gate-bin",
            fixture.gate_bin.to_str().unwrap(),
            "--oracle-host",
            fake_oracle.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
        ])
        .env("PATH", &path_env)
        .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
        .env("PSIV_BEVY_TARGET_DIR", &target_dir)
        .env("HOME", &fixture.checkout.home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", fixture.checkout.home.join("gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", &scratch)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove(BEVY_HOST_ENV)
        .env_remove(GATE_BINARY_ENV)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .env_remove(HEAVY_LOCK_CLASS_ENV)
        .env_remove(HEAVY_LOCK_SLOTS_ENV)
        .output()
        .expect("run ending auto build");
    assert_eq!(
        out.status.code(),
        Some(1),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let gate_lines = lock_run_lines(&fixture.gate_log);
    assert_eq!(gate_lines.len(), 2, "{gate_lines:?}");
    assert!(
        gate_lines[0].starts_with("lock run --class extension -- "),
        "{}",
        gate_lines[0]
    );
    assert!(
        gate_lines[1].starts_with("lock run --class capture --slots 1 -- "),
        "{}",
        gate_lines[1]
    );
    let cargo_calls = fs::read_to_string(&cargo_log).unwrap();
    assert!(
        cargo_calls.contains("--bin psiv-bevy-capture"),
        "{cargo_calls}"
    );
    #[cfg(target_os = "linux")]
    assert_lock_released(&fixture.lock_file);
}
