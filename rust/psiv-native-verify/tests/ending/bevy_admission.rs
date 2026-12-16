//! Exercise both sides of the ending worker handoff in a checkout with no Godot.
use std::fs;
use std::path::Path;
use std::process::Command;

use psiv_native_verify::certification::CaptureBackendKind;
use psiv_native_verify::ending::{EndingAction, parse_ending_args};

use crate::{BIN, EndingFixture, write_executable};

fn parse(argv: &[&str]) -> Result<EndingAction, String> {
    parse_ending_args(&argv.iter().map(|arg| (*arg).into()).collect::<Vec<_>>())
}

#[test]
fn explicit_backend_and_host_survive_handoff_without_changing_the_default() {
    let EndingAction::Run(defaults) = parse(&["staff"]).unwrap() else {
        panic!("missing run")
    };
    assert_eq!(defaults.backend, CaptureBackendKind::Godot);
    assert!(!defaults.no_build);
    assert!(parse(&["staff", "--bevy-host", "host"]).is_err());
    let EndingAction::Run(args) = parse(&[
        "credits",
        "--backend",
        "bevy",
        "--bevy-host=bin/host",
        "--receipt-dir",
        "result",
        "--oracle-host",
        "oracle",
        "--native-timeout",
        "60",
    ])
    .unwrap() else {
        panic!("missing run")
    };
    let args = args.absolutize().unwrap();
    let worker = args.to_internal_args(Path::new("/checkout"));
    assert_eq!(worker[0], "ending");
    let worker: Vec<_> = worker
        .iter()
        .skip(1)
        .map(|arg| arg.to_str().unwrap())
        .collect();
    let EndingAction::Run(inner) = parse(&worker).unwrap() else {
        panic!("missing worker")
    };
    assert!(inner.internal_held_ending);
    assert_eq!(inner.backend, CaptureBackendKind::Bevy);
    assert_eq!(inner.scene, args.scene);
    assert_eq!(inner.bevy_host, args.bevy_host);
    assert!(inner.bevy_host.unwrap().is_absolute());
    assert_eq!(inner.receipt_dir, args.receipt_dir);
    assert_eq!(inner.oracle_host, args.oracle_host);
    assert_eq!(inner.native_timeout_secs, 60);
    assert!(inner.cargo_bin.is_none());
}

fn command(f: &EndingFixture) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.current_dir(&f.checkout.dir)
        .env_clear()
        .envs(crate::fixture_env())
        .env("PSIV_HEAVY_LOCK", &f.lock_file)
        .env("PSIV_GODOT", "no-godot")
        .env("HOME", &f.checkout.home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", f.checkout.home.join("gitconfig"))
        .env("GIT_CEILING_DIRECTORIES", &f.checkout.dir)
        .args(["ending", "staff", "--backend", "bevy", "--root"])
        .arg(&f.checkout.source)
        .args(["--receipt-dir", "proof"]);
    cmd
}

#[test]
fn incompatible_options_and_missing_host_refuse_before_admission() {
    let fixture = EndingFixture::new("bevy-end-refuse");
    for (flag, value) in [
        ("--display", ":43"),
        ("--xvfb-bin", "bin/unused"),
        ("--cargo-bin", "bin/unused"),
        ("--exit-leaks-bin", "bin/unused"),
        ("--backend", "godot"),
    ] {
        let out = command(&fixture)
            .args([flag, value, "--bevy-host"])
            .arg(BIN)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{flag}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(flag),
            "{out:?}"
        );
    }
    for host in [None, Some(""), Some("bin/no-such-host"), Some("bin")] {
        let mut cmd = command(&fixture);
        if let Some(host) = host {
            cmd.env("PSIV_BEVY_HOST", host);
        }
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
    }
    assert!(!fixture.checkout.dir.join("proof").exists());
    assert!(!fixture.lock_file.exists());
    assert!(!fixture.gate_log.exists());
    assert!(!fixture.cargo_log.exists());
}

#[test]
fn linked_worker_reaches_the_oracle_without_godot_and_stops_before_capture() {
    for from_env in [false, true] {
        let f = EndingFixture::new("ending-bevy-oracle");
        let checkout = &f.checkout;
        let dir = &checkout.dir;
        fs::remove_dir_all(checkout.source.join("godot")).unwrap();
        fs::remove_file(checkout.source.join(".godot-version")).unwrap();
        fs::remove_dir_all(checkout.source.join("tools")).unwrap();
        fs::remove_file(&checkout.library).unwrap();
        write_executable(
            &dir.join("bin/capture"),
            "#!/bin/sh\necho 'unexpected' > captured\nexit 1\n",
        );
        write_executable(
            &dir.join("bin/oracle"),
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > oracle-args\nexit 7\n",
        );
        let mut cmd = command(&f);
        cmd.args(["--oracle-host", "bin/oracle"]);
        #[cfg(not(target_os = "linux"))]
        cmd.arg("--gate-bin").arg(&f.gate_bin);
        if from_env {
            cmd.env("PSIV_BEVY_HOST", "bin/capture");
        } else {
            cmd.args(["--bevy-host", "bin/capture"]);
        }
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let args = fs::read_to_string(checkout.source.join("oracle-args"))
            .unwrap_or_else(|e| panic!("{e}: {out:?}"));
        assert!(args.contains("oracle/tapes/47_ending_staff.tape"));
        assert!(!checkout.source.join("captured").exists());
        assert!(!dir.join("proof/receipt.json").exists());
        assert!(dir.join("proof/oracle.log").is_file());
        assert!(!dir.join("proof/run-root").exists());
        assert!(!f.cargo_log.exists());
        #[cfg(target_os = "linux")]
        crate::signal_helpers::assert_lock_released(&f.lock_file);
    }
}

#[test]
fn an_external_gate_cannot_skip_the_ending_worker() {
    let f = EndingFixture::new("bevy-ending-noop-gate");
    let out = command(&f)
        .args(["--bevy-host", "/bin/sh", "--gate-bin", "/bin/true"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(!f.checkout.dir.join("proof/receipt.json").exists());
}
