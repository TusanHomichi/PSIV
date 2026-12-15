#![cfg(target_os = "linux")]
//! Hermetic zero-Python signal-cancellation, real `psiv-gate` lock-lifetime,
//! waiting-point, partial-evidence, detached-stubborn-child reaping, and
//! healthy-run tests for `psiv-native-verify route` (`#887`).
//!
//! Reuses the shared real `psiv_gate::reservation` / `psiv_gate::supervise`
//! helpers from `tests/certification/signals/helpers.rs` and event-driven
//! FIFO / `inotify` readiness without polling loops.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use psiv_gate::lock_reporting::RUNNER_WAIT_ENV;
use psiv_native_verify::certification::{
    HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV,
};
use rustix::process::Signal;
use serde_json::json;

use crate::fake_tools::write_fake_godot_stub;
use crate::replay::godot::sh_single_quote;
use crate::replay::process::{ChildCleanupGuard, PidFilesCleanupGuard, read_pid_file};
use crate::replay::readiness::wait_for_wait_file;
use crate::replay::{setup_guard_godot, spawn_lock_holder};
use crate::run_root_common::sorted_names;
use crate::signal_helpers::{
    BIN, assert_dead_soon, assert_lock_released, is_lock_held, orphan_spawn_snippet, send_signal,
    setup_real_gate_wrapper, wait_child_output,
};
use crate::{LAUNCH_TIMEOUT, ReadyFifo, RouteFixture, read_json};

struct SignalGodotSpec<'a> {
    holder_pid_file: Option<&'a Path>,
    orphan_pid_file: &'a Path,
    ready_fifo: Option<&'a Path>,
    report_mode: &'a str,
    stubborn: bool,
    hold: bool,
}

fn setup_signal_fake_godot(dir: &Path, spec: &SignalGodotSpec<'_>) -> PathBuf {
    let bin = dir.join("bin/signal-fake-godot");
    let orphan_cmd = orphan_spawn_snippet(spec.orphan_pid_file, true);
    let mut preamble = String::new();
    preamble.push_str("printf 'synthetic godot run log\\n'\n");
    preamble.push_str("export FAKE_GODOT_LOG_TEXT='synthetic godot log\n'\n");
    preamble.push_str(&format!(
        "export FAKE_REPORT_MODE={}\n",
        sh_single_quote(spec.report_mode)
    ));
    preamble.push_str(&format!(
        "export FAKE_ORPHAN_CMD={}\n",
        sh_single_quote(&orphan_cmd)
    ));
    preamble.push_str(&format!(
        "export FAKE_ORPHAN_PID_FILE={}\n",
        sh_single_quote(&spec.orphan_pid_file.to_string_lossy())
    ));
    if let Some(holder_pid_file) = spec.holder_pid_file {
        preamble.push_str(&format!(
            "export FAKE_HOLDER_PID_FILE={}\n",
            sh_single_quote(&holder_pid_file.to_string_lossy())
        ));
    }
    if let Some(ready_fifo) = spec.ready_fifo {
        preamble.push_str(&format!(
            "export FAKE_READY_FIFO={}\n",
            sh_single_quote(&ready_fifo.to_string_lossy())
        ));
    }
    if spec.stubborn {
        preamble.push_str("export FAKE_STUBBORN='1'\n");
    }
    if spec.hold {
        preamble.push_str("export FAKE_HOLD_FOREVER='1'\n");
    } else {
        preamble.push_str("export FAKE_HOLD_MS='150'\n");
    }
    write_fake_godot_stub(&bin, "synthetic", &preamble)
}

fn spawn_real_gate_route(
    fixture: &RouteFixture,
    real_gate: &Path,
    godot_bin: &Path,
    out: &Path,
    extra_args: &[&str],
    extra_env: &[(&str, String)],
) -> Child {
    let mut cmd = Command::new(BIN);
    cmd.args([
        "route",
        "--root",
        fixture.checkout.source.to_str().unwrap(),
        "--gate-bin",
        real_gate.to_str().unwrap(),
        "--run-dir",
        fixture.run_dir.to_str().unwrap(),
        "--pack",
        fixture.pack.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--timeout",
        "60",
    ])
    .args(extra_args)
    .env("PSIV_GODOT", godot_bin)
    .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
    .env("HOME", &fixture.checkout.home)
    .env("GIT_CONFIG_NOSYSTEM", "1")
    .env("GIT_CONFIG_GLOBAL", fixture.checkout.home.join("gitconfig"))
    .env("GIT_CEILING_DIRECTORIES", &fixture.checkout.dir)
    .env_remove(HEAVY_LOCK_HELD_ENV)
    .env_remove(HEAVY_LOCK_CLASS_ENV)
    .env_remove(HEAVY_LOCK_SLOTS_ENV)
    .env_remove("PSIV_GATE_BINARY")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.spawn().expect("spawn psiv-native-verify route")
}

#[test]
fn route_cli_through_real_psiv_gate_healthy_run_reaps_detached_stubborn_and_releases_lock() {
    let fixture = RouteFixture::new("route-sig-healthy");
    let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
    let orphan_pid_file = fixture.checkout.dir.join("healthy-orphan.pid");
    let mut pid_guard = PidFilesCleanupGuard::new(vec![orphan_pid_file.clone()]);
    let signal_godot = setup_signal_fake_godot(
        &fixture.checkout.dir,
        &SignalGodotSpec {
            holder_pid_file: None,
            orphan_pid_file: &orphan_pid_file,
            ready_fifo: None,
            report_mode: "normal",
            stubborn: false,
            hold: false,
        },
    );
    let out = fixture.checkout.dir.join("out-healthy");

    let mut child = ChildCleanupGuard::new(spawn_real_gate_route(
        &fixture,
        &real_gate,
        &signal_godot,
        &out,
        &[],
        &[],
    ));
    let output = wait_child_output(child.take());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout={stdout}\nstderr={stderr}"
    );

    let orphan_pid = read_pid_file(&orphan_pid_file);
    assert_dead_soon(
        orphan_pid,
        "detached stubborn orphan after healthy route run",
    );
    pid_guard.disarm();
    assert_lock_released(&fixture.lock_file);

    let summary = read_json(&out.join("summary.json"));
    assert_eq!(summary["pass"], json!(true));
    assert_eq!(summary["identity_stable"], json!(true));
    assert_eq!(summary["mapped_library_matches_preflight"], json!(true));
    assert!(summary.get("interrupted").is_none());
    assert_eq!(
        sorted_names(&out.join("native-tape/run-root")),
        vec!["run-root.json"]
    );
}

#[test]
fn route_replay_sigterm_cancels_reaps_stubborn_orphan_flushes_partial_summary_and_releases_lock() {
    let fixture = RouteFixture::new("route-sig-replay-term");
    let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
    let ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("godot.ready.fifo"));
    let holder_pid_file = fixture.checkout.dir.join("replay-holder.pid");
    let orphan_pid_file = fixture.checkout.dir.join("replay-orphan.pid");
    let mut pid_guard =
        PidFilesCleanupGuard::new(vec![holder_pid_file.clone(), orphan_pid_file.clone()]);
    let signal_godot = setup_signal_fake_godot(
        &fixture.checkout.dir,
        &SignalGodotSpec {
            holder_pid_file: Some(&holder_pid_file),
            orphan_pid_file: &orphan_pid_file,
            ready_fifo: Some(ready_fifo.path()),
            report_mode: "truncated",
            stubborn: true,
            hold: true,
        },
    );
    let out = fixture.checkout.dir.join("out-term");

    let mut guard = ChildCleanupGuard::new(spawn_real_gate_route(
        &fixture,
        &real_gate,
        &signal_godot,
        &out,
        &[],
        &[],
    ));

    let godot_pid: u32 = ready_fifo
        .wait_line_or_child_exit(guard.child_mut(), LAUNCH_TIMEOUT)
        .unwrap_or_else(|err| panic!("fake-godot never signaled ready: {err}"))
        .parse()
        .expect("parse godot pid");
    let holder_pid = read_pid_file(&holder_pid_file);
    let orphan_pid = read_pid_file(&orphan_pid_file);
    assert!(
        is_lock_held(&fixture.lock_file),
        "heavy lock must be held while route replay is in flight"
    );

    let child_pid = guard.child_mut().id();
    send_signal(child_pid, Signal::TERM);
    // Lock must remain held while cleanup escalates through the stubborn
    // process group and detached stubborn orphan.
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        is_lock_held(&fixture.lock_file),
        "heavy lock released prematurely before descendants were reaped"
    );
    // A subsequent signal during grace must not overwrite SIGTERM (143).
    send_signal(child_pid, Signal::INT);

    let output = wait_child_output(guard.take());
    assert_eq!(
        output.status.code(),
        Some(143),
        "expected 128+SIGTERM (143)\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    assert_dead_soon(godot_pid, "fake godot after SIGTERM");
    assert_dead_soon(holder_pid, "synthetic extension holder after SIGTERM");
    assert_dead_soon(orphan_pid, "detached stubborn orphan after SIGTERM");
    pid_guard.disarm();
    assert_lock_released(&fixture.lock_file);

    let summary = read_json(&out.join("summary.json"));
    assert_eq!(summary["pass"], json!(false));
    assert_eq!(summary["identity_stable"], json!(false));
    assert!(
        summary["interrupted"]
            .as_str()
            .is_some_and(|s| s.contains("SIGTERM") || s.contains("interrupted")),
        "summary={summary}"
    );
    let receipt = read_json(&out.join("native-tape/receipt.json"));
    assert_eq!(receipt["pass"], json!(false));
    assert_eq!(receipt["interrupted"], json!("interrupted by SIGTERM"));
    assert_eq!(receipt["identity_stable"], json!(false));
    assert_eq!(receipt["mapped_library_matches_preflight"], json!(true));
    assert!(receipt["native_report"].is_null());
    assert!(out.join("native-tape/native.json").is_file());
    assert_eq!(
        fs::read_to_string(out.join("native-tape/godot-run.log")).expect("partial run log"),
        "synthetic godot run log\n"
    );
    assert_eq!(
        sorted_names(&out.join("native-tape/run-root")),
        vec!["run-root.json"]
    );
}

#[test]
fn continue_probes_sigterm_during_cutter_cancels_releases_run_root_and_flushes_partial_summary() {
    let fixture = RouteFixture::new("route-sig-continue-cutter");
    let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
    let ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("cutter.ready.fifo"));
    let orphan_pid_file = fixture.checkout.dir.join("cutter-orphan.pid");
    let mut pid_guard = PidFilesCleanupGuard::new(vec![orphan_pid_file.clone()]);
    let orphan_cmd = orphan_spawn_snippet(&orphan_pid_file, true);
    let out = fixture.checkout.dir.join("out-continue-term");

    let mut guard = ChildCleanupGuard::new(spawn_real_gate_route(
        &fixture,
        &real_gate,
        &fixture.godot_bin,
        &out,
        &[
            "--continue-probes",
            "--campaign-bin",
            fixture.campaign_bin.to_str().unwrap(),
        ],
        &[
            (
                "FAKE_CAMPAIGN_READY_FIFO",
                ready_fifo.path().display().to_string(),
            ),
            ("FAKE_CAMPAIGN_STUBBORN", "1".to_owned()),
            ("FAKE_CAMPAIGN_ORPHAN_CMD", orphan_cmd),
            (
                "FAKE_CAMPAIGN_ORPHAN_PID_FILE",
                orphan_pid_file.display().to_string(),
            ),
        ],
    ));

    let cutter_pid: u32 = ready_fifo
        .wait_line_or_child_exit(guard.child_mut(), LAUNCH_TIMEOUT)
        .unwrap_or_else(|err| panic!("fake-campaign cutter never signaled ready: {err}"))
        .parse()
        .expect("parse cutter pid");
    let orphan_pid = read_pid_file(&orphan_pid_file);
    assert!(is_lock_held(&fixture.lock_file));

    send_signal(guard.child_mut().id(), Signal::TERM);
    let output = wait_child_output(guard.take());
    assert_eq!(
        output.status.code(),
        Some(143),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    assert_dead_soon(cutter_pid, "fake campaign cutter after SIGTERM");
    assert_dead_soon(orphan_pid, "cutter detached orphan after SIGTERM");
    pid_guard.disarm();
    assert_lock_released(&fixture.lock_file);

    let summary = read_json(&out.join("continue-summary.json"));
    assert_eq!(summary["pass"], json!(false));
    assert!(
        summary["interrupted"]
            .as_str()
            .is_some_and(|s| s.contains("SIGTERM") || s.contains("interrupted")),
        "summary={summary}"
    );
    assert_eq!(summary["chapters"].as_array().unwrap().len(), 1);
    assert_eq!(sorted_names(&out.join("run-root")), vec!["run-root.json"]);
    assert!(!out.join("continue/01-holt").exists());
}

#[test]
fn continue_probes_sigterm_during_probe_replay_stops_remaining_chapters_and_releases_run_roots() {
    let fixture = RouteFixture::new("route-sig-continue-replay");
    let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
    let ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("probe-godot.ready.fifo"));
    let holder_pid_file = fixture.checkout.dir.join("probe-holder.pid");
    let orphan_pid_file = fixture.checkout.dir.join("probe-orphan.pid");
    let mut pid_guard =
        PidFilesCleanupGuard::new(vec![holder_pid_file.clone(), orphan_pid_file.clone()]);
    let signal_godot = setup_signal_fake_godot(
        &fixture.checkout.dir,
        &SignalGodotSpec {
            holder_pid_file: Some(&holder_pid_file),
            orphan_pid_file: &orphan_pid_file,
            ready_fifo: Some(ready_fifo.path()),
            report_mode: "normal",
            stubborn: true,
            hold: true,
        },
    );
    let out = fixture.checkout.dir.join("out-continue-replay-term");

    let mut guard = ChildCleanupGuard::new(spawn_real_gate_route(
        &fixture,
        &real_gate,
        &signal_godot,
        &out,
        &[
            "--continue-probes",
            "--campaign-bin",
            fixture.campaign_bin.to_str().unwrap(),
        ],
        &[(
            "FAKE_CAMPAIGN_LOG",
            fixture.campaign_log.display().to_string(),
        )],
    ));

    let godot_pid: u32 = ready_fifo
        .wait_line_or_child_exit(guard.child_mut(), LAUNCH_TIMEOUT)
        .unwrap_or_else(|err| panic!("probe fake-godot never signaled ready: {err}"))
        .parse()
        .expect("parse probe godot pid");
    let holder_pid = read_pid_file(&holder_pid_file);
    let orphan_pid = read_pid_file(&orphan_pid_file);
    assert!(is_lock_held(&fixture.lock_file));

    send_signal(guard.child_mut().id(), Signal::TERM);
    let output = wait_child_output(guard.take());
    assert_eq!(
        output.status.code(),
        Some(143),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    assert_dead_soon(godot_pid, "probe fake godot after SIGTERM");
    assert_dead_soon(holder_pid, "probe extension holder after SIGTERM");
    assert_dead_soon(orphan_pid, "probe detached orphan after SIGTERM");
    pid_guard.disarm();
    assert_lock_released(&fixture.lock_file);

    let summary = read_json(&out.join("continue-summary.json"));
    assert_eq!(summary["pass"], json!(false));
    assert!(
        summary["interrupted"]
            .as_str()
            .is_some_and(|s| s.contains("SIGTERM") || s.contains("interrupted")),
        "summary={summary}"
    );
    assert_eq!(
        summary["chapters"].as_array().unwrap().len(),
        1,
        "must stop after interrupted chapter 0 without running chapters 1..2"
    );
    let probe_receipt = read_json(&out.join("continue/00-academy/native/receipt.json"));
    assert_eq!(probe_receipt["pass"], json!(false));
    assert_eq!(
        probe_receipt["interrupted"],
        json!("interrupted by SIGTERM")
    );
    assert_eq!(probe_receipt["identity_stable"], json!(false));
    assert_eq!(
        probe_receipt["mapped_library_matches_preflight"],
        json!(true)
    );
    assert_eq!(
        fs::read_to_string(out.join("continue/00-academy/native/godot-run.log"))
            .expect("partial probe run log"),
        "synthetic godot run log\n"
    );
    assert_eq!(sorted_names(&out.join("run-root")), vec!["run-root.json"]);
    assert_eq!(
        sorted_names(&out.join("continue/00-academy/native/run-root")),
        vec!["run-root.json"]
    );
    assert!(!out.join("continue/01-holt").exists());
}

#[test]
fn waiting_route_sigint_exits_promptly_without_creating_out_or_disturbing_holder() {
    let fixture = RouteFixture::new("route-sig-wait");
    let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
    let holder_ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("holder.ready.fifo"));
    let holder_release_fifo = ReadyFifo::create(fixture.checkout.dir.join("holder.release.fifo"));
    let godot_started = fixture.checkout.dir.join("godot-must-not-run");
    let waits_dir = fixture.checkout.dir.join("waits");
    fs::create_dir_all(&waits_dir).unwrap();

    let mut holder = spawn_lock_holder(
        &fixture.checkout.dir,
        &real_gate,
        &fixture.lock_file,
        &holder_ready_fifo,
        &holder_release_fifo,
    );
    let held = holder_ready_fifo
        .wait_line_or_child_exit(holder.child_mut(), LAUNCH_TIMEOUT)
        .unwrap_or_else(|err| panic!("exclusive holder never ready: {err}"));
    assert_eq!(held, "held");
    assert!(is_lock_held(&fixture.lock_file));

    let guard_godot = setup_guard_godot(&fixture.checkout.dir, &godot_started);
    let out = fixture.checkout.dir.join("out-waiting");
    let mut waiter = ChildCleanupGuard::new(spawn_real_gate_route(
        &fixture,
        &real_gate,
        &guard_godot,
        &out,
        &[],
        &[(RUNNER_WAIT_ENV, waits_dir.display().to_string())],
    ));
    wait_for_wait_file("route", waiter.child_mut(), &waits_dir, LAUNCH_TIMEOUT);
    assert!(!out.exists(), "waiter must not create --out while queued");

    send_signal(waiter.child_mut().id(), Signal::INT);
    let output = wait_child_output(waiter.take());
    assert_eq!(
        output.status.code(),
        Some(130),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!out.exists(), "cancelled waiter must not create --out");
    assert!(
        !godot_started.exists(),
        "cancelled waiter must not launch Godot"
    );
    let remaining_waits: Vec<_> = fs::read_dir(&waits_dir)
        .expect("read waits dir")
        .filter_map(Result::ok)
        .filter(|e| e.path().is_file())
        .collect();
    assert!(
        remaining_waits.is_empty(),
        "cancelled waiter must clean PROJ_WAIT_DIR: {remaining_waits:?}"
    );
    assert!(
        is_lock_held(&fixture.lock_file),
        "active holder must retain its lock"
    );

    holder_release_fifo.write_line("go");
    let holder_out = wait_child_output(holder.take());
    assert!(
        holder_out.status.success(),
        "holder failed: stderr={}",
        String::from_utf8_lossy(&holder_out.stderr)
    );
    assert_lock_released(&fixture.lock_file);
}

#[test]
fn sigterm_interrupts_a_refusal_on_a_full_stderr_pipe() {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};

    let fx = RouteFixture::new("route-full-stderr");
    let (reader, writer) = crate::replay::process::full_pipe();
    // Opening the chapter report proves supervision is installed. The existing
    // output directory then forces a diagnostic before any lock or launch.
    let ready = inotify::init(CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&ready, fx.run_dir.join("report.json"), WatchFlags::OPEN).unwrap();
    let mut child = ChildCleanupGuard::new(
        fx.base_command()
            .arg("--run-dir")
            .arg(&fx.run_dir)
            .arg("--out")
            .arg(&fx.run_dir)
            .stdout(Stdio::from(writer.try_clone().unwrap()))
            .stderr(Stdio::from(writer))
            .spawn()
            .unwrap(),
    );
    let mut events = [PollFd::new(&ready, PollFlags::IN)];
    let wait = Timespec::try_from(LAUNCH_TIMEOUT).unwrap();
    assert_eq!(poll(&mut events, Some(&wait)).unwrap(), 1);
    send_signal(child.child_mut().id(), Signal::TERM);
    let output = wait_child_output(child.take());
    drop(reader);
    assert_eq!(output.status.code(), Some(143), "{output:?}");
    assert!(!fx.run_dir.join("summary.json").exists());
    assert!(!fx.gate_log.exists());
}
