#![cfg(unix)]
//! Hermetic CLI, error-handling, outer-admission, provenance, receipt, and
//! `PR_SET_PDEATHSIG` trampoline tests for `psiv-native-verify certify` (`#887`).
//!
//! Zero real Godot, Xvfb, ROM, or oracle host runs: every external tool is a
//! small synthetic shell script inside a per-test scratch directory.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, UNIX_EPOCH};

use psiv_native_verify::certification::{
    CERTIFY_USAGE, CertifyAction, GATE_BINARY_ENV, HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV,
    HEAVY_LOCK_SLOTS_ENV, ORACLE_HOST_ENV, OracleOption, PAIRS, PDEATHSIG_SUBCOMMAND, ProgressMode,
    collect_git_provenance, display_path, list_line, parse_certify_args, receipt_dir, utc_stamp,
};
use psiv_native_verify::godot::VERSION_FILE;
use serde_json::Value;

use crate::cargo_artifacts::REPORT;
use crate::run_root_common::Checkout;

pub(crate) const BIN: &str = env!("CARGO_BIN_EXE_psiv-native-verify");

pub(crate) fn write_executable(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create executable parent dir");
    }
    fs::write(path, body).expect("write executable script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

pub(crate) fn setup_fake_godot(dir: &Path, name: &str, version_output: &str) -> PathBuf {
    let bin = dir.join("bin").join(name);
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             if [ \"${{1:-}}\" = \"--version\" ]; then\n\
               echo '{version_output}'\n\
               exit 0\n\
             fi\n\
             exit 0\n"
        ),
    );
    bin
}

pub(crate) fn setup_fake_gate(
    dir: &Path,
    slots: usize,
    log_file: &Path,
    lock_file: &Path,
) -> PathBuf {
    let bin = dir.join("bin/fake-psiv-gate");
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$*\" >> '{log}'\n\
             if [ \"$1\" != \"lock\" ]; then\n\
               echo \"unexpected subcommand: $1\" >&2\n\
               exit 2\n\
             fi\n\
             shift\n\
             if [ \"$#\" -eq 0 ]; then\n\
               printf '%s\\n' '{lock}'\n\
               exit 0\n\
             fi\n\
             case \"$1\" in\n\
               slots)\n\
                 printf '%s\\n' '{slots}'\n\
                 exit 0\n\
                 ;;\n\
               run)\n\
                 shift\n\
                 cls=''\n\
                 req_slots='1'\n\
                 while [ \"$#\" -gt 0 ]; do\n\
                   case \"$1\" in\n\
                     --class) cls=\"$2\"; shift 2 ;;\n\
                     --slots) req_slots=\"$2\"; shift 2 ;;\n\
                     --) shift; break ;;\n\
                     *) echo \"unexpected lock run flag: $1\" >&2; exit 2 ;;\n\
                   esac\n\
                 done\n\
                 export PSIV_HEAVY_LOCK_HELD='{lock}'\n\
                 export PSIV_HEAVY_LOCK_CLASS=\"$cls\"\n\
                 export PSIV_HEAVY_LOCK_SLOTS=\"$req_slots\"\n\
                 exec \"$@\"\n\
                 ;;\n\
               *)\n\
                 echo \"unknown lock action: $1\" >&2\n\
                 exit 2\n\
                 ;;\n\
             esac\n",
            log = log_file.display(),
            lock = lock_file.display(),
            slots = slots,
        ),
    );
    bin
}

fn setup_fake_cargo(dir: &Path, log_file: &Path, exit_code: i32) -> PathBuf {
    let bin = dir.join("bin/fake-cargo");
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\nset -eu\n\
             printf '%s\\n' \"$*\" >> '{}'\n\
             ln -s '{BIN}' rust/target/debug/psiv-native-verify\n\
             {REPORT}\n\
             exit {exit_code}\n",
            log_file.display()
        ),
    );
    bin
}

fn setup_fake_xvfb(dir: &Path) -> PathBuf {
    let bin = dir.join("bin/fake-xvfb");
    write_executable(
        &bin,
        "#!/bin/sh\n\
         set -eu\n\
         fd=''\n\
         while [ \"$#\" -gt 0 ]; do\n\
           if [ \"$1\" = '-displayfd' ]; then\n\
             fd=\"$2\"\n\
             shift 2\n\
           else\n\
             shift\n\
           fi\n\
         done\n\
         printf '88\\n' > \"/proc/self/fd/$fd\"\n\
         trap 'exit 0' TERM INT\n\
         sleep 60 &\n\
         wait $!\n",
    );
    bin
}

pub(crate) fn setup_checkout_with_version(label: &str) -> Checkout {
    let checkout = Checkout::new(label);
    fs::write(checkout.source.join(VERSION_FILE), "4.7.1\n").expect("write .godot-version");
    fs::create_dir_all(checkout.source.join("rust")).expect("create rust dir");
    fs::write(checkout.source.join("rust/Cargo.toml"), "[workspace]\n").expect("write Cargo.toml");
    checkout.git(&["config", "user.name", "Test User"]);
    checkout.git(&["config", "user.email", "test@example.invalid"]);
    checkout.git(&[
        "add",
        ".godot-version",
        "godot/project.godot",
        "godot/psiv.gdextension",
        "rust/Cargo.toml",
    ]);
    checkout.git(&["commit", "-q", "-m", "init"]);
    checkout
}

fn run_bin(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run psiv-native-verify")
}

#[test]
fn help_flags_exit_zero_and_describe_certify_cli() {
    let root_help = run_bin(&["--help"]);
    assert!(root_help.status.success());
    let root_stdout = String::from_utf8_lossy(&root_help.stdout);
    assert!(root_stdout.contains("psiv-native-verify certify [OPTIONS]"));

    for flag in ["-h", "--help"] {
        let output = run_bin(&["certify", flag]);
        assert_eq!(output.status.code(), Some(0), "{flag}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(stdout.trim_end(), CERTIFY_USAGE);
        for expected in [
            "--no-build",
            "--jobs",
            "--only",
            "--list",
            "--progress",
            "--oracle-host",
            "--no-oracle-regen",
            "--gate-bin",
        ] {
            assert!(stdout.contains(expected), "{flag}: missing {expected}");
        }
    }
}

#[test]
fn list_mode_matches_certified_pairs_without_requiring_tools() {
    let output = Command::new(BIN)
        .args(["certify", "--list"])
        .env_clear()
        .env("PATH", "")
        .stdin(Stdio::null())
        .output()
        .expect("run certify --list");
    assert_eq!(output.status.code(), Some(0));
    let lines: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::to_owned)
        .collect();
    let expected: Vec<String> = PAIRS
        .iter()
        .map(|pair| list_line(pair).expect("format pair"))
        .collect();
    assert_eq!(lines, expected);
    assert_eq!(lines.len(), 62);
}

#[test]
fn list_with_only_filters_in_table_order_and_rejects_unknown_pairs() {
    let filtered = run_bin(&["certify", "--list", "--only", "camp-root", "title"]);
    assert_eq!(filtered.status.code(), Some(0));
    let lines: Vec<&str> = std::str::from_utf8(&filtered.stdout)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with("title: "));
    assert!(lines[1].starts_with("camp-root: "));

    for bad in [
        &["certify", "--list", "--only", "not-a-pair"][..],
        &["certify", "--only", "not-a-pair"][..],
        &["certify", "--only", "title", "not-a-pair"][..],
    ] {
        let output = run_bin(bad);
        assert_eq!(output.status.code(), Some(2), "{bad:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("not-a-pair"), "{bad:?}: {stderr}");
    }
}

#[test]
fn cli_parser_handles_typed_flags_and_rejects_invalid_combinations() {
    let args = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();

    assert_eq!(parse_certify_args(&args(&["-h"])), Ok(CertifyAction::Help));
    assert_eq!(
        parse_certify_args(&args(&["--list"])),
        Ok(CertifyAction::List { only: Vec::new() })
    );

    let CertifyAction::Run(parsed) = parse_certify_args(&args(&[
        "--backend",
        "godot",
        "--no-build",
        "--jobs=2",
        "--only",
        "title",
        "camp-root",
        "--progress",
        "--oracle-host=/tmp/host",
        "--oracle-timeout",
        "45",
        "--display",
        ":10,:11",
    ]))
    .expect("valid flags") else {
        panic!("expected Run");
    };
    assert_eq!(
        parsed.backend,
        psiv_native_verify::certification::CaptureBackendKind::Godot
    );
    assert!(parsed.no_build);
    assert_eq!(parsed.jobs, Some(2));
    assert_eq!(parsed.only, vec!["title", "camp-root"]);
    assert_eq!(parsed.progress, ProgressMode::Verbose);
    assert_eq!(
        parsed.oracle,
        OracleOption::HostCommand(PathBuf::from("/tmp/host"))
    );
    assert_eq!(parsed.oracle_timeout, Some(Duration::from_secs(45)));
    assert_eq!(parsed.displays, vec![":10", ":11"]);

    // Legacy `--build` still parses cleanly for the explicit Godot backend.
    let CertifyAction::Run(legacy) =
        parse_certify_args(&args(&["--backend", "godot", "--build"])).expect("legacy --build")
    else {
        panic!("expected Run");
    };
    assert!(!legacy.no_build);

    // Invalid flags and combinations fail closed.
    for bad in [
        &["--unknown"][..],
        &["positional"][..],
        &["--jobs"][..],
        &["--jobs", "0"][..],
        &["--jobs", "abc"][..],
        &["--jobs", "1", "--jobs", "2"][..],
        &["--only"][..],
        &["--only", "--no-build"][..],
        &["--build"][..],
        &["--no-build", "--build"][..],
        &["--progress=bogus"][..],
        &["--progress", "--quiet"][..],
        &["--oracle-host", "/a", "--no-oracle-regen"][..],
        &["--oracle-timeout", "0"][..],
        &["--display", "bad-display"][..],
        &["--display", ":1", "--xvfb-bin", "/bin/true"][..],
    ] {
        assert!(parse_certify_args(&args(bad)).is_err(), "{bad:?}");
        let output = run_bin(&[&["certify"], bad].concat());
        assert_eq!(output.status.code(), Some(2), "{bad:?}");
    }
}

#[test]
fn missing_tools_and_slot_cap_violations_are_refused_before_any_lock() {
    let checkout = setup_checkout_with_version("certify-cli-missing-tools");
    let gate_log = checkout.dir.join("gate.log");
    let lock_file = checkout.dir.join("heavy.lock");
    let fake_gate = setup_fake_gate(&checkout.dir, 2, &gate_log, &lock_file);
    let good_godot = setup_fake_godot(
        &checkout.dir,
        "fake-godot-good",
        "4.7.1.stable.official.synthetic",
    );
    let wrong_godot = setup_fake_godot(
        &checkout.dir,
        "fake-godot-wrong",
        "4.6.1.stable.official.synthetic",
    );
    let fake_xvfb = setup_fake_xvfb(&checkout.dir);

    // 1. Missing Godot (refused before touching psiv-gate).
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--only",
            "title",
            "--root",
            checkout.source.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
            "--xvfb-bin",
            fake_xvfb.to_str().unwrap(),
        ])
        .env_remove("PSIV_GODOT")
        .env("PATH", "")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("certify: refused, no Godot"));
    assert!(
        !gate_log.exists(),
        "must not invoke gate before Godot check"
    );

    // 2. Wrong Godot version (refused before touching psiv-gate).
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--only",
            "title",
            "--root",
            checkout.source.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
            "--xvfb-bin",
            fake_xvfb.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &wrong_godot)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("PSIV needs 4.7.1"));
    assert!(!gate_log.exists(), "must not invoke gate on wrong Godot");

    // 3. Missing psiv-gate override.
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--only",
            "title",
            "--root",
            checkout.source.to_str().unwrap(),
            "--xvfb-bin",
            fake_xvfb.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &good_godot)
        .env(GATE_BINARY_ENV, checkout.dir.join("missing-gate"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("PSIV_GATE_BINARY"));

    // 4. Missing Xvfb on empty PATH (no --display, no --xvfb-bin).
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--only",
            "title",
            "--root",
            checkout.source.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &good_godot)
        .env("PATH", "")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("Xvfb"));
    assert!(!gate_log.exists(), "must not invoke gate when Xvfb missing");

    // 5. Missing cargo when build is enabled (default).
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--only",
            "title",
            "--root",
            checkout.source.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
            "--xvfb-bin",
            fake_xvfb.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &good_godot)
        .env("PATH", "")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cargo"));

    // 6. Missing explicit --oracle-host / --compare-bin / --exit-leaks-bin.
    for flag in ["--oracle-host", "--compare-bin", "--exit-leaks-bin"] {
        let out = Command::new(BIN)
            .args([
                "certify",
                "--backend",
                "godot",
                "--no-build",
                "--only",
                "title",
                "--root",
                checkout.source.to_str().unwrap(),
                "--gate-bin",
                fake_gate.to_str().unwrap(),
                "--xvfb-bin",
                fake_xvfb.to_str().unwrap(),
                flag,
                checkout.dir.join("missing-tool").to_str().unwrap(),
            ])
            .env("PSIV_GODOT", &good_godot)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{flag}");
        assert!(String::from_utf8_lossy(&out.stderr).contains(flag));
    }

    // 7. --jobs exceeding slot cap (fake gate reports 2 slots; request 3 -> refused before lock run).
    let _ = fs::remove_file(&gate_log);
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--jobs",
            "3",
            "--only",
            "title",
            "--root",
            checkout.source.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
            "--xvfb-bin",
            fake_xvfb.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &good_godot)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("slot cap is 2"));
    let log_text = fs::read_to_string(&gate_log).unwrap();
    assert!(log_text.contains("lock slots"));
    assert!(
        !log_text.contains("lock run"),
        "must not acquire lock: {log_text}"
    );

    // 8. --internal-held-capture without PSIV_HEAVY_LOCK_HELD fails closed.
    let out = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--internal-held-capture",
            "--no-build",
            "--only",
            "title",
            "--root",
            checkout.source.to_str().unwrap(),
        ])
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains(HEAVY_LOCK_HELD_ENV));
}

#[test]
fn outer_admission_builds_under_extension_lock_and_writes_certify_receipt() {
    let checkout = setup_checkout_with_version("certify-cli-e2e-build");
    let gate_log = checkout.dir.join("gate.log");
    let cargo_log = checkout.dir.join("cargo.log");
    let lock_file = checkout.dir.join("heavy.lock");
    // The launcher resolves the repository root before constructing the
    // child command. Use that spelling for the relative-receipt contract
    // even when TMPDIR itself is a symlink.
    let root = checkout.source.canonicalize().unwrap();
    let receipt = root.join("build/certify/synthetic-receipt");

    let fake_gate = setup_fake_gate(&checkout.dir, 3, &gate_log, &lock_file);
    let fake_cargo = setup_fake_cargo(&checkout.dir, &cargo_log, 0);
    let fake_godot = setup_fake_godot(
        &checkout.dir,
        "fake-godot",
        "4.7.1.stable.official.synthetic",
    );
    let fake_xvfb = setup_fake_xvfb(&checkout.dir);

    let output = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--only",
            "title",
            "--progress",
            "--no-oracle-regen",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
            "--cargo-bin",
            fake_cargo.to_str().unwrap(),
            "--xvfb-bin",
            fake_xvfb.to_str().unwrap(),
        ])
        .env("CARGO_TARGET_DIR", checkout.dir.join("elsewhere"))
        .env("PSIV_GODOT", &fake_godot)
        .env(GATE_BINARY_ENV, &fake_gate)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .env_remove(HEAVY_LOCK_CLASS_ENV)
        .env_remove(HEAVY_LOCK_SLOTS_ENV)
        .stdin(Stdio::null())
        .output()
        .expect("run certify");

    // Oracle frame for `title` is absent in the synthetic checkout -> exit 1 with full receipt.
    assert_eq!(
        output.status.code(),
        Some(1),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(
        "certify: [build] cargo build -p psiv-godot -p psiv-compare -p psiv-native-verify"
    ));
    assert!(stdout.contains("certify: 1 pairs in 1 launch(es) on 1 worker(s), holding godot"));
    assert!(stdout.contains("certify: run root build/certify/synthetic-receipt/run-root"));
    assert!(stdout.contains("title         FAIL rmse=None missing oracle frame"));
    assert!(stdout.contains("certify: 0/1 pairs at 0.000000;"));
    assert!(stdout.contains("receipt=build/certify/synthetic-receipt"));

    // Verify outer lock admission order: slots -> extension build -> godot capture.
    let gate_calls: Vec<String> = fs::read_to_string(&gate_log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert!(
        gate_calls.iter().any(|l| l == "lock slots"),
        "{gate_calls:?}"
    );
    assert!(
        gate_calls
            .iter()
            .any(|l| l.starts_with("lock run --class extension -- ")),
        "{gate_calls:?}"
    );
    assert!(
        gate_calls
            .iter()
            .any(|l| l.starts_with("lock run --class godot --slots 1 -- ")),
        "{gate_calls:?}"
    );

    let cargo_calls = fs::read_to_string(&cargo_log).unwrap();
    assert!(cargo_calls.contains(
        "build -p psiv-godot -p psiv-compare -p psiv-native-verify --manifest-path rust/Cargo.toml --target-dir rust/target --locked"
    ));
    let built = root.join("rust/target/debug/psiv-native-verify");
    assert!(
        gate_calls.iter().any(|line| line.contains(&format!(
            "-- {} certify --internal-held-capture",
            built.display()
        ))),
        "{gate_calls:?}"
    );

    // Verify certify.json schema and git provenance.
    let receipt_json: Value =
        serde_json::from_str(&fs::read_to_string(receipt.join("certify.json")).unwrap()).unwrap();
    assert!(
        receipt_json["candidate_sha"]
            .as_str()
            .is_some_and(|s| s.len() == 40)
    );
    assert!(
        receipt_json["short_sha"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert_eq!(receipt_json["jobs"], 1);
    assert_eq!(receipt_json["launches"], 1);
    assert_eq!(receipt_json["interrupted"], Value::Null);
    assert!(receipt_json["run_root"]["library_sha256"].is_string());
    assert_eq!(receipt_json["pairs"].as_array().unwrap().len(), 1);
    assert_eq!(receipt_json["pairs"][0]["pair"], "title");
    assert_eq!(receipt_json["pairs"][0]["pass"], false);

    // Run root was released, leaving only run-root.json for evidence.
    assert!(receipt.join("run-root/run-root.json").is_file());
    assert!(!receipt.join("run-root/godot").exists());
}

#[test]
fn no_build_quiet_and_oracle_host_override_verify_regeneration_and_hash_pin() {
    let checkout = setup_checkout_with_version("certify-cli-oracle-host");
    let gate_log = checkout.dir.join("gate.log");
    let oracle_log = checkout.dir.join("oracle-invoked.log");
    let lock_file = checkout.dir.join("heavy.lock");
    let receipt = checkout.dir.join("receipt-quiet");

    let fake_gate = setup_fake_gate(&checkout.dir, 3, &gate_log, &lock_file);
    let fake_godot = setup_fake_godot(
        &checkout.dir,
        "fake-godot",
        "4.7.1.stable.official.synthetic",
    );
    let fake_oracle = checkout.dir.join("bin/fake-oracle-host");
    write_executable(
        &fake_oracle,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$*\" >> '{}'\n\
             out_dir=''\n\
             while [ \"$#\" -gt 0 ]; do\n\
               if [ \"$1\" = '--dump-frames-dir' ]; then\n\
                 out_dir=\"$2\"; shift 2\n\
               else\n\
                 shift\n\
               fi\n\
             done\n\
             mkdir -p \"$out_dir\"\n\
             printf 'synthetic-wrong-hash' > \"$out_dir/frame_7250.png\"\n",
            oracle_log.display()
        ),
    );

    let output = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--quiet",
            "--only",
            "meeting-rika",
            "--display",
            ":91",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &fake_godot)
        .env(ORACLE_HOST_ENV, &fake_oracle)
        .env_remove(HEAVY_LOCK_HELD_ENV)
        .stdin(Stdio::null())
        .output()
        .expect("run certify --no-build --quiet");

    assert_eq!(output.status.code(), Some(1));
    assert!(
        output.stdout.is_empty(),
        "--quiet must suppress stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );

    // No extension lock was taken.
    let gate_calls = fs::read_to_string(&gate_log).unwrap();
    assert!(!gate_calls.contains("--class extension"), "{gate_calls}");
    assert!(
        gate_calls.contains("--class godot --slots 1"),
        "{gate_calls}"
    );

    // Oracle host was invoked with meeting-rika's recipe, and hash mismatch was refused.
    let oracle_args = fs::read_to_string(&oracle_log).unwrap();
    assert!(oracle_args.contains("oracle/tapes/28_meeting_rika_retail_probe.tape"));
    assert!(oracle_args.contains("--dump-frames 7250"));
    assert!(oracle_args.contains("--ram-patch 7200:FFFFECA8:8007"));

    let receipt_json: Value =
        serde_json::from_str(&fs::read_to_string(receipt.join("certify.json")).unwrap()).unwrap();
    let err = receipt_json["pairs"][0]["error"].as_str().unwrap();
    assert!(err.contains("!= certified"), "{err}");
}

#[test]
fn nested_godot_lock_prints_under_holder_and_clamps_default_jobs() {
    let checkout = setup_checkout_with_version("certify-cli-nested-lock");
    let gate_log = checkout.dir.join("gate.log");
    let lock_file = checkout.dir.join("heavy.lock");
    fs::write(&lock_file, "").unwrap();
    let receipt = checkout.dir.join("receipt-nested");

    let fake_gate = setup_fake_gate(&checkout.dir, 4, &gate_log, &lock_file);
    let fake_godot = setup_fake_godot(
        &checkout.dir,
        "fake-godot",
        "4.7.1.stable.official.synthetic",
    );

    let output = Command::new(BIN)
        .args([
            "certify",
            "--backend",
            "godot",
            "--no-build",
            "--no-oracle-regen",
            "--only",
            "title",
            "camp-root",
            "battle-0x88",
            "--display",
            ":41,:42",
            "--root",
            checkout.source.to_str().unwrap(),
            "--receipt-dir",
            receipt.to_str().unwrap(),
            "--gate-bin",
            fake_gate.to_str().unwrap(),
        ])
        .env("PSIV_GODOT", &fake_godot)
        .env(HEAVY_LOCK_HELD_ENV, &lock_file)
        .env(HEAVY_LOCK_CLASS_ENV, "godot")
        .env(HEAVY_LOCK_SLOTS_ENV, "2")
        .stdin(Stdio::null())
        .output()
        .expect("run nested certify");

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("3 pairs in 3 launch(es) on 2 worker(s), under the holder of godot"),
        "{stdout}"
    );
    let gate_calls = fs::read_to_string(&gate_log).unwrap();
    assert!(
        gate_calls.contains("--class godot --slots 2"),
        "{gate_calls}"
    );
}

#[test]
fn provenance_helpers_handle_non_git_trees_and_utc_stamps() {
    let scratch = psiv_testkit::scratch_dir("certify-non-git-prov");
    let prov = collect_git_provenance(scratch.path());
    assert_eq!(prov.candidate_sha, None);
    assert_eq!(prov.short_sha, "nogit");
    assert_eq!(prov.dirty, None);
    assert!(prov.dirty_paths.is_empty());
    assert!(prov.git_error.is_some());

    let stamp = utc_stamp(UNIX_EPOCH);
    assert_eq!(stamp, "19700101T000000Z");
    let dir = receipt_dir(Path::new("/repo"), &prov, UNIX_EPOCH);
    assert_eq!(
        dir,
        PathBuf::from("/repo/build/certify/19700101T000000Z-nogit")
    );
    assert_eq!(
        display_path(Path::new("/repo/build/certify/x"), Path::new("/repo")),
        "build/certify/x"
    );
    assert_eq!(
        display_path(Path::new("/other/x"), Path::new("/repo")),
        "/other/x"
    );
}

#[test]
fn pdeathsig_trampoline_rejects_malformed_args_and_preserves_stdin_json_bridge() {
    for bad in [
        &[PDEATHSIG_SUBCOMMAND][..],
        &[PDEATHSIG_SUBCOMMAND, "123"][..],
        &[PDEATHSIG_SUBCOMMAND, "123", "no-sep", "/bin/true"][..],
        &[PDEATHSIG_SUBCOMMAND, "123", "--"][..],
        &[PDEATHSIG_SUBCOMMAND, "notapid", "--", "/bin/true"][..],
        &[PDEATHSIG_SUBCOMMAND, "0", "--", "/bin/true"][..],
    ] {
        let out = run_bin(bad);
        assert_eq!(out.status.code(), Some(2), "{bad:?}");
    }

    // Zero-arg JSON stdin bridge still serves certification-plan.
    let mut child = Command::new(BIN)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"operation":"certification-plan","only":["title"]}"#)
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["pairs"].as_array().unwrap().len(), 1);
    assert_eq!(json["pairs"][0]["name"], "title");
}

#[cfg(target_os = "linux")]
#[test]
fn pdeathsig_trampoline_terminates_child_when_parent_is_sigkilled() {
    use rustix::process::{Pid, Signal, kill_process};

    fn alive(pid: u32) -> bool {
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        let Some((_, rest)) = stat.rsplit_once(')') else {
            return false;
        };
        !matches!(rest.split_whitespace().next(), Some("Z" | "X"))
    }

    let scratch = psiv_testkit::scratch_dir("certify-pdeathsig-orphan");
    let child_pid_file = scratch.path().join("child.pid");
    let fake_child = scratch.path().join("sleep-child.sh");
    write_executable(
        &fake_child,
        &format!(
            "#!/bin/sh\n\
             printf '%s' \"$$\" > '{pid}.tmp'\n\
             mv '{pid}.tmp' '{pid}'\n\
             exec sleep 120\n",
            pid = child_pid_file.display()
        ),
    );

    // Parent shell spawns `psiv-native-verify __exec-pdeathsig $$ -- <fake_child>` and waits.
    let mut parent = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "'{}' {PDEATHSIG_SUBCOMMAND} \"$$\" -- '{}' &\n\
             wait",
            BIN,
            fake_child.display()
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn parent shell");

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let child_pid: u32 = loop {
        if let Ok(text) = fs::read_to_string(&child_pid_file)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            break pid;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "child did not publish pid via __exec-pdeathsig"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(alive(child_pid), "child {child_pid} should be running");

    // SIGKILL parent outright: kernel must deliver SIGTERM to child via PR_SET_PDEATHSIG.
    let _ = parent.kill();
    let _ = parent.wait();

    let kill_deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < kill_deadline {
        if !alive(child_pid) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let still_alive = alive(child_pid);
    if still_alive && let Some(pid) = Pid::from_raw(child_pid as i32) {
        let _ = kill_process(pid, Signal::KILL);
    }
    assert!(
        !still_alive,
        "child {child_pid} outlived SIGKILLed parent despite __exec-pdeathsig"
    );
}
