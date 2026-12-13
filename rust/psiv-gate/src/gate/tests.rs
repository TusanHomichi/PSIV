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
    let mut calls = 0;
    let records = lanes::run(&plan, &root, &root, "exclusive", |samples| {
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
    let error = lanes::run(&plan, &root, &root, "exclusive", |samples| {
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
