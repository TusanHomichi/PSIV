//! Unit tests for `psiv-gate pr-gate` helpers (cgroup parsing, unit escaping,
//! SHA validation, environment scrubbing, receipt judgment, and CLI parsing).

use super::bootstrap::{scrubbed_env, validate_main_sha};
use super::scope::{binds_to, caller_unit, populated, scope_for, stop_scope};
use super::summary::{cell, format_counts, format_seconds, judge, summary};
use super::{CliAction, PrGateError, parse_args, resolve_path};
use psiv_testkit::scratch_dir;
use serde_json::json;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

#[test]
fn validate_main_sha_accepts_full_hex_and_rejects_non_sha() {
    let sha = "a".repeat(40);
    assert_eq!(validate_main_sha(&sha).unwrap(), sha);
    let sha64 = "0123456789abcdef".repeat(4);
    assert_eq!(validate_main_sha(&sha64).unwrap(), sha64);
    for bad in [
        "main".to_owned(),
        "origin/main".to_owned(),
        "a".repeat(39),
        "A".repeat(40),
        "z".repeat(40),
        format!("{sha}&impure=1"),
    ] {
        assert!(
            matches!(validate_main_sha(&bad), Err(PrGateError::Unsupervised(_))),
            "{bad}"
        );
    }
}

#[test]
fn scrubbed_env_strips_psiv_binary_overrides_only() {
    let cleaned = scrubbed_env(
        [
            ("PATH", "/usr/bin"),
            ("PSIV_GATE_BINARY", "/poison/a"),
            ("PSIV_MAIN_GATE_BINARY", "/poison/b"),
            ("PSIV_NATIVE_VERIFY_BINARY", "/poison/c"),
            ("PSIV_KEEP_ME", "1"),
        ],
        &[(
            OsString::from("PSIV_GATE_RECEIPT"),
            OsString::from("/tmp/receipt"),
        )],
    );
    assert_eq!(cleaned.len(), 3);
    assert_eq!(cleaned[std::ffi::OsStr::new("PATH")], "/usr/bin");
    assert_eq!(cleaned[std::ffi::OsStr::new("PSIV_KEEP_ME")], "1");
    assert_eq!(
        cleaned[std::ffi::OsStr::new("PSIV_GATE_RECEIPT")],
        "/tmp/receipt"
    );
}

#[test]
fn caller_unit_reads_user_manager_units_and_skips_system_scopes() {
    let dir = scratch_dir("pr-gate-caller-unit");
    let cgroups = dir.join("cgroup");
    fs::write(
        &cgroups,
        "0::/user.slice/user-1001.slice/user@1001.service/app.slice/run-7.service\n",
    )
    .unwrap();
    assert_eq!(caller_unit(&cgroups).as_deref(), Some("run-7.service"));

    // A login session's scope belongs to the system manager, not user@.service.
    fs::write(&cgroups, "0::/user.slice/user-1001.slice/session-3.scope\n").unwrap();
    assert_eq!(caller_unit(&cgroups), None);
    assert_eq!(caller_unit(&dir.join("none")), None);
}

#[test]
fn binds_to_doubles_backslashes_for_escaped_systemd_unit_names() {
    let dir = scratch_dir("pr-gate-unit-escape");
    let name = r"proj-PSIV\x2d20261101\x2d140449\x2dFqXQ.service";
    let cgroups = dir.join("cgroup");
    fs::write(
        &cgroups,
        format!("0::/user.slice/user-1001.slice/user@1001.service/claude.slice/{name}\n"),
    )
    .unwrap();
    assert_eq!(caller_unit(&cgroups).as_deref(), Some(name));
    assert_eq!(
        binds_to(name),
        r"--property=BindsTo=proj-PSIV\\x2d20261101\\x2d140449\\x2dFqXQ.service"
    );
    assert_eq!(
        binds_to("run-7.service"),
        "--property=BindsTo=run-7.service"
    );
}

#[test]
fn populated_checks_cgroup_events_and_missing_group_counts_empty() {
    let dir = scratch_dir("pr-gate-populated");
    assert!(!populated("", &dir));
    assert!(!populated("/app.slice/missing.scope", &dir));
    let scope_dir = dir.join("app.slice/s.scope");
    fs::create_dir_all(&scope_dir).unwrap();
    fs::write(scope_dir.join("cgroup.events"), "populated 0\nfrozen 0\n").unwrap();
    assert!(!populated("/app.slice/s.scope", &dir));
    fs::write(scope_dir.join("cgroup.events"), "populated 1\nfrozen 0\n").unwrap();
    assert!(populated("/app.slice/s.scope", &dir));
}

#[test]
fn scope_for_is_stable_and_16_hex_chars() {
    let s1 = scope_for(Path::new("/tmp/gate"));
    let s2 = scope_for(Path::new("/tmp/gate"));
    assert_eq!(s1, s2);
    assert!(s1.starts_with("psiv-pr-gate-") && s1.ends_with(".scope"));
    assert_eq!(s1.len(), "psiv-pr-gate-".len() + 16 + ".scope".len());
}

#[test]
fn resolve_path_normalizes_symlinks_and_missing_leaf() {
    let dir = scratch_dir("pr-gate-resolve");
    let canon = fs::canonicalize(&dir).unwrap();
    fs::create_dir(dir.join("sub")).unwrap();
    symlink(&canon, dir.join("alias")).unwrap();
    assert_eq!(
        resolve_path(&dir.join("sub").join("..").join("gate")).unwrap(),
        canon.join("gate")
    );
    assert_eq!(
        resolve_path(&dir.join("alias").join("gate")).unwrap(),
        canon.join("gate")
    );
}

#[test]
fn parse_args_validates_usage_summary_and_exec() {
    let s = |vals: &[&str]| vals.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
    for bad in [
        s(&[]),
        s(&["DIR", "COMMIT"]),
        s(&["DIR", "COMMIT", "--"]),
        s(&["DIR", "--", "true"]),
        s(&["DIR", "COMMIT", "--bogus", "--", "true"]),
    ] {
        assert!(parse_args(&bad).is_err(), "{bad:?}");
    }
    assert_eq!(
        parse_args(&s(&[
            "DIR",
            "COMMIT",
            "--summary",
            "out.md",
            "--",
            "cmd",
            "--flag"
        ]))
        .unwrap(),
        CliAction::Run {
            dir: PathBuf::from("DIR"),
            commit: "COMMIT".into(),
            summary_path: Some(PathBuf::from("out.md")),
            gate: s(&["cmd", "--flag"]),
        }
    );
    assert_eq!(
        parse_args(&s(&["--exec", "/tmp/started", "--", "echo", "--", "hi"])).unwrap(),
        CliAction::Exec {
            started: PathBuf::from("/tmp/started"),
            command: s(&["echo", "--", "hi"]),
        }
    );
}

#[test]
fn summary_and_judge_match_markdown_and_verdict_contracts() {
    assert_eq!(format_seconds(59.4), "59s");
    assert_eq!(format_seconds(61.0), "1m 01s");
    assert_eq!(format_seconds(300.4), "5m 00s");
    assert_eq!(format_seconds(754.2), "12m 34s");
    assert_eq!(cell("echo `a|b`"), "echo 'a\\|b'");
    assert_eq!(format_counts(Some(&json!({}))), "");
    assert_eq!(
        format_counts(Some(&json!({"passed": 1204, "failed": 0, "ignored": 2}))),
        "1204 passed, 0 failed, 2 ignored"
    );
    assert_eq!(
        format_counts(Some(&json!({"passed": null, "suites": 0}))),
        "no test result"
    );
    assert_eq!(
        format_counts(Some(
            &json!({"tests_run": 812, "failures": 0, "errors": 0, "skipped": 3})
        )),
        "812 run, 0 failed, 0 errors, 3 skipped"
    );

    let sha = "abcdef0123456789abcdef0123456789abcdef01";
    let (code, verdict) = judge(sha, None, -15);
    assert_eq!(code, 143);
    assert!(verdict.contains("stopped by signal 15"));
    assert_eq!(
        summary(sha, None, "passed", None),
        "**Full gate on abcdef012345: passed.**\n"
    );

    // Missing, malformed, or empty commands array must fail even if exit_code == 0.
    for bad_receipt in [
        json!({"tier": "full", "dirty": false, "missing_inputs": [], "exit_code": 0}),
        json!({"tier": "full", "dirty": false, "missing_inputs": [], "exit_code": 0, "commands": []}),
        json!({"tier": "full", "dirty": false, "missing_inputs": [], "exit_code": 0, "commands": "nope"}),
    ] {
        let map = bad_receipt.as_object().unwrap();
        let (code, verdict) = judge(sha, Some(map), 0);
        assert_eq!(code, 1, "{bad_receipt}");
        assert!(verdict.contains("no command results"), "{verdict}");
    }
}

#[test]
fn stop_scope_unit_checks_require_inactive_or_empty_cgroup() {
    // Runs in an isolated subprocess so PATH mutation never races sibling tests.
    const KEY: &str = "PSIV_PR_GATE_STOP_SCOPE_BIN";
    if let Ok(bin_str) = std::env::var(KEY) {
        let bin = PathBuf::from(bin_str);
        let dir = scratch_dir("pr-gate-stop-scope-child");
        let cg = dir.join("cg");
        let run_case = |show: &str, events: Option<&str>| -> Result<(), PrGateError> {
            let script = format!(
                "#!/bin/sh\nif [ \"$2\" = show ]; then printf '%s' '{}'; fi\nexit 0\n",
                show.replace('\'', "'\\''")
            );
            let sc = bin.join("systemctl");
            fs::write(&sc, script).unwrap();
            fs::set_permissions(&sc, fs::Permissions::from_mode(0o755)).unwrap();
            let _ = fs::remove_dir_all(&cg);
            if let Some(ev) = events {
                fs::create_dir_all(cg.join("app.slice/s.scope")).unwrap();
                fs::write(cg.join("app.slice/s.scope/cgroup.events"), ev).unwrap();
            }
            stop_scope("s.scope", &cg)
        };
        let group = "ControlGroup=/app.slice/s.scope\n";
        assert!(run_case("ActiveState=inactive\nControlGroup=\n", None).is_ok());
        assert!(run_case(&format!("ActiveState=inactive\n{group}"), None).is_ok());
        assert!(
            run_case(
                &format!("ActiveState=failed\n{group}"),
                Some("populated 0\nfrozen 0\n")
            )
            .is_ok()
        );
        assert!(matches!(
            run_case(
                &format!("ActiveState=failed\n{group}"),
                Some("populated 1\nfrozen 0\n")
            ),
            Err(PrGateError::Unsupervised(msg)) if msg.contains("outlived its stop")
        ));
        assert!(matches!(
            run_case(&format!("ActiveState=deactivating\n{group}"), None),
            Err(PrGateError::Unsupervised(msg)) if msg.contains("outlived its stop")
        ));
        return;
    }

    let dir = scratch_dir("pr-gate-stop-scope-parent");
    let bin = dir.join("bin");
    fs::create_dir(&bin).unwrap();
    let old_path = std::env::var_os("PATH").unwrap_or_default();
    let new_path =
        std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&old_path)))
            .unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "pr_gate::tests::stop_scope_unit_checks_require_inactive_or_empty_cgroup",
        ])
        .env(KEY, &bin)
        .env("PATH", new_path)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "{out:?}"
    );
}
