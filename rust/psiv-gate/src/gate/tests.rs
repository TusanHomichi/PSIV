//! Lane validation, sampler rendezvous and parser controls formerly in
//! tests/test_gate.py and tests/test_gate_lanes.py.

use super::*;
use counts::Counts;
use psiv_testkit::scratch_dir;
use serde_json::json;
use std::time::Duration;

fn counts(name: &str, data: &[u8]) -> Counts {
    Counts::parse(name, data).unwrap()
}

#[test]
fn plans_preserve_document_order_and_the_one_way_cargo_wait() {
    let inventory: Inventory = serde_json::from_str(include_str!("../../commands.json")).unwrap();
    let full = inventory.plan(&Tier::Full).unwrap();
    assert_eq!(full.lanes, [vec![3, 4], vec![0, 1], vec![2, 5]]);
    let lane_commands = |i: usize| {
        full.lanes[i]
            .iter()
            .map(|&j| full.steps[j].command.as_str())
            .collect::<Vec<_>>()
    };
    assert!(lane_commands(0)[0].starts_with("cargo test "));
    assert!(lane_commands(0)[1].starts_with("cargo clippy "));
    assert!(lane_commands(1)[1].contains("tools/py_suite.py"));
    assert!(lane_commands(2)[0].starts_with("cargo fmt "));
    assert!(lane_commands(2)[1].contains("tools/certify.py"));
    let targets: Vec<_> = full
        .steps
        .iter()
        .filter(|s| s.command.contains(" --target-dir "))
        .collect();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].command, lane_commands(1)[0]);
    assert!(
        targets[0]
            .command
            .contains(r#" --target-dir "${CARGO_TARGET_DIR:-rust/target}/psiv-check" "#)
    );
    let fast = inventory.plan(&Tier::Fast).unwrap();
    assert_eq!(fast.lanes, [vec![0, 1, 2, 3, 4]]);
}

#[test]
fn lanes_cannot_reorder_drop_repeat_or_introduce_a_command() {
    let names = ["a", "b", "c", "d"].map(String::from);
    for invalid in [
        [["b", "a"], ["c", "d"]],
        [["a", "b"], ["c", "e"]],
        [["a", "b"], ["b", "d"]],
    ] {
        assert!(lanes_for(&names, &invalid).is_err());
    }
    assert!(lanes_for(&names, &[["a", "b"]]).is_err());
    assert_eq!(
        lanes_for(&names, &[["a", "c"], ["b", "d"]]).unwrap(),
        [vec![0, 2], vec![1, 3]]
    );
    let mut inventory: Inventory =
        serde_json::from_str(include_str!("../../commands.json")).unwrap();
    inventory
        .commands
        .insert("fmt".into(), inventory.commands["test"].clone());
    assert!(inventory.plan(&Tier::Full).is_err());
}

#[test]
fn closing_python_report_in_both_tiers_and_only_the_python_step() {
    let pass = b".s.\nRan 3 tests in 0.000s\n\nOK (skipped=1)\n";
    let fail = b"EF.\nRan 3 tests in 0.001s\n\nFAILED (failures=1, errors=1)\n";
    for key in ["suite", "quick"] {
        assert_eq!(
            json!(counts(key, pass)),
            json!({"tests_run":3,"skipped":1,"failures":0,"errors":0,"status":"OK"})
        );
        assert_eq!(
            json!(counts(key, &[pass.as_slice(), fail].concat())),
            json!({"tests_run":3,"skipped":0,"failures":1,"errors":1,"status":"FAILED"})
        );
        assert_eq!(
            json!(counts(
                key,
                b"Ran 1 test in 1s\r\nOK (expected failures=2)\r\n"
            ))["failures"],
            0
        );
        assert_eq!(
            json!(counts(key, b"crashed")),
            json!({"tests_run":null,"skipped":null,"failures":null,"errors":null,"status":null})
        );
        assert_eq!(
            counts(key, b"Ran 3 tests in 1s").to_string(),
            "Ran 3 tests, no OK/FAILED line"
        );
    }
    assert_eq!(json!(counts("fmt", pass)), json!({}));
}

#[test]
fn cargo_sums_every_suite_and_absent_counts_are_null() {
    let sample = b"test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured;\n\
        test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured;\n\
        test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured;\n";
    assert_eq!(
        json!(counts("test", sample)),
        json!({"passed":2,"failed":1,"ignored":1,"suites":3})
    );
    assert_eq!(
        json!(counts("test", b"build failed")),
        json!({"passed":null,"failed":null,"ignored":null,"suites":0})
    );
    assert_eq!(json!(counts("clippy", sample)), json!({}));
    let overflow = b"test result: ok. 18446744073709551616 passed; 1 failed; 0 ignored;";
    assert!(Counts::parse("test", overflow).is_err());
}

// The supervisor signals and reaps *every* child. Run it in a process
// that owns just its fixture, including when libtest runs cases concurrently.
fn run_isolated(name: &str, body: impl FnOnce()) {
    const KEY: &str = "PSIV_GATE_ISOLATED_TEST";
    if std::env::var(KEY).as_deref() == Ok(name) {
        body();
        return;
    }
    use crate::lock_cli::test_holder::RealHolderChild;
    let sibling = scratch_dir("supervisor-sibling");
    let mut holder = RealHolderChild::spawn(&sibling.join("test.lock"));
    let child = crate::lock_cli::test_holder::without_fork(|| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env(KEY, name)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
    })
    .unwrap();
    let run = child.wait_with_output().unwrap();
    holder.release_ok(Duration::from_secs(5));
    assert!(run.status.success(), "{run:?}");
    assert!(String::from_utf8_lossy(&run.stdout).contains("1 passed"));
}

#[test]
fn command_outlives_twenty_samples_and_exhausting_the_sampler_aborts_and_reaps() {
    run_isolated(
        "gate::tests::command_outlives_twenty_samples_and_exhausting_the_sampler_aborts_and_reaps",
        sampler_control,
    );
}

fn sampler_control() {
    let root = scratch_dir("gate-samples");
    let release = root.join("sampled");
    let plan = Plan {
        steps: vec![Step {
            name: "checks".into(),
            command: "until test -f sampled; do (( SECONDS > 30 )) && exit 3; sleep .01; done"
                .into(),
        }],
        lanes: vec![vec![0]],
    };
    let child_env = preflight::gate_environment(env::vars_os(), 4);
    let mut calls = 0;
    let records = lanes::run(&plan, &root, &root, "exclusive", &child_env, |samples| {
        calls += 1;
        if calls == 20 {
            fs::write(&release, "")?;
        }
        samples.add(
            Some(2300.),
            Some(match calls {
                1 => 1.,
                2 => 9.5,
                _ => 2.,
            }),
        );
        Ok(Duration::from_millis(10))
    })
    .unwrap();
    let record = json!(records[0]);
    assert_eq!(record["exit_code"], 0);
    assert!(record["cpu_mhz"]["samples"].as_u64().unwrap() >= 20);
    assert_eq!(record["cpu_mhz"]["mean"], 2300);
    assert_eq!(record["load_1m_max"], 9.5);
    fs::remove_file(release).unwrap();
    let mut loads = [1., 9.5, 2.].into_iter();
    let error = lanes::run(&plan, &root, &root, "exclusive", &child_env, |samples| {
        samples.add(
            None,
            Some(loads.next().ok_or_else(|| io::Error::other("exhausted"))?),
        );
        Ok(Duration::from_millis(10))
    })
    .err()
    .unwrap();
    assert_eq!(error.to_string(), "exhausted");
    assert_eq!(
        nix::sys::wait::waitpid(None, Some(nix::sys::wait::WaitPidFlag::WNOHANG)),
        Err(nix::errno::Errno::ECHILD)
    );
}

#[test]
fn the_first_signal_survives_another_before_any_poll() {
    run_isolated(
        "gate::tests::the_first_signal_survives_another_before_any_poll",
        || {
            use nix::sys::signal::{Signal, raise};
            supervise::install().unwrap();
            raise(Signal::SIGTERM).unwrap();
            raise(Signal::SIGHUP).unwrap();
            assert_eq!(supervise::stopped().unwrap(), Some(15));
            assert_eq!(supervise::stopped().unwrap(), Some(15));
        },
    );
}

#[test]
fn parse_gate_args_accepts_flags_help_and_rejects_unknown() {
    let s = |vals: &[&str]| vals.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        parse_gate_args(&s(&[])).unwrap(),
        CliAction::Run(GateArgs {
            fast: false,
            wait: false,
            list: false,
        })
    );
    assert_eq!(
        parse_gate_args(&s(&["--fast", "--wait", "--list"])).unwrap(),
        CliAction::Run(GateArgs {
            fast: true,
            wait: true,
            list: true,
        })
    );
    assert_eq!(parse_gate_args(&s(&["-h"])).unwrap(), CliAction::Help);
    assert_eq!(parse_gate_args(&s(&["--help"])).unwrap(), CliAction::Help);
    assert!(parse_gate_args(&s(&["--unknown"])).is_err());
    assert!(parse_gate_args(&s(&["extra"])).is_err());
}

#[test]
fn cargo_parallelism_caps_at_measured_eight_and_floors_at_one() {
    assert_eq!(preflight::GATE_MEASURED_PARALLELISM, 8);
    assert_eq!(preflight::cargo_parallelism(16), 8);
    assert_eq!(preflight::cargo_parallelism(8), 8);
    assert_eq!(preflight::cargo_parallelism(4), 4);
    assert_eq!(preflight::cargo_parallelism(1), 1);
    assert_eq!(preflight::cargo_parallelism(0), 1);
}

#[test]
fn gate_environment_overrides_parallelism_and_strips_runner_wait_and_receipt() {
    let env = preflight::gate_environment(
        [
            ("CARGO_BUILD_JOBS", "1"),
            ("RUST_TEST_THREADS", "2"),
            ("PROJ_WAIT_DIR", "/tmp/waits"),
            (preflight::RECEIPT_ENV, "/elsewhere"),
            ("HOME", "/h"),
        ],
        16,
    );
    assert_eq!(
        env.get(std::ffi::OsStr::new("CARGO_BUILD_JOBS")).unwrap(),
        "8"
    );
    assert_eq!(
        env.get(std::ffi::OsStr::new("RUST_TEST_THREADS")).unwrap(),
        "8"
    );
    assert_eq!(env.get(std::ffi::OsStr::new("HOME")).unwrap(), "/h");
    assert!(!env.contains_key(std::ffi::OsStr::new("PROJ_WAIT_DIR")));
    assert!(!env.contains_key(std::ffi::OsStr::new(preflight::RECEIPT_ENV)));
}

#[test]
fn receipt_dir_for_uses_override_or_stamp_sha_and_tier_suffix() {
    use std::ffi::OsStr;
    use std::time::UNIX_EPOCH;

    let root = Path::new("/repo");
    assert_eq!(
        preflight::receipt_dir_for(root, false, Some(OsStr::new("/abs/run")), "abc", UNIX_EPOCH)
            .unwrap(),
        Path::new("/abs/run")
    );
    assert_eq!(
        preflight::receipt_dir_for(
            root,
            true,
            Some(OsStr::new("build/gate/mine")),
            "abc",
            UNIX_EPOCH
        )
        .unwrap(),
        Path::new("/repo/build/gate/mine")
    );
    assert_eq!(
        preflight::receipt_dir_for(root, false, Some(OsStr::new("")), "nogit", UNIX_EPOCH).unwrap(),
        Path::new("/repo/build/gate/19700101T000000Z-nogit")
    );
    assert_eq!(
        preflight::receipt_dir_for(root, true, None, "abcdef1", UNIX_EPOCH).unwrap(),
        Path::new("/repo/build/gate/19700101T000000Z-abcdef1-fast")
    );
}

#[test]
fn toolchain_missing_reports_absent_broken_and_crashing_probes_in_order() {
    run_isolated(
        "gate::tests::toolchain_missing_reports_absent_broken_and_crashing_probes_in_order",
        toolchain_missing_body,
    );
}

fn toolchain_missing_body() {
    use std::os::unix::fs::PermissionsExt;

    let dir = scratch_dir("gate-toolchain");
    let bin = dir.join("bin");
    fs::create_dir(&bin).unwrap();
    let put = |name: &str, bytes: &[u8]| {
        let path = bin.join(name);
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    let env = preflight::gate_environment([("PATH", bin.as_os_str())], 4);
    // Exercise the argv and stdout protocol without a host Python in rust-test.
    // LauncherToolchainCase checks the probe with the real interpreter.
    let put_python = || {
        put(
            "python3",
            br#"#!/bin/sh
[ "$1" = -c ] && [ -n "$2" ] || exit 1
shift 2
for module do
    case "$module" in
        no_such_pkg_887|broken_887|half_887.Image) echo "$module" ;;
    esac
done
"#,
        );
    };
    let put_cargo = |failing: &[&str]| {
        let cases: String = failing
            .iter()
            .map(|sub| format!("  {sub}) exit 1 ;;\n"))
            .collect();
        put(
            "cargo",
            format!("#!/bin/sh\ncase \"$1\" in\n{cases}  *) exit 0 ;;\nesac\n").as_bytes(),
        );
    };

    // Absent python3 and absent cargo.
    assert_eq!(
        preflight::toolchain_missing_with(
            &env,
            &dir,
            &[("json", "JSON")],
            &preflight::GATE_RUST_PROBES
        )
        .unwrap(),
        vec!["python3", "cargo", "rustfmt", "clippy"]
    );

    // Unstartable python3 variants (bad shebang, garbage ELF, no shebang, non-exec).
    put_cargo(&[]);
    for broken in [
        b"#!/no/such/interpreter\n".as_slice(),
        b"\x7fELF\x02\x01\x01garbage".as_slice(),
        b"print('no shebang')\n".as_slice(),
    ] {
        put("python3", broken);
        assert_eq!(
            preflight::toolchain_missing_with(
                &env,
                &dir,
                &[("json", "JSON")],
                &preflight::GATE_RUST_PROBES
            )
            .unwrap(),
            vec!["python3"]
        );
    }
    put_python();
    fs::set_permissions(bin.join("python3"), fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        preflight::toolchain_missing_with(
            &env,
            &dir,
            &[("json", "JSON")],
            &preflight::GATE_RUST_PROBES
        )
        .unwrap(),
        vec!["python3"]
    );

    // Full toolchain present -> nothing missing.
    put_python();
    assert!(
        preflight::toolchain_missing_with(
            &env,
            &dir,
            &[("json", "JSON")],
            &preflight::GATE_RUST_PROBES
        )
        .unwrap()
        .is_empty()
    );

    // Missing module + failing rustfmt & clippy reported in order.
    put_cargo(&["fmt", "clippy"]);
    assert_eq!(
        preflight::toolchain_missing_with(
            &env,
            &dir,
            &[("json", "JSON"), ("no_such_pkg_887", "Nobody")],
            &preflight::GATE_RUST_PROBES
        )
        .unwrap(),
        vec!["Nobody", "rustfmt", "clippy"]
    );

    // Rustup shim whose toolchain is missing fails all three Rust probes.
    put("cargo", b"#!/bin/sh\nexit 1\n");
    assert_eq!(
        preflight::toolchain_missing_with(
            &env,
            &dir,
            &[("json", "JSON")],
            &preflight::GATE_RUST_PROBES
        )
        .unwrap(),
        vec!["cargo", "rustfmt", "clippy"]
    );

    // Broken module import and half-working submodule package.
    put_cargo(&[]);
    assert_eq!(
        preflight::toolchain_missing_with(
            &env,
            &dir,
            &[
                ("broken_887", "Broken"),
                ("half_887", "Half"),
                ("half_887.Image", "HalfImg")
            ],
            &preflight::GATE_RUST_PROBES
        )
        .unwrap(),
        vec!["Broken", "HalfImg"]
    );

    // Crashing python3 probe marks every requested module missing.
    put("python3", b"#!/bin/sh\nexit 2\n");
    assert_eq!(
        preflight::toolchain_missing_with(
            &env,
            &dir,
            &[("PIL.Image", "Pillow"), ("numpy", "NumPy")],
            &preflight::GATE_RUST_PROBES
        )
        .unwrap(),
        vec!["Pillow", "NumPy"]
    );
}

#[test]
fn git_info_handles_clean_dirty_non_repo_and_missing_git() {
    run_isolated(
        "gate::tests::git_info_handles_clean_dirty_non_repo_and_missing_git",
        git_info_body,
    );
}

fn git_info_body() {
    let dir = scratch_dir("gate-git-info");
    let host_env = preflight::gate_environment(env::vars_os(), 4);

    // Non-repo directory -> nogit + git_error.
    let nogit = preflight::git_info(&dir, &host_env).unwrap();
    assert!(nogit.candidate_sha.is_none());
    assert_eq!(nogit.short_sha, "nogit");
    assert!(nogit.dirty.is_none());
    assert!(nogit.dirty_paths.is_empty());
    assert!(nogit.git_error.is_some());

    // Missing git binary on PATH -> nogit + git_error (not fatal).
    let empty_path_env = preflight::gate_environment([("PATH", "")], 4);
    let missing = preflight::git_info(&dir, &empty_path_env).unwrap();
    assert!(missing.candidate_sha.is_none());
    assert_eq!(missing.short_sha, "nogit");
    assert!(missing.git_error.is_some());

    // Real committed repo: clean, then dirty untracked + modified tracked.
    let run_git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(&dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    run_git(&["init", "-q"]);
    run_git(&["config", "user.email", "gate@example.invalid"]);
    run_git(&["config", "user.name", "gate test"]);
    run_git(&["config", "commit.gpgsign", "false"]);
    fs::write(dir.join("README.md"), "# fixture\n").unwrap();
    run_git(&["add", "-A"]);
    run_git(&["commit", "-q", "-m", "init"]);
    let head = run_git(&["rev-parse", "HEAD"]);
    let short = run_git(&["rev-parse", "--short", "HEAD"]);

    let clean = preflight::git_info(&dir, &host_env).unwrap();
    assert_eq!(clean.candidate_sha.as_deref(), Some(head.as_str()));
    assert_eq!(clean.short_sha, short);
    assert_eq!(clean.dirty, Some(false));
    assert!(clean.dirty_paths.is_empty());
    assert!(clean.git_error.is_none());

    fs::write(dir.join("README.md"), "# edited\n").unwrap();
    fs::write(dir.join("scratch.txt"), "uncommitted\n").unwrap();
    let dirty = preflight::git_info(&dir, &host_env).unwrap();
    assert_eq!(dirty.candidate_sha.as_deref(), Some(head.as_str()));
    assert_eq!(dirty.dirty, Some(true));
    assert!(dirty.dirty_paths.iter().any(|p| p == " M README.md"));
    assert!(dirty.dirty_paths.iter().any(|p| p == "?? scratch.txt"));
    assert!(dirty.git_error.is_none());
}
