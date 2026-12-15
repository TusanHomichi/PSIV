#![cfg(target_os = "linux")]
//! Hermetic signal-cancellation, lock-lifetime, waiting-point, partial-evidence,
//! detached-stubborn-child reaping, and healthy-run tests for
//! `psiv-native-verify tape` (`#887`).
//!
//! Reuses the shared real `psiv_gate::reservation` / `psiv_gate::supervise`
//! helpers from `tests/certification/signals/helpers.rs` with zero real Godot,
//! Xvfb, ROM, pack, or capture inputs.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use psiv_gate::lock_reporting::RUNNER_WAIT_ENV;
use psiv_native_verify::certification::{
    HEAVY_LOCK_CLASS_ENV, HEAVY_LOCK_HELD_ENV, HEAVY_LOCK_SLOTS_ENV,
};
use psiv_native_verify::sha256;
use rustix::process::{Pid, Signal, kill_process};
use serde_json::json;

use crate::fake_godot::{sh_single_quote, write_fake_godot_stub};
use crate::run_root_common::sorted_names;
use crate::signal_helpers::{
    BIN, assert_dead_soon, assert_lock_released, is_lock_held, orphan_spawn_snippet, send_signal,
    setup_real_gate_wrapper, wait_child_output, write_executable,
};
use crate::{
    LAUNCH_TIMEOUT, ReadyFifo, TEST_GODOT_VERSION, TapeFixture, read_receipt, wait_exited_briefly,
};

struct ChildCleanupGuard(Option<Child>);

impl ChildCleanupGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn child_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("active child")
    }

    fn take(&mut self) -> Child {
        self.0.take().expect("active child")
    }
}

impl Drop for ChildCleanupGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take()
            && child.try_wait().ok().flatten().is_none()
        {
            if let Ok(raw) = i32::try_from(child.id())
                && let Some(pid) = Pid::from_raw(raw)
            {
                let _ = kill_process(pid, Signal::TERM);
            }
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if child.try_wait().ok().flatten().is_some() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

struct PidFilesCleanupGuard {
    files: Vec<PathBuf>,
    armed: bool,
}

impl PidFilesCleanupGuard {
    fn new(files: Vec<PathBuf>) -> Self {
        Self { files, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PidFilesCleanupGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for path in &self.files {
            if let Ok(text) = fs::read_to_string(path)
                && let Ok(pid) = text.trim().parse::<u32>()
                && let Ok(raw) = i32::try_from(pid)
                && let Some(pid) = Pid::from_raw(raw)
            {
                let _ = kill_process(pid, Signal::KILL);
            }
        }
    }
}

fn read_pid_file(path: &Path) -> u32 {
    fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("read pid file {}: {err}", path.display()))
        .trim()
        .parse()
        .unwrap_or_else(|err| panic!("parse pid file {}: {err}", path.display()))
}

struct SignalGodotSpec<'a> {
    godot_pid_file: Option<&'a Path>,
    holder_pid_file: Option<&'a Path>,
    grand_pid_file: Option<&'a Path>,
    orphan_pid_file: &'a Path,
    ready_fifo: Option<&'a Path>,
    report_mode: &'a str,
    snapshot_bytes: &'a str,
    stubborn: bool,
    hold: bool,
}

/// Synthetic Godot executable for tape supervision tests: runs the direct Rust
/// fake-Godot helper, owns a pipe-backed process executing the run root's
/// snapshotted `/bin/sh` extension (so Linux `/proc/<pid>/maps` records its
/// real path and inode), isolates `libtest` output from `godot-run.log`,
/// writes partial logs/snapshot/report, spawns a detached `setsid` stubborn
/// orphan (and optional PGID grandchild), and either holds at an in-flight
/// waiting point or exits cleanly.
fn setup_signal_fake_godot(dir: &Path, spec: &SignalGodotSpec<'_>) -> PathBuf {
    let bin = dir.join("bin/signal-fake-godot");
    let orphan_cmd = orphan_spawn_snippet(spec.orphan_pid_file, true);
    let mut preamble = String::new();
    preamble.push_str("printf 'synthetic godot run log\\n'\n");
    preamble.push_str("export FAKE_GODOT_LOG_TEXT='synthetic godot log\n'\n");
    preamble.push_str(&format!(
        "export FAKE_SNAPSHOT_BYTES={}\n",
        sh_single_quote(spec.snapshot_bytes)
    ));
    match spec.report_mode {
        "pass" => {}
        "truncated" => {
            preamble.push_str(&format!(
                "export FAKE_RAW_REPORT={}\n",
                sh_single_quote(r#"{"result": "pass", "partial": [1, "#)
            ));
        }
        "none" => {
            preamble.push_str("export FAKE_SKIP_REPORT='1'\n");
        }
        other => panic!("unsupported signal report_mode: {other:?}"),
    }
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
    if let Some(grand_pid_file) = spec.grand_pid_file {
        preamble.push_str(&format!(
            "export FAKE_GRAND_PID_FILE={}\n",
            sh_single_quote(&grand_pid_file.to_string_lossy())
        ));
    }
    if let Some(godot_pid_file) = spec.godot_pid_file {
        preamble.push_str(&format!(
            "export FAKE_READY_FILE={}\n",
            sh_single_quote(&godot_pid_file.to_string_lossy())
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

fn spawn_real_gate_tape(
    fixture: &TapeFixture,
    real_gate: &Path,
    godot_bin: &Path,
    out: &Path,
    extra_env: &[(&str, &Path)],
) -> Child {
    let mut cmd = Command::new(BIN);
    cmd.args([
        "tape",
        "--root",
        fixture.checkout.source.to_str().unwrap(),
        "--gate-bin",
        real_gate.to_str().unwrap(),
        "--tape",
        fixture.tape.to_str().unwrap(),
        "--pack",
        fixture.pack.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--timeout",
        "60",
    ])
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
    cmd.spawn().expect("spawn psiv-native-verify tape")
}

fn dir_has_regular_file(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .filter_map(Result::ok)
            .any(|entry| entry.path().is_file())
    })
}

fn wait_for_wait_file(child: &mut Child, waits_dir: &Path, timeout: Duration) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    use rustix::io::{Errno, read};
    use std::os::fd::AsFd;

    let inotify_fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)
        .expect("inotify_init1 for waits dir");
    inotify::add_watch(
        &inotify_fd,
        waits_dir,
        WatchFlags::CREATE | WatchFlags::MOVED_TO,
    )
    .unwrap_or_else(|err| panic!("inotify_add_watch {}: {err}", waits_dir.display()));

    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 4096];
    loop {
        if dir_has_regular_file(waits_dir) {
            return;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            panic!(
                "timed out after {timeout:?} waiting for PROJ_WAIT_DIR file in {}",
                waits_dir.display()
            );
        };
        let wait = Timespec::try_from(remaining).expect("valid poll timeout");
        let mut fds = Vec::with_capacity(2);
        fds.push(PollFd::from_borrowed_fd(inotify_fd.as_fd(), PollFlags::IN));
        if let Some(stderr) = child.stderr.as_ref() {
            fds.push(PollFd::from_borrowed_fd(stderr.as_fd(), PollFlags::empty()));
        }
        match poll(&mut fds, Some(&wait)) {
            Err(err) if err == Errno::INTR => continue,
            Err(err) => panic!("poll waiting tape process: {err}"),
            Ok(0) => continue,
            Ok(_) => {}
        }
        let inotify_ready = fds[0].revents().contains(PollFlags::IN);
        let child_hup = fds
            .get(1)
            .is_some_and(|fd| fd.revents().intersects(PollFlags::HUP | PollFlags::ERR));
        drop(fds);

        if inotify_ready {
            loop {
                match read(&inotify_fd, &mut buf[..]) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(err)
                        if err == Errno::INTR
                            || err == Errno::AGAIN
                            || err == Errno::WOULDBLOCK =>
                    {
                        break;
                    }
                    Err(err) => panic!("read inotify {}: {err}", waits_dir.display()),
                }
            }
            if dir_has_regular_file(waits_dir) {
                return;
            }
        }
        if child_hup {
            let status = wait_exited_briefly(child, Duration::from_secs(1));
            let mut stdout = String::new();
            let mut stderr = String::new();
            if let Some(mut out) = child.stdout.take() {
                let _ = std::io::Read::read_to_string(&mut out, &mut stdout);
            }
            if let Some(mut err) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut err, &mut stderr);
            }
            panic!(
                "waiting tape process exited early ({status:?}) before creating wait file in {}\nstdout:\n{stdout}\nstderr:\n{stderr}",
                waits_dir.display()
            );
        }
    }
}

#[test]
fn tape_cli_through_real_psiv_gate_healthy_run_reaps_detached_stubborn_and_releases_lock() {
    let fixture = TapeFixture::new("tape-sig-healthy");
    let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
    let orphan_pid_file = fixture.checkout.dir.join("healthy-orphan.pid");
    let mut pid_guard = PidFilesCleanupGuard::new(vec![orphan_pid_file.clone()]);
    let fake_godot = setup_signal_fake_godot(
        &fixture.checkout.dir,
        &SignalGodotSpec {
            godot_pid_file: None,
            holder_pid_file: None,
            grand_pid_file: None,
            orphan_pid_file: &orphan_pid_file,
            ready_fifo: None,
            report_mode: "pass",
            snapshot_bytes: "healthy-snapshot",
            stubborn: false,
            hold: false,
        },
    );
    let out = fixture.checkout.dir.join("out-healthy");

    let mut child = ChildCleanupGuard::new(spawn_real_gate_tape(
        &fixture,
        &real_gate,
        &fake_godot,
        &out,
        &[],
    ));
    let output = wait_child_output(child.take());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("native tape: PASS;"), "{stdout}");

    let orphan_pid = read_pid_file(&orphan_pid_file);
    assert_dead_soon(orphan_pid, "healthy run detached stubborn orphan");
    pid_guard.disarm();
    assert_lock_released(&fixture.lock_file);
    assert_eq!(sorted_names(&out.join("run-root")), vec!["run-root.json"]);

    let receipt = read_receipt(&out);
    assert_eq!(receipt["pass"], json!(true));
    assert_eq!(receipt["identity_stable"], json!(true));
    assert_eq!(receipt["mapped_library_matches_preflight"], json!(true));
    assert_eq!(
        receipt["snapshot_sha256"],
        json!(sha256(b"healthy-snapshot"))
    );
    assert!(
        receipt.get("interrupted").is_none(),
        "healthy receipt must omit interrupted key: {receipt}"
    );
}

#[test]
fn tape_cli_through_real_psiv_gate_handles_sigint_sigterm_sighup_reaps_detached_stubborn_and_preserves_partial_evidence()
 {
    let cases = [
        (Signal::INT, "SIGINT", 130, "truncated", false),
        (Signal::TERM, "SIGTERM", 143, "pass", true),
        (Signal::HUP, "SIGHUP", 129, "none", false),
    ];

    for (signal, sig_name, expected_code, report_mode, stubborn) in cases {
        let fixture = TapeFixture::new(&format!("tape-sig-real-gate-{sig_name}"));
        let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
        let godot_pid_file = fixture.checkout.dir.join("godot.pid");
        let holder_pid_file = fixture.checkout.dir.join("holder.pid");
        let grand_pid_file = fixture.checkout.dir.join("grand.pid");
        let orphan_pid_file = fixture.checkout.dir.join("orphan.pid");
        let ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("godot-ready.fifo"));
        let mut pid_guard = PidFilesCleanupGuard::new(vec![
            godot_pid_file.clone(),
            holder_pid_file.clone(),
            grand_pid_file.clone(),
            orphan_pid_file.clone(),
        ]);
        let snapshot_text = format!("partial-{sig_name}");
        let fake_godot = setup_signal_fake_godot(
            &fixture.checkout.dir,
            &SignalGodotSpec {
                godot_pid_file: Some(&godot_pid_file),
                holder_pid_file: Some(&holder_pid_file),
                grand_pid_file: Some(&grand_pid_file),
                orphan_pid_file: &orphan_pid_file,
                ready_fifo: Some(ready_fifo.path()),
                report_mode,
                snapshot_bytes: &snapshot_text,
                stubborn,
                hold: true,
            },
        );
        let out = fixture.checkout.dir.join(format!("out-{sig_name}"));

        let mut child = ChildCleanupGuard::new(spawn_real_gate_tape(
            &fixture,
            &real_gate,
            &fake_godot,
            &out,
            &[],
        ));
        let godot_pid: u32 = ready_fifo
            .wait_line_or_child_exit(child.child_mut(), LAUNCH_TIMEOUT)
            .unwrap_or_else(|err| panic!("{sig_name}: fake-godot never signaled ready: {err}"))
            .parse()
            .expect("parse godot pid");
        let holder_pid = read_pid_file(&holder_pid_file);
        let grand_pid = read_pid_file(&grand_pid_file);
        let orphan_pid = read_pid_file(&orphan_pid_file);
        assert!(
            is_lock_held(&fixture.lock_file),
            "{sig_name}: real psiv-gate heavy lock must be held while tape replays"
        );

        let child_pid = child.child_mut().id();
        send_signal(child_pid, signal);
        // Heavy lock must stay held while cleanup escalates through the
        // stubborn process group and detached stubborn orphan.
        std::thread::sleep(Duration::from_millis(250));
        assert!(
            is_lock_held(&fixture.lock_file),
            "{sig_name}: heavy lock released prematurely before descendants were reaped"
        );
        if signal == Signal::TERM {
            // A subsequent signal during grace must not overwrite the first
            // stop signal (SIGTERM / 143).
            send_signal(child_pid, Signal::INT);
        }

        let output = wait_child_output(child.take());
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "sig={sig_name}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );

        assert_dead_soon(godot_pid, &format!("{sig_name} fake-godot"));
        assert_dead_soon(
            holder_pid,
            &format!("{sig_name} synthetic extension holder"),
        );
        assert_dead_soon(grand_pid, &format!("{sig_name} PGID grandchild"));
        assert_dead_soon(orphan_pid, &format!("{sig_name} detached stubborn orphan"));
        pid_guard.disarm();
        assert_lock_released(&fixture.lock_file);
        assert_eq!(sorted_names(&out.join("run-root")), vec!["run-root.json"]);

        let receipt = read_receipt(&out);
        assert_eq!(
            receipt["pass"],
            json!(false),
            "{sig_name}: interrupted receipt must never pass"
        );
        assert_eq!(
            receipt["interrupted"],
            json!(format!("interrupted by {sig_name}")),
            "{sig_name}"
        );
        assert_eq!(receipt["identity_stable"], json!(false), "{sig_name}");
        assert_eq!(
            receipt["mapped_library_matches_preflight"],
            json!(true),
            "{sig_name}: mapped_extension={}",
            receipt["mapped_extension"]
        );
        assert_eq!(
            receipt["snapshot_sha256"],
            json!(sha256(snapshot_text.as_bytes())),
            "{sig_name}: partial snapshot evidence must be preserved"
        );
        assert_eq!(
            fs::read_to_string(out.join("godot-run.log")).expect("partial run log"),
            "synthetic godot run log\n"
        );
        match report_mode {
            "pass" => assert_eq!(receipt["native_report"]["result"], json!("pass")),
            "truncated" => {
                assert!(receipt["native_report"].is_null());
                assert!(out.join("native.json").is_file());
            }
            "none" => assert!(receipt["native_report"].is_null()),
            _ => unreachable!(),
        }
        assert!(
            stdout.contains(&format!("native tape: interrupted by {sig_name};"))
                && stdout.contains("receipt="),
            "sig={sig_name}\nstdout:\n{stdout}"
        );
    }
}

#[test]
fn tape_cli_direct_admitted_worker_handles_sigint_sigterm_sighup_and_reaps_detached_stubborn() {
    for (signal, sig_name, expected_code) in [
        (Signal::INT, "SIGINT", 130),
        (Signal::TERM, "SIGTERM", 143),
        (Signal::HUP, "SIGHUP", 129),
    ] {
        let fixture = TapeFixture::new(&format!("tape-sig-admitted-{sig_name}"));
        let _holder = fixture.hold("godot");
        let godot_pid_file = fixture.checkout.dir.join("godot.pid");
        let holder_pid_file = fixture.checkout.dir.join("holder.pid");
        let orphan_pid_file = fixture.checkout.dir.join("orphan.pid");
        let ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("admitted-ready.fifo"));
        let mut pid_guard = PidFilesCleanupGuard::new(vec![
            godot_pid_file.clone(),
            holder_pid_file.clone(),
            orphan_pid_file.clone(),
        ]);
        let fake_godot = setup_signal_fake_godot(
            &fixture.checkout.dir,
            &SignalGodotSpec {
                godot_pid_file: Some(&godot_pid_file),
                holder_pid_file: Some(&holder_pid_file),
                grand_pid_file: None,
                orphan_pid_file: &orphan_pid_file,
                ready_fifo: Some(ready_fifo.path()),
                report_mode: "none",
                snapshot_bytes: "admitted-partial",
                stubborn: true,
                hold: true,
            },
        );
        let out = fixture
            .checkout
            .dir
            .join(format!("out-admitted-{sig_name}"));

        fixture.start_from_save(&fixture.probe_save);
        // A stop while the driver owns the frozen declarations must not
        // report the original values as fresh postflight measurements.
        let points = fixture.checkout.dir.join("points.json");
        fs::write(
            &points,
            json!([{
                "frame": 5, "label": "early", "expect_save": fixture.probe_save,
            }])
            .to_string(),
        )
        .unwrap();
        let mut child = ChildCleanupGuard::new(
            Command::new(BIN)
                .args([
                    "tape",
                    "--internal-held-replay",
                    "--gate-bin",
                    fixture.gate_bin.to_str().unwrap(),
                    "--from-save",
                    fixture.probe_save.to_str().unwrap(),
                    "--checkpoints",
                    points.to_str().unwrap(),
                    "--root",
                    fixture.checkout.source.to_str().unwrap(),
                    "--tape",
                    fixture.tape.to_str().unwrap(),
                    "--pack",
                    fixture.pack.to_str().unwrap(),
                    "--out",
                    out.to_str().unwrap(),
                    "--timeout",
                    "60",
                ])
                .env("PSIV_GODOT", &fake_godot)
                .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
                .env(HEAVY_LOCK_HELD_ENV, &fixture.lock_file)
                .env(HEAVY_LOCK_CLASS_ENV, "godot")
                .env(HEAVY_LOCK_SLOTS_ENV, "1")
                .env("HOME", &fixture.checkout.home)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", fixture.checkout.home.join("gitconfig"))
                .env("GIT_CEILING_DIRECTORIES", &fixture.checkout.dir)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn admitted tape worker"),
        );

        let godot_pid: u32 = ready_fifo
            .wait_line_or_child_exit(child.child_mut(), LAUNCH_TIMEOUT)
            .unwrap_or_else(|err| {
                panic!("admitted {sig_name}: fake-godot never signaled ready: {err}")
            })
            .parse()
            .expect("parse godot pid");
        let holder_pid = read_pid_file(&holder_pid_file);
        let orphan_pid = read_pid_file(&orphan_pid_file);
        fs::write(&fixture.probe_save, b"changed during replay").unwrap();
        send_signal(child.child_mut().id(), signal);

        let output = wait_child_output(child.take());
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "sig={sig_name}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_dead_soon(godot_pid, &format!("admitted {sig_name} fake-godot"));
        assert_dead_soon(
            holder_pid,
            &format!("admitted {sig_name} synthetic extension holder"),
        );
        assert_dead_soon(
            orphan_pid,
            &format!("admitted {sig_name} detached stubborn orphan"),
        );
        pid_guard.disarm();
        assert_eq!(sorted_names(&out.join("run-root")), vec!["run-root.json"]);
        let receipt = read_receipt(&out);
        assert_eq!(receipt["pass"], json!(false));
        assert_eq!(
            receipt["interrupted"],
            json!(format!("interrupted by {sig_name}"))
        );
        assert_eq!(receipt["mapped_library_matches_preflight"], json!(true));
        assert!(receipt["source_sha256_before"].is_string());
        assert_eq!(
            receipt["checkpoint_saves_sha256"]["early"],
            receipt["source_sha256_before"]
        );
        assert_eq!(receipt["checkpoint_saves_stable"], false);
        assert_eq!(receipt["identity_stable"], false);
        for field in [
            "source_sha256_after",
            "source_identity_after",
            "tape_sha256",
            "pack_manifest_sha256",
        ] {
            assert_eq!(
                receipt.get(field),
                Some(&serde_json::Value::Null),
                "{field}"
            );
        }
    }
}

#[test]
fn tape_cli_cancelled_at_heavy_lock_waiting_point_handles_sigint_sigterm_sighup() {
    for (signal, sig_name, expected_code) in [
        (Signal::INT, "SIGINT", 130),
        (Signal::TERM, "SIGTERM", 143),
        (Signal::HUP, "SIGHUP", 129),
    ] {
        let fixture = TapeFixture::new(&format!("tape-sig-wait-{sig_name}"));
        let real_gate = setup_real_gate_wrapper(&fixture.checkout.dir);
        let waits_dir = fixture.checkout.dir.join("waits");
        fs::create_dir_all(&waits_dir).expect("create waits dir");
        let holder_ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("holder.ready.fifo"));
        let holder_release_fifo =
            ReadyFifo::create(fixture.checkout.dir.join("holder.release.fifo"));
        let godot_started = fixture.checkout.dir.join("godot-must-not-run");

        let hold_script = fixture.checkout.dir.join("bin/hold-lock");
        write_executable(
            &hold_script,
            &format!(
                "#!/bin/sh\n\
                 set -eu\n\
                 printf 'held\\n' > '{ready}'\n\
                 IFS= read -r _ < '{release}' || true\n",
                ready = holder_ready_fifo.path().display(),
                release = holder_release_fifo.path().display(),
            ),
        );

        let mut holder = ChildCleanupGuard::new(
            Command::new(&real_gate)
                .args(["lock", "run", "--class", "exclusive", "--"])
                .arg(&hold_script)
                .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
                .env_remove(HEAVY_LOCK_HELD_ENV)
                .env_remove(HEAVY_LOCK_CLASS_ENV)
                .env_remove(HEAVY_LOCK_SLOTS_ENV)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn exclusive holder"),
        );
        let held = holder_ready_fifo
            .wait_line_or_child_exit(holder.child_mut(), LAUNCH_TIMEOUT)
            .unwrap_or_else(|err| panic!("{sig_name}: exclusive holder never ready: {err}"));
        assert_eq!(held, "held");
        assert!(
            is_lock_held(&fixture.lock_file),
            "{sig_name}: exclusive holder must hold heavy lock"
        );

        let guard_godot = fixture.checkout.dir.join("bin/guard-godot");
        write_executable(
            &guard_godot,
            &format!(
                "#!/bin/sh\n\
                 if [ \"${{1:-}}\" = '--version' ]; then\n\
                   echo '{version}.stable.official.synthetic'\n\
                   exit 0\n\
                 fi\n\
                 printf 'ran\\n' > '{started}'\n\
                 exit 99\n",
                version = TEST_GODOT_VERSION,
                started = godot_started.display(),
            ),
        );
        let out = fixture.checkout.dir.join(format!("out-wait-{sig_name}"));
        let mut waiting_tape = ChildCleanupGuard::new(spawn_real_gate_tape(
            &fixture,
            &real_gate,
            &guard_godot,
            &out,
            &[(RUNNER_WAIT_ENV, &waits_dir)],
        ));

        wait_for_wait_file(waiting_tape.child_mut(), &waits_dir, LAUNCH_TIMEOUT);
        assert!(
            !out.exists(),
            "{sig_name}: output directory must not be created while waiting for heavy lock"
        );

        send_signal(waiting_tape.child_mut().id(), signal);
        let output = wait_child_output(waiting_tape.take());
        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "waiting-point sig={sig_name}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !out.exists(),
            "{sig_name}: cancelled waiter must not create output directory"
        );
        assert!(
            !godot_started.exists(),
            "{sig_name}: cancelled waiter must not launch Godot"
        );
        let remaining_waits: Vec<_> = fs::read_dir(&waits_dir)
            .expect("read waits dir")
            .filter_map(Result::ok)
            .filter(|e| e.path().is_file())
            .collect();
        assert!(
            remaining_waits.is_empty(),
            "{sig_name}: cancelled waiter must clean PROJ_WAIT_DIR: {remaining_waits:?}"
        );
        assert!(
            is_lock_held(&fixture.lock_file),
            "{sig_name}: exclusive holder must remain undisturbed"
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
}

#[test]
fn sigterm_with_a_full_stdout_pipe_revokes_a_passing_receipt_without_a_reader() {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    use rustix::io::{Errno, write};

    let fixture = TapeFixture::new("tape-full-stdout");
    let ready = ReadyFifo::create(fixture.checkout.dir.join("driver-ready.fifo"));
    let out = fixture.checkout.dir.join("replay");
    let (reader, writer) = std::io::pipe().expect("stdout pipe");
    let flags = fcntl_getfl(&writer).unwrap();
    fcntl_setfl(&writer, flags | OFlags::NONBLOCK).unwrap();
    loop {
        match write(&writer, &[0; 4096]) {
            Ok(0) => panic!("zero length write"),
            Ok(_) | Err(Errno::INTR) => {}
            Err(Errno::AGAIN) => break,
            Err(error) => panic!("fill stdout: {error}"),
        }
    }
    fcntl_setfl(&writer, flags).unwrap();
    let mut child = ChildCleanupGuard::new(
        // Use linked admission. The external test gate writes its test-runner
        // banner to stdout before it has launched the verifier.
        Command::new(BIN)
            .env_clear()
            .env("HOME", &fixture.checkout.home)
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", fixture.checkout.home.join("gitconfig"))
            .env("PSIV_HEAVY_LOCK", &fixture.lock_file)
            .env("PSIV_GODOT", &fixture.godot_bin)
            .arg("tape")
            .arg("--root")
            .arg(&fixture.checkout.source)
            .arg("--tape")
            .arg(&fixture.tape)
            .arg("--pack")
            .arg(&fixture.pack)
            .arg("--out")
            .arg(&out)
            .env("FAKE_READY_FIFO", ready.path())
            .stdout(Stdio::from(writer))
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn verifier"),
    );
    ready
        .wait_line_or_child_exit(child.child_mut(), LAUNCH_TIMEOUT)
        .expect("driver did not start");
    assert!(crate::wait_for_file_ready(
        &out.join("receipt.json"),
        LAUNCH_TIMEOUT
    ));
    assert_eq!(read_receipt(&out)["pass"], true);
    send_signal(child.child_mut().id(), Signal::TERM);
    let output = wait_child_output(child.take());
    drop(reader);
    assert_eq!(output.status.code(), Some(143), "{output:?}");
    let receipt = read_receipt(&out);
    assert_eq!(receipt["pass"], false);
    assert_eq!(receipt["interrupted"], "interrupted by SIGTERM");
    assert_lock_released(&fixture.lock_file);
}
