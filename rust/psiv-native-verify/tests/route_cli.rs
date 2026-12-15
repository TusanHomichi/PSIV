//! Portable route parser, help, and platform admission tests.
use std::process::Command;

use psiv_native_verify::route::{DEFAULT_ROUTE_TIMEOUT_SECS, RouteAction, parse_route_args};

const BIN: &str = env!("CARGO_BIN_EXE_psiv-native-verify");

#[test]
fn cli_help_and_parser_never_invoke_cargo_or_tools() {
    let parsed = parse_route_args(&[
        "--run-dir".to_owned(),
        "run".to_owned(),
        "--out".to_owned(),
        "out".to_owned(),
    ])
    .expect("parse minimal route args");
    let RouteAction::Run(args) = parsed else {
        panic!("expected Run action");
    };
    assert_eq!(args.timeout, DEFAULT_ROUTE_TIMEOUT_SECS);
    assert!(!args.continue_probes);

    let root_help = Command::new(BIN).arg("--help").output().expect("root help");
    assert!(root_help.status.success());
    assert!(
        String::from_utf8_lossy(&root_help.stdout).contains("psiv-native-verify route [OPTIONS]")
    );

    let scratch = psiv_testkit::scratch_dir("route-help-no-cargo");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let cargo = scratch.join("cargo");
        std::fs::write(&cargo, "#!/bin/sh\necho unexpected cargo >&2\nexit 99\n").unwrap();
        std::fs::set_permissions(cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let help = Command::new(BIN)
        .args(["route", "--help"])
        .env("PATH", scratch.path())
        .env_remove("PSIV_GODOT")
        .env_remove("PSIV_GATE_BINARY")
        .output()
        .expect("route --help");
    assert!(
        help.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&help.stderr)
    );
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("--run-dir"));
    assert!(stdout.contains("--continue-probes"));
    assert!(stdout.contains("--rss-bound-mb"));
}

#[test]
fn route_prefix_and_replay_controls_reach_the_parser() {
    let args = [
        "--run-dir",
        "saved",
        "--out",
        "fresh",
        "--until-chapter=academy",
        "--drop-pad-at",
        "1",
        "--observations",
        "observations.json",
        "--rss-every",
        "60",
    ];
    let RouteAction::Run(parsed) = parse_route_args(&args.map(String::from)).unwrap() else {
        panic!("expected route action")
    };
    assert_eq!(parsed.until_chapter.as_deref(), Some("academy"));
    assert_eq!(parsed.drop_pad_at, Some(1));
    assert_eq!(parsed.rss_every, Some(60));
    assert_eq!(
        parsed.observations.unwrap(),
        std::path::Path::new("observations.json")
    );
}

#[test]
fn zero_frame_probes_reject_controls_that_would_go_unused() {
    for option in [
        "--drop-pad-at=1",
        "--rss-every=1",
        "--rss-warmup-frames=10",
        "--rss-bound-mb=8",
    ] {
        let args = [
            "--run-dir",
            "saved",
            "--out",
            "fresh",
            "--continue-probes",
            option,
        ];
        let RouteAction::Run(parsed) = parse_route_args(&args.map(String::from)).unwrap() else {
            panic!("expected route action")
        };
        assert!(
            parsed
                .validate_options()
                .unwrap_err()
                .contains("--continue-probes")
        );
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn unsupported_hosts_refuse_before_launch_without_mapping_evidence() {
    let scratch = psiv_testkit::scratch_dir("route-platform-refusal");
    let out = scratch.join("receipt");
    let result = Command::new(BIN)
        .args(["route", "--run-dir", "unread", "--out"])
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("/proc"));
    assert!(!out.exists());
}

#[test]
fn help_spelling_in_an_option_value_stays_data_during_handoff() {
    for name in ["--help", "-h"] {
        let RouteAction::Run(parsed) = parse_route_args(&[
            "--run-dir=run".into(),
            "--out=out".into(),
            format!("--until-chapter={name}"),
        ])
        .unwrap() else {
            panic!("value selected help before handoff")
        };
        let handoff = parsed.to_internal_route_args(std::path::Path::new("root"));
        let args: Vec<_> = handoff
            .into_iter()
            .skip(1)
            .map(|a| a.into_string().unwrap())
            .collect();
        let RouteAction::Run(inner) = parse_route_args(&args).unwrap() else {
            panic!("chapter {name} selected help instead of running the admitted replay")
        };
        assert!(inner.internal_held_route);
        assert_eq!(inner.until_chapter.as_deref(), Some(name));
    }
}
