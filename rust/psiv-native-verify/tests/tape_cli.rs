//! Platform-independent tape command, argument and admission checks.
use std::path::PathBuf;
use std::process::Command;

use psiv_native_verify::tape::{TapeAction, parse_int_auto, parse_tape_args};

const BIN: &str = env!("CARGO_BIN_EXE_psiv-native-verify");

/// Maps `NativeTapeIdentityGuard::test_direct_cli_imports_the_file_list_owner_without_pythonpath`
/// and `NativeTapeIdentityGuard::test_cli_help_and_parser_never_invoke_native_verifier_or_cargo`.
#[test]
fn cli_help_and_parser_never_invoke_cargo_or_tools() {
    let parsed = parse_tape_args(&[
        "--tape".to_owned(),
        "t".to_owned(),
        "--out".to_owned(),
        "o".to_owned(),
    ])
    .expect("parse minimal args");
    let TapeAction::Run(args) = parsed else {
        panic!("expected Run action");
    };
    assert_eq!(args.rss_object_bound, None);
    assert_eq!(args.timeout, 600);

    let root_help = Command::new(BIN).arg("--help").output().expect("root help");
    assert!(root_help.status.success());
    assert!(
        String::from_utf8_lossy(&root_help.stdout).contains("psiv-native-verify tape [OPTIONS]")
    );

    let scratch = psiv_testkit::scratch_dir("tape-help-no-cargo");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let cargo = scratch.join("cargo");
        std::fs::write(&cargo, "#!/bin/sh\necho unexpected cargo >&2\nexit 99\n").unwrap();
        std::fs::set_permissions(cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let help = Command::new(BIN)
        .args(["tape", "--help"])
        .env("PATH", scratch.path())
        .env_remove("PSIV_GODOT")
        .env_remove("PSIV_GATE_BINARY")
        .output()
        .expect("tape --help");
    assert!(
        help.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&help.stderr)
    );
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("--tape"));
    assert!(stdout.contains("--rss-object-bound"));
}

/// Maps `NativeTapeIdentityGuard::test_frame_addressed_requests_are_accepted_by_the_replay_entrypoint`.
#[test]
fn parser_accepts_observations_hex_map_and_optional_controls() {
    assert_eq!(parse_int_auto("0x13").unwrap(), 19);
    assert_eq!(parse_int_auto("19").unwrap(), 19);
    assert_eq!(parse_int_auto("0o23").unwrap(), 19);
    assert_eq!(parse_int_auto("0b10011").unwrap(), 19);
    assert!(parse_int_auto("013").is_err());

    let parsed = parse_tape_args(&[
        "--tape".to_owned(),
        "run.tape".to_owned(),
        "--out".to_owned(),
        "native-output".to_owned(),
        "--observations".to_owned(),
        "requests.json".to_owned(),
        "--expect-map=0x13".to_owned(),
        "--expect-cell".to_owned(),
        "12,34".to_owned(),
        "--stop-at".to_owned(),
        "500".to_owned(),
        "--drop-pad-at".to_owned(),
        "42".to_owned(),
    ])
    .expect("parse full options");
    let TapeAction::Run(args) = parsed else {
        panic!("expected Run");
    };
    assert_eq!(args.observations, Some(PathBuf::from("requests.json")));
    assert_eq!(args.expect_map, Some(19));
    assert_eq!(args.expect_cell.as_deref(), Some("12,34"));
    assert_eq!(args.stop_at, Some(500));
    assert_eq!(args.drop_pad_at, Some(42));
}

#[cfg(not(target_os = "linux"))]
#[test]
fn unsupported_hosts_refuse_before_launch_without_mapping_evidence() {
    let scratch = psiv_testkit::scratch_dir("tape-platform-refusal");
    let out = scratch.join("receipt");
    let result = Command::new(BIN)
        .args(["tape", "--tape", "unread", "--out"])
        .arg(&out)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("/proc"));
    assert!(!out.exists());
}

#[test]
fn help_spelling_in_a_path_does_not_select_help() {
    for name in ["--help", "-h"] {
        let TapeAction::Run(parsed) =
            parse_tape_args(&["--tape".into(), name.into(), "--out=out".into()]).unwrap()
        else {
            panic!("tape name {name} selected help")
        };
        assert_eq!(parsed.tape, PathBuf::from(name));
    }
}
