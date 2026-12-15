//! RSS verdict pass/fail/bracket/release-probe tests, provenance mid-run
//! mutation checks, truncated report handling, process-group timeout cleanup,
//! cooperative cancellation cleanup, and `PR_SET_PDEATHSIG` cleanup (`#887`).

use std::fs;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use psiv_native_verify::godot::{GodotEnv, VERSION_FILE, resolve};
use psiv_native_verify::native_rss;
use psiv_native_verify::tape::{
    TapeArgs, TapeError, TapeRunConfig, replay_tape, terminate_process_group,
};
use serde_json::json;

use crate::run_root_common::sorted_names;
use crate::{
    LAUNCH_TIMEOUT, ReadyFifo, TapeFixture, read_receipt, synthetic_bracket, synthetic_samples,
    wait_for_pid_gone,
};

/// Maps `NativeTapeReceiptRss::test_a_flat_run_passes_and_a_failing_rss_verdict_fails_the_receipt`.
#[test]
fn flat_rss_run_passes_and_growing_or_bracket_failure_fails_receipt() {
    let fixture = TapeFixture::new("tape-rss-verdict");
    let probe_str = fixture.probe_save.to_str().unwrap();
    let bound = [
        "--stop-at",
        "15000",
        "--rss-every",
        "2500",
        "--rss-warmup-frames",
        "5000",
        "--rss-bound-mb",
        "16",
        "--rss-probe-save",
        probe_str,
    ];
    let flat_rows = [(300.0, 100.0, 10, 1); 6];
    let flat_samples = synthetic_samples(&flat_rows).to_string();
    let ok_bracket = synthetic_bracket(100.0, 100.0).to_string();

    let (ok_out, ok_dir) = fixture.run_tape(
        "out-flat",
        &bound,
        &[
            ("FAKE_RSS_SAMPLES", flat_samples.clone()),
            ("FAKE_RSS_PROBES", ok_bracket.clone()),
        ],
    );
    assert_eq!(
        ok_out.status.code(),
        Some(0),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&ok_out.stdout),
        String::from_utf8_lossy(&ok_out.stderr),
    );
    let ok_receipt = read_receipt(&ok_dir);
    assert_eq!(ok_receipt["pass"], json!(true));
    assert_eq!(
        ok_receipt["rss"]["object_bound"],
        json!(native_rss::DEFAULT_OBJECT_BOUND)
    );
    assert_eq!(
        ok_receipt["rss_probe_save_sha256_before"],
        ok_receipt["rss_probe_save_sha256_after"]
    );
    let stdout = String::from_utf8_lossy(&ok_out.stdout);
    assert!(stdout.contains("native tape: RSS bracket PASS;"));
    assert!(stdout.contains("native tape: RSS PASS;"));

    // Growing live Rust heap fails the RSS verdict and receipt.
    let growing_rows = [
        (300.0, 100.0, 10, 1),
        (300.0, 100.0, 10, 1),
        (300.0, 100.0, 10, 1),
        (300.0, 100.0, 10, 1),
        (400.0, 100.0, 10, 1),
        (500.0, 100.0, 10, 1),
    ];
    let (grow_out, grow_dir) = fixture.run_tape(
        "out-growing",
        &bound,
        &[
            (
                "FAKE_RSS_SAMPLES",
                synthetic_samples(&growing_rows).to_string(),
            ),
            ("FAKE_RSS_PROBES", ok_bracket),
        ],
    );
    assert_eq!(grow_out.status.code(), Some(1));
    let grow_receipt = read_receipt(&grow_dir);
    assert_eq!(grow_receipt["rss"]["pass"], json!(false));
    assert_eq!(grow_receipt["pass"], json!(false));

    // Bracket alone: flat run whose end probe holds +40 MB static.
    let (bracket_out, bracket_dir) = fixture.run_tape(
        "out-bracket-fail",
        &bound,
        &[
            ("FAKE_RSS_SAMPLES", flat_samples),
            (
                "FAKE_RSS_PROBES",
                synthetic_bracket(100.0, 140.0).to_string(),
            ),
        ],
    );
    assert_eq!(bracket_out.status.code(), Some(1));
    let bracket_receipt = read_receipt(&bracket_dir);
    assert_eq!(bracket_receipt["rss"]["bracket"]["pass"], json!(false));
    assert_eq!(
        bracket_receipt["rss"]["bracket"]["static_growth_mb"],
        json!(40.0)
    );
    assert_eq!(bracket_receipt["pass"], json!(false));
}

/// Maps `NativeTapeReceiptRss::test_release_probe_failures_write_a_failed_receipt_and_report_without_crashing`.
#[test]
fn release_probe_failures_write_failed_receipt_and_summary_without_crashing() {
    let fixture = TapeFixture::new("tape-release-probes");
    let probe_str = fixture.probe_save.to_str().unwrap();
    let bound = [
        "--stop-at",
        "20000",
        "--rss-every",
        "2500",
        "--rss-warmup-frames",
        "5000",
        "--rss-bound-mb",
        "16",
        "--rss-probe-save",
        probe_str,
    ];

    for defect in [
        "missing",
        "unsettled",
        "unreadable",
        "malformed",
        "capability",
    ] {
        let mut recorded = synthetic_samples(&[(250.0, 0.0, 2800, 1); 8]);
        let mut probes = synthetic_bracket(100.0, 100.0);
        for item in recorded.as_array_mut().unwrap() {
            item["static_available"] = json!(false);
            item["static_kb"] = json!(0);
        }
        for side in ["start", "end"] {
            probes[side]["orphan_monitor_available"] = json!(false);
            probes[side]["orphan_monitor_alive"] = json!(false);
            for item in probes[side]["samples"].as_array_mut().unwrap() {
                item["static_available"] = json!(false);
                item["static_kb"] = json!(0);
            }
        }
        match defect {
            "missing" => {
                probes.as_object_mut().unwrap().remove("end");
            }
            "unsettled" => {
                probes["end"]["settled"] = json!(false);
            }
            "unreadable" => {
                probes["end"]["samples"][0]["rss_kb"] = json!(0);
            }
            "malformed" => {
                probes["end"]["samples"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("caches");
            }
            "capability" => {
                probes["end"]["orphan_monitor_available"] = json!(true);
            }
            _ => unreachable!(),
        }

        let (output, out) = fixture.run_tape(
            &format!("out-release-{defect}"),
            &bound,
            &[
                ("FAKE_RSS_SAMPLES", recorded.to_string()),
                ("FAKE_RSS_PROBES", probes.to_string()),
            ],
        );
        assert_eq!(
            output.status.code(),
            Some(1),
            "defect={defect} stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
        let receipt = read_receipt(&out);
        assert_eq!(receipt["pass"], json!(false), "defect={defect}");
        assert_eq!(
            receipt["rss"]["bracket"]["pass"],
            json!(false),
            "defect={defect}"
        );
        assert!(
            receipt["rss"]["bracket"]["reason"].is_string(),
            "defect={defect}"
        );
        assert!(
            receipt["rss"]["bracket"].get("static_growth_mb").is_none(),
            "defect={defect}"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        if defect == "capability" {
            assert!(
                stdout.contains("native tape: RSS FAIL;"),
                "defect={defect} stdout={stdout}"
            );
        } else {
            assert!(
                stdout.contains("release-template memory coverage:"),
                "defect={defect} stdout={stdout}"
            );
            assert!(
                stdout.contains("native tape: RSS bracket FAIL;"),
                "defect={defect} stdout={stdout}"
            );
        }
    }
}

/// Mid-run provenance mutation (driver, tape, or probe save) fails the receipt,
/// and truncated `native.json` fails naming both the report and `godot-run.log`.
#[test]
fn mid_run_provenance_mutation_and_truncated_report_fail_closed() {
    let fixture = TapeFixture::new("tape-provenance-fail");

    // 1. Mutating native_tape.gd mid-run flips identity_stable -> false.
    let driver_path = fixture.checkout.source.join("tools/native/native_tape.gd");
    let orig_driver = fs::read(&driver_path).unwrap();
    let (mut_out, mut_dir) = fixture.run_tape(
        "out-mutated-driver",
        &[],
        &[("FAKE_MUTATE_PATH", driver_path.display().to_string())],
    );
    fs::write(&driver_path, orig_driver).unwrap();
    assert_eq!(mut_out.status.code(), Some(1));
    let mut_receipt = read_receipt(&mut_dir);
    assert_eq!(mut_receipt["identity_stable"], json!(false));
    assert_eq!(mut_receipt["pass"], json!(false));

    // 2. Truncated native.json fails closed naming report + run log and releases run root.
    let (trunc_out, trunc_dir) = fixture.run_tape(
        "out-truncated-report",
        &[],
        &[("FAKE_RAW_REPORT", "{\"camp_save_acks\": [1, ".to_owned())],
    );
    assert_eq!(trunc_out.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&trunc_out.stdout);
    assert!(
        stdout.contains("native.json is not valid JSON") && stdout.contains("godot-run.log"),
        "stdout={stdout}"
    );
    assert_eq!(
        sorted_names(&trunc_dir.join("run-root")),
        vec!["run-root.json"]
    );
}

struct ProcessGroupCleanupGuard {
    child: Option<Child>,
    grace: Duration,
}

impl ProcessGroupCleanupGuard {
    fn new(child: Child, grace: Duration) -> Self {
        Self {
            child: Some(child),
            grace,
        }
    }

    fn child_mut(&mut self) -> &mut Child {
        self.child.as_mut().expect("active guarded process group")
    }

    fn take(&mut self) -> Child {
        self.child.take().expect("active guarded process group")
    }
}

impl Drop for ProcessGroupCleanupGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = terminate_process_group(&mut child, self.grace);
        }
    }
}

struct SetFlagOnDrop(Arc<AtomicBool>);

impl Drop for SetFlagOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[cfg(target_os = "linux")]
struct VerifierCleanupGuard(Option<Child>);

#[cfg(target_os = "linux")]
impl VerifierCleanupGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn child_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("active verifier child")
    }

    fn kill_and_wait(&mut self) {
        if let Some(mut child) = self.0.take() {
            child.kill().expect("kill verifier");
            let _ = child.wait();
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for VerifierCleanupGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn wait_pipe_line(fd: BorrowedFd<'_>, timeout: Duration) -> Result<String, String> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::io::{Errno, read};

    let deadline = Instant::now() + timeout;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 256];
    loop {
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            return Ok(String::from_utf8_lossy(&buf[..pos]).trim().to_owned());
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(format!("timed out after {timeout:?} waiting for pipe line"));
        };
        let wait =
            Timespec::try_from(remaining).map_err(|err| format!("invalid poll timeout: {err}"))?;
        let mut fds = [PollFd::from_borrowed_fd(fd, PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Err(err) if err == Errno::INTR => continue,
            Err(err) => return Err(format!("poll failed: {err}")),
            Ok(0) => continue,
            Ok(_) => {}
        }
        match read(fd, &mut chunk[..]) {
            Ok(0) => {
                if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    return Ok(String::from_utf8_lossy(&buf[..pos]).trim().to_owned());
                }
                return Err(format!(
                    "pipe closed before newline (received {:?})",
                    String::from_utf8_lossy(&buf)
                ));
            }
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(err) if err == Errno::INTR || err == Errno::AGAIN || err == Errno::WOULDBLOCK => {
                continue;
            }
            Err(err) => return Err(format!("read failed: {err}")),
        }
    }
}

/// Maps `NativeTapeIdentityGuard::test_timeout_cleanup_kills_owned_child_not_only_shell`.
#[test]
fn terminate_process_group_kills_uncooperative_grandchild_and_timeout_writes_124() {
    let parent_code = "/bin/sh -c 'trap \"\" TERM; printf \"%s\\n\" \"$$\"; exec >/dev/null; while true; do sleep 60; done' &\n\
         exec >/dev/null\n\
         while true; do sleep 60; done";
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", parent_code])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    let mut parent = ProcessGroupCleanupGuard::new(
        cmd.spawn().expect("spawn parent"),
        Duration::from_millis(200),
    );
    let stdout = parent
        .child_mut()
        .stdout
        .take()
        .expect("piped parent stdout");
    let line = wait_pipe_line(stdout.as_fd(), LAUNCH_TIMEOUT)
        .expect("uncooperative child pid never arrived on stdout");
    drop(stdout);
    let child_pid: u32 = line.parse().expect("parse uncooperative child pid");
    let mut parent_child = parent.take();
    let status = terminate_process_group(&mut parent_child, Duration::from_millis(200))
        .expect("terminate_process_group");
    assert!(!status.success());
    assert!(
        wait_for_pid_gone(child_pid, Duration::from_secs(2)),
        "owned child {child_pid} survived process-group cleanup"
    );

    // End-to-end replay timeout: kills uncooperative grandchild, records exit_code 124,
    // writes pass=false receipt, and releases run-root.
    let fixture = TapeFixture::new("tape-timeout-e2e");
    let child_pid_file = fixture.checkout.dir.join("timeout-child.pid");
    let out = fixture.checkout.dir.join("out-timeout");
    let output = fixture
        .base_command()
        .args([
            "--tape",
            fixture.tape.to_str().unwrap(),
            "--pack",
            fixture.pack.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--timeout",
            "1",
        ])
        .env("FAKE_SPAWN_UNCOOPERATIVE_CHILD", "1")
        .env("FAKE_CHILD_PID_FILE", &child_pid_file)
        .output()
        .expect("run timed-out replay");
    assert_eq!(output.status.code(), Some(1));
    let receipt = read_receipt(&out);
    assert_eq!(receipt["exit_code"], json!(124));
    assert_eq!(receipt["pass"], json!(false));
    assert_eq!(sorted_names(&out.join("run-root")), vec!["run-root.json"]);
    if child_pid_file.is_file() {
        let gpid: u32 = fs::read_to_string(&child_pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            wait_for_pid_gone(gpid, Duration::from_secs(2)),
            "timeout grandchild {gpid} survived"
        );
    }
}

fn cancellable_config(fixture: &TapeFixture, cancel: Arc<AtomicBool>) -> TapeRunConfig {
    let mut env = std::collections::BTreeMap::new();
    env.insert("PATH".to_owned(), std::env::var("PATH").unwrap());
    env.insert(
        "PSIV_GODOT".to_owned(),
        fixture.godot_bin.display().to_string(),
    );
    env.insert(
        "HOME".to_owned(),
        fixture.checkout.home.display().to_string(),
    );
    env.insert("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned());
    env.insert(
        "GIT_CONFIG_GLOBAL".to_owned(),
        fixture
            .checkout
            .home
            .join("gitconfig")
            .display()
            .to_string(),
    );
    env.insert(
        "GIT_CEILING_DIRECTORIES".to_owned(),
        fixture.checkout.dir.display().to_string(),
    );
    let godot = resolve(
        &GodotEnv::from_map(env.clone()),
        &fixture.checkout.source.join(VERSION_FILE),
    )
    .expect("resolve fake godot");
    TapeRunConfig::new(&fixture.checkout.source, &fixture.godot_bin, godot)
        .with_inherited_env(env)
        .with_cancel(cancel)
        .with_cancel_grace(Duration::from_millis(200))
}

/// Leave the driver descheduled past both former 150/250 ms fixture holds.
/// The real process and its mapped library must still be there to inspect.
#[test]
fn the_synthetic_mapping_survives_a_late_first_inspection() {
    use psiv_native_verify::tape::{
        evidence::mapped_extension_in_process_tree, replay_tape_with_probe,
    };
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::process::{Pid, PidfdFlags, pidfd_open};

    let fixture = TapeFixture::new("tape-late-inspect");
    let ready = fixture.checkout.dir.join("ready");
    let mut config = cancellable_config(&fixture, Arc::new(AtomicBool::new(false)));
    config
        .inherited_env
        .insert("FAKE_READY_FILE".into(), ready.display().to_string());
    let mut args = TapeArgs::new(&fixture.tape, fixture.checkout.dir.join("late"));
    args.pack = Some(fixture.pack.clone());

    let mut first = true;
    let outcome = replay_tape_with_probe(&args, &config, |pid, library| {
        if std::mem::take(&mut first) {
            assert!(crate::replay::readiness::wait_for_file_ready(
                &ready,
                LAUNCH_TIMEOUT
            ));
            let pid = Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
            let process = pidfd_open(pid, PidfdFlags::empty()).unwrap();
            let mut fds = [PollFd::new(&process, PollFlags::IN)];
            let delay = Timespec::try_from(Duration::from_millis(500)).unwrap();
            poll(&mut fds, Some(&delay)).unwrap();
        }
        mapped_extension_in_process_tree(pid, library)
    })
    .unwrap();
    assert!(outcome.receipt.mapped_library_matches_preflight);
    assert!(outcome.receipt.pass, "{:?}", outcome.receipt);
}

#[test]
fn cancel_during_final_observation_cannot_publish_a_passing_receipt() {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};

    let fixture = TapeFixture::new("tape-cancel-postflight");
    let out = fixture.checkout.dir.join("out");
    let mut args = TapeArgs::new(&fixture.tape, &out);
    args.pack = Some(fixture.pack.clone());
    let cancel = Arc::new(AtomicBool::new(false));
    let sys = fixture.checkout.dir.join("sys");
    let config = cancellable_config(&fixture, Arc::clone(&cancel)).with_host_roots(&sys, "/proc");

    // Block the last host observation AFTER postflight hashes and run-root
    // release, so the cancellation cannot race with a still-running driver.
    let freq = sys.join("devices/system/cpu/cpu0/cpufreq");
    fs::create_dir_all(&freq).unwrap();
    let limit = ReadyFifo::create(freq.join("bios_limit"));
    let opened = inotify::init(CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&opened, limit.path(), WatchFlags::OPEN).unwrap();
    let (wake_read, wake_write) = std::io::pipe().unwrap();
    let trigger = std::thread::spawn(move || {
        let mut fds = [
            PollFd::new(&opened, PollFlags::IN),
            PollFd::new(&wake_read, PollFlags::empty()),
        ];
        let timeout = Timespec::try_from(LAUNCH_TIMEOUT).unwrap();
        let result = poll(&mut fds, Some(&timeout));
        cancel.store(true, Ordering::SeqCst);
        // Unlink first so even an early return cannot leave a future reader
        // waiting for an absent writer. A reader already in open keeps its fd.
        fs::remove_file(limit.path()).unwrap();
        limit.write_line("1000");
        result.expect("wait for host power observation");
        assert!(fds[0].revents().contains(PollFlags::IN));
    });

    let result = replay_tape(&args, &config);
    drop(wake_write);
    trigger.join().unwrap();
    let receipt = read_receipt(&out);
    assert_eq!(receipt["host_power"]["cpu0_bios_limit_khz"], "1000");
    assert_eq!(receipt["native_report"]["result"], "pass");
    assert!(receipt["source_identity_after"].is_object());
    assert_eq!(
        receipt["source_identity_before"],
        receipt["source_identity_after"]
    );
    assert_eq!(receipt["tape_sha256_before"], receipt["tape_sha256"]);
    assert_eq!(receipt["pass"], false);
    assert_eq!(receipt["identity_stable"], false);
    assert_eq!(receipt["interrupted"], "interrupted");
    assert!(matches!(result, Err(TapeError::Interrupted(_))));
}

/// Cooperative cancellation interrupts an in-flight replay, kills its process
/// group (including an uncooperative grandchild), releases the run root, and
/// returns `TapeError::Interrupted`.
#[test]
fn cooperative_cancel_kills_process_group_and_releases_run_root() {
    let fixture = TapeFixture::new("tape-cancel-cleanup");
    let child_pid_file = fixture.checkout.dir.join("cancel-child.pid");
    let ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("cancel-ready.fifo"));
    let out = fixture.checkout.dir.join("out-cancel");

    let cancel = Arc::new(AtomicBool::new(false));
    let mut config = cancellable_config(&fixture, Arc::clone(&cancel));
    let env = &mut config.inherited_env;
    env.insert("FAKE_SPAWN_UNCOOPERATIVE_CHILD".to_owned(), "1".to_owned());
    env.insert(
        "FAKE_CHILD_PID_FILE".to_owned(),
        child_pid_file.display().to_string(),
    );
    env.insert(
        "FAKE_READY_FIFO".to_owned(),
        ready_fifo.path().display().to_string(),
    );

    let mut args = TapeArgs::new(&fixture.tape, &out);
    args.pack = Some(fixture.pack.clone());
    args.timeout = 60;

    let (wake_read, wake_write) = std::io::pipe().expect("create cancel wakeup pipe");
    let cancel_trigger = Arc::clone(&cancel);
    let trigger = std::thread::spawn(move || {
        // Always arm `cancel` on return or unwind so `replay_tape` never waits
        // out the full 60 s timeout or strands its process group on failure.
        let _cancel_on_exit = SetFlagOnDrop(cancel_trigger);
        ready_fifo.wait_line_until_wake(wake_read.as_fd(), LAUNCH_TIMEOUT)
    });

    let result = replay_tape(&args, &config);
    drop(wake_write);
    let ready_res = trigger.join().expect("join cancel thread");

    assert!(
        matches!(result, Err(TapeError::Interrupted(_))),
        "expected Interrupted, got {result:?} (ready={ready_res:?})"
    );
    let ready_line = ready_res.expect("cancel child pid never signaled ready");
    let gpid: u32 = ready_line.parse().expect("parse cancel child pid");
    assert_eq!(
        fs::read_to_string(&child_pid_file)
            .expect("read cancel child pid file")
            .trim(),
        ready_line
    );
    assert!(
        wait_for_pid_gone(gpid, Duration::from_secs(2)),
        "grandchild {gpid} survived cancel cleanup"
    );
    assert_eq!(sorted_names(&out.join("run-root")), vec!["run-root.json"]);
}

/// Killing the `psiv-native-verify tape` process terminates the launched Godot
/// child via the Linux `PR_SET_PDEATHSIG(SIGTERM)` trampoline, which closes the
/// keepalive pipe and stops the synthetic extension holder too.
#[cfg(target_os = "linux")]
#[test]
fn parent_death_signal_stops_launched_child_when_verifier_is_killed() {
    let fixture = TapeFixture::new("tape-pdeathsig");
    let _holder = fixture.hold("godot");
    let ready_fifo = ReadyFifo::create(fixture.checkout.dir.join("child-ready.fifo"));
    let holder_pid_file = fixture.checkout.dir.join("holder.pid");
    let out = fixture.checkout.dir.join("out-pdeathsig");

    let mut verifier = VerifierCleanupGuard::new(
        fixture
            .base_command()
            .args([
                "--internal-held-replay",
                "--tape",
                fixture.tape.to_str().unwrap(),
                "--pack",
                fixture.pack.to_str().unwrap(),
                "--out",
                out.to_str().unwrap(),
                "--timeout",
                "60",
            ])
            .env("PSIV_HEAVY_LOCK_HELD", &fixture.lock_file)
            .env("PSIV_HEAVY_LOCK_CLASS", "godot")
            .env("PSIV_HEAVY_LOCK_SLOTS", "1")
            .env("FAKE_HOLD_FOREVER", "1")
            .env("FAKE_READY_FIFO", ready_fifo.path())
            .env("FAKE_HOLDER_PID_FILE", &holder_pid_file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn psiv-native-verify tape"),
    );

    let godot_pid: u32 = ready_fifo
        .wait_line_or_child_exit(verifier.child_mut(), LAUNCH_TIMEOUT)
        .expect("fake godot never signaled ready")
        .parse()
        .expect("parse fake godot pid");
    let holder_pid: u32 = fs::read_to_string(&holder_pid_file)
        .expect("read synthetic extension holder pid")
        .trim()
        .parse()
        .expect("parse synthetic extension holder pid");

    // Abruptly terminate the verifier (SIGKILL); PR_SET_PDEATHSIG must deliver
    // SIGTERM to fake-godot, closing the pipe and stopping its extension holder.
    verifier.kill_and_wait();

    assert!(
        wait_for_pid_gone(godot_pid, Duration::from_secs(3)),
        "fake-godot {godot_pid} survived verifier death"
    );
    assert!(
        wait_for_pid_gone(holder_pid, Duration::from_secs(3)),
        "synthetic extension holder {holder_pid} survived fake-godot death"
    );
}
