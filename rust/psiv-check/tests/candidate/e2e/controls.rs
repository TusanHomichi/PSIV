//! End-to-end refusal, spawn-error, signal, reaping, Cargo artifact
//! verification, default target-dir / `--gate-bin` forwarding, and `git status`
//! preflight cancellation tests for `psiv-check candidate`.

use super::{
    ChildCleanupGuard, READY_TIMEOUT, STALL_ADDR_ENV, WAIT_TIMEOUT, candidate_command, clean_repo,
    join_pipe_bounded, read_single_receipt, run_candidate_cli, send_signal, setup_fake_bin,
    write_executable,
};

use std::fs::{self, File};
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use psiv_check::candidate::GATE_BINARY_ENV;
use psiv_gate::procfs::{PROC_ROOT, read_stat};

static NEXT_SOCKET_ID: AtomicU64 = AtomicU64::new(0);

fn find_in_path(program: &str) -> PathBuf {
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(program);
        if let Ok(meta) = fs::metadata(&candidate)
            && meta.is_file()
            && (meta.permissions().mode() & 0o111) != 0
        {
            return candidate;
        }
    }
    panic!("cannot find executable {program:?} on PATH");
}

fn send_sigterm(pid: u32) {
    assert!(
        send_signal(pid, "TERM"),
        "failed to send SIGTERM to pid {pid}"
    );
}

fn process_start_ticks(pid: u32) -> Option<u64> {
    read_stat(pid, Path::new(PROC_ROOT))
        .ok()
        .and_then(|stat| stat.start_ticks)
}

fn process_still_alive(pid: u32, expected_start_ticks: Option<u64>) -> bool {
    match read_stat(pid, Path::new(PROC_ROOT)) {
        Ok(stat) => {
            if stat.state == "Z" {
                return false;
            }
            match (expected_start_ticks, stat.start_ticks) {
                (Some(expected), Some(actual)) => expected == actual,
                _ => true,
            }
        }
        Err(_) => false,
    }
}

/// Abstract Unix socket providing event-based readiness signaling and bounded
/// teardown for `stall_helper` children without polling loops or temp files.
struct ReadySocket {
    name: String,
    addr: SocketAddr,
    rx: mpsc::Receiver<io::Result<(u32, UnixStream)>>,
    accept_thread: Option<thread::JoinHandle<()>>,
    accepted: Vec<UnixStream>,
}

impl ReadySocket {
    fn bind(tag: &str) -> Self {
        let id = NEXT_SOCKET_ID.fetch_add(1, Ordering::Relaxed);
        let name = format!("psiv-check-e2e-{tag}-{}-{id}", std::process::id());
        let addr = SocketAddr::from_abstract_name(name.as_bytes()).expect("abstract socket addr");
        let listener = UnixListener::bind_addr(&addr).expect("bind ready socket");
        let (tx, rx) = mpsc::channel();
        let accept_thread = thread::spawn(move || {
            let result = match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    match stream.try_clone() {
                        Ok(cloned) => {
                            let mut reader = BufReader::new(cloned);
                            let mut line = String::new();
                            match reader.read_line(&mut line) {
                                Ok(n) if n > 0 => match line.trim().parse::<u32>() {
                                    Ok(pid) => Ok((pid, stream)),
                                    Err(_) => Err(io::Error::new(
                                        io::ErrorKind::InvalidData,
                                        format!("unexpected ready payload: {line:?}"),
                                    )),
                                },
                                Ok(_) => Err(io::Error::new(
                                    io::ErrorKind::UnexpectedEof,
                                    "ready helper closed socket before sending pid",
                                )),
                                Err(err) => Err(err),
                            }
                        }
                        Err(err) => Err(err),
                    }
                }
                Err(err) => Err(err),
            };
            let _ = tx.send(result);
        });
        Self {
            name,
            addr,
            rx,
            accept_thread: Some(accept_thread),
            accepted: Vec::new(),
        }
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn wait_ready(&mut self, child: &mut Child, timeout: Duration) -> u32 {
        match self.rx.recv_timeout(timeout) {
            Ok(Ok((pid, stream))) => {
                self.accepted.push(stream);
                if let Some(handle) = self.accept_thread.take() {
                    let _ = handle.join();
                }
                pid
            }
            Ok(Err(err)) => {
                panic!(
                    "ready socket {} failed: {err} (child status: {:?})",
                    self.name,
                    child.try_wait()
                );
            }
            Err(_) => {
                let status = child.try_wait().ok().flatten();
                let mut stdout = String::new();
                let mut stderr = String::new();
                if status.is_some() {
                    if let Some(mut out) = child.stdout.take() {
                        let _ = out.read_to_string(&mut stdout);
                    }
                    if let Some(mut err) = child.stderr.take() {
                        let _ = err.read_to_string(&mut stderr);
                    }
                }
                panic!(
                    "timed out after {timeout:?} waiting for {} readiness (child status: {status:?})\nstdout:\n{stdout}\nstderr:\n{stderr}",
                    self.name
                );
            }
        }
    }
}

impl Drop for ReadySocket {
    fn drop(&mut self) {
        self.accepted.clear();
        if let Some(handle) = self.accept_thread.take() {
            if let Ok(mut wake) = UnixStream::connect_addr(&self.addr) {
                let _ = wake.write_all(b"CLOSE\n");
            }
            let _ = handle.join();
        }
    }
}

/// Kills a known helper PID on panic if it was not already confirmed dead.
struct PidCleanupGuard {
    pid: u32,
    start_ticks: Option<u64>,
    armed: bool,
}

impl PidCleanupGuard {
    fn new(pid: u32, start_ticks: Option<u64>) -> Self {
        Self {
            pid,
            start_ticks,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PidCleanupGuard {
    fn drop(&mut self) {
        if self.armed && process_still_alive(self.pid, self.start_ticks) {
            let _ = send_signal(self.pid, "KILL");
        }
    }
}

fn wait_with_output_timeout(mut child: Child, timeout: Duration) -> Output {
    let stdout = child.stdout.take();
    let mut stderr = child.stderr.take().expect("piped stderr");
    let out_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut stdout) = stdout {
            let _ = stdout.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait child") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let stdout = join_pipe_bounded(out_thread, "stdout");
            let stderr = join_pipe_bounded(err_thread, "stderr");
            panic!(
                "child did not exit within {timeout:?}\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr),
            );
        }
        thread::sleep(Duration::from_millis(20));
    };

    let stdout = join_pipe_bounded(out_thread, "stdout");
    let stderr = join_pipe_bounded(err_thread, "stderr");
    Output {
        status,
        stdout,
        stderr,
    }
}

fn write_canary_binary(path: &Path, marker: &Path, exit_code: u8) {
    let escaped_marker = marker.to_string_lossy().replace('\'', "'\"'\"'");
    let script =
        format!("#!/bin/sh\nset -eu\nprintf 'ran\\n' > '{escaped_marker}'\nexit {exit_code}\n");
    write_executable(path, &script);
}

#[test]
fn e2e_build_refusal_spawn_errors_and_signals_continue_to_receipt() {
    // 1) Real in-process build lock refusal (incompatible outer capture class):
    //    exit 2, no build.log, downstream unbuilt binaries exit 127 without PATH fallback.
    let repo = clean_repo("e2e-refuse-and-127");
    let fake_bin = setup_fake_bin(&repo, true);
    let lock_path = repo.scratch.path.join("refuse.lock");
    fs::write(&lock_path, b"").expect("create lock file");
    let canonical_lock = fs::canonicalize(&lock_path).expect("canonical lock");
    let out = run_candidate_cli(
        &repo,
        &fake_bin,
        &lock_path,
        &[],
        &[
            (
                "PSIV_HEAVY_LOCK_HELD",
                canonical_lock.to_str().expect("utf8"),
            ),
            ("PSIV_HEAVY_LOCK_CLASS", "capture"),
            ("CARGO_TARGET_DIR", "build/empty target"),
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("capture-class holder"),
        "expected real incompatible-class refusal on stderr:\n{stderr}"
    );
    assert!(!stderr.contains("POISON"), "stderr:\n{stderr}");
    let (receipt_path, receipt) = read_single_receipt(&repo);
    let run_dir = receipt_path.parent().expect("run dir");
    assert!(
        !run_dir.join("build.log").exists(),
        "refused build leaves log absent"
    );
    let exits: Vec<(&str, i32)> = receipt
        .steps
        .iter()
        .map(|s| (s.step.as_str(), s.exit))
        .collect();
    assert_eq!(
        exits,
        [
            ("build", 2),
            ("route", 127),
            ("resume", 127),
            ("issue-refs", 0),
            ("flash-attack", 127),
            ("gate", 127),
        ]
    );

    // 2) Non-executable campaign binary (126).
    let repo2 = clean_repo("e2e-126");
    let fake_bin2 = setup_fake_bin(&repo2, true);
    let lock2 = repo2.scratch.path.join("nonexec.lock");
    let out2 = run_candidate_cli(
        &repo2,
        &fake_bin2,
        &lock2,
        &[],
        &[
            ("FAKE_BUILD_MODE", "nonexec"),
            ("CARGO_TARGET_DIR", "build/nonexec target"),
        ],
    );
    assert_eq!(out2.status.code(), Some(1));
    let (_, receipt2) = read_single_receipt(&repo2);
    assert_eq!(receipt2.steps[0].exit, 0);
    assert_eq!(receipt2.steps[1].exit, 126);
    assert_eq!(receipt2.steps[2].exit, 126);
    assert_eq!(receipt2.steps[4].exit, 0);
    assert_eq!(receipt2.steps[5].exit, 0);

    // 3) Signal termination (SIGTERM = 15 -> 128 + 15 = 143) on unlocked route step.
    let repo3 = clean_repo("e2e-route-sigterm");
    let fake_bin3 = setup_fake_bin(&repo3, true);
    let lock3 = repo3.scratch.path.join("route-sig.lock");
    let out3 = run_candidate_cli(
        &repo3,
        &fake_bin3,
        &lock3,
        &[],
        &[
            ("FAKE_ROUTE_SIGNAL", "1"),
            ("CARGO_TARGET_DIR", "build/sig target"),
        ],
    );
    assert_eq!(out3.status.code(), Some(1));
    let (_, receipt3) = read_single_receipt(&repo3);
    assert_eq!(receipt3.steps[0].exit, 0);
    assert_eq!(receipt3.steps[1].exit, 143);
    assert_eq!(receipt3.steps[2].exit, 0);
    assert_eq!(receipt3.steps[4].exit, 0);
    assert_eq!(receipt3.steps[5].exit, 0);
    assert!(
        receipt3
            .failures
            .contains(&"step route exited 143".to_owned())
    );

    // 4) Signal termination (SIGTERM = 15 -> 143) on locked build step.
    let repo4 = clean_repo("e2e-build-sigterm");
    let fake_bin4 = setup_fake_bin(&repo4, true);
    let lock4 = repo4.scratch.path.join("build-sig.lock");
    let out4 = run_candidate_cli(
        &repo4,
        &fake_bin4,
        &lock4,
        &[],
        &[
            ("FAKE_BUILD_MODE", "signal"),
            ("CARGO_TARGET_DIR", "build/sigbuild target"),
        ],
    );
    assert_eq!(out4.status.code(), Some(1));
    let (_, receipt4) = read_single_receipt(&repo4);
    assert_eq!(receipt4.steps[0].exit, 143);
    assert_eq!(receipt4.steps[1].exit, 127);
    assert_eq!(receipt4.steps[4].exit, 127);
    assert_eq!(receipt4.steps[5].exit, 127);
    assert!(
        receipt4
            .failures
            .contains(&"step build exited 143".to_owned())
    );
}

#[test]
fn e2e_build_reaps_detached_descendants_and_sigterm_stops_candidate_cleanly() {
    // Part A: A detached background child spawned during `build` must be reaped
    // by psiv_gate::supervise before step 2 (`route`) starts.
    let repo = clean_repo("e2e-reap-orphan");
    let fake_bin = setup_fake_bin(&repo, true);
    let lock_path = repo.scratch.path.join("reap.lock");
    let orphan_pid_file = repo.scratch.path.join("orphan.pid");
    let _orphan_sock = ReadySocket::bind("reap-orphan");
    let out = run_candidate_cli(
        &repo,
        &fake_bin,
        &lock_path,
        &[],
        &[
            ("FAKE_BUILD_MODE", "spawn_orphan"),
            ("FAKE_ORPHAN_PID", orphan_pid_file.to_str().expect("utf8")),
            (STALL_ADDR_ENV, _orphan_sock.name()),
            ("CARGO_TARGET_DIR", "build/reap-target"),
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let orphan_pid: u32 = fs::read_to_string(&orphan_pid_file)
        .expect("read orphan pid")
        .trim()
        .parse()
        .expect("parse orphan pid");
    assert!(
        !process_still_alive(orphan_pid, None),
        "detached descendant pid {orphan_pid} survived build step"
    );

    // Part B: SIGTERM delivered to `psiv-check candidate` stops the build,
    // releases the heavy lock, runs no later steps, and writes no receipt.
    let repo2 = clean_repo("e2e-sigterm-self");
    let fake_bin2 = setup_fake_bin(&repo2, true);
    let lock2 = repo2.scratch.path.join("sigterm.lock");
    let trace = repo2.scratch.path.join("sigterm.trace");
    let mut ready_sock = ReadySocket::bind("sigterm-build");
    let mut guard = ChildCleanupGuard::new(
        candidate_command(
            &repo2,
            &fake_bin2,
            &lock2,
            &[],
            &[
                ("FAKE_BUILD_MODE", "wait_signal"),
                (STALL_ADDR_ENV, ready_sock.name()),
                ("FAKE_TRACE", trace.to_str().expect("utf8")),
                ("CARGO_TARGET_DIR", "build/sigterm-target"),
            ],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn candidate"),
    );

    let build_pid = ready_sock.wait_ready(guard.child_mut(), READY_TIMEOUT);
    let build_start_ticks = process_start_ticks(build_pid);
    let mut build_cleanup = PidCleanupGuard::new(build_pid, build_start_ticks);

    send_sigterm(guard.child_mut().id());
    let output = wait_with_output_timeout(guard.take(), WAIT_TIMEOUT);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(143),
        "stdout:\n{}\nstderr:\n{stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        stderr.contains("interrupted by SIGTERM"),
        "expected SIGTERM interruption message:\n{stderr}"
    );
    assert!(
        !process_still_alive(build_pid, build_start_ticks),
        "build helper pid {build_pid} survived SIGTERM"
    );
    build_cleanup.disarm();

    // Heavy lock must be released once candidate exits.
    let probe_lock = File::options()
        .read(true)
        .write(true)
        .open(&lock2)
        .expect("open lock2");
    probe_lock
        .try_lock()
        .expect("heavy lock must be released after SIGTERM");
    drop(probe_lock);

    // Only step 1 (`build`) started, and no `receipt.json` was published.
    let trace_text = fs::read_to_string(&trace).expect("read sigterm trace");
    assert_eq!(trace_text.lines().count(), 1, "trace:\n{trace_text}");
    let candidate_dir = repo2.path("build/candidate");
    if candidate_dir.is_dir() {
        for entry in fs::read_dir(&candidate_dir).expect("read candidate dir") {
            let receipt = entry.expect("entry").path().join("receipt.json");
            assert!(
                !receipt.exists(),
                "stopped candidate must not write {}",
                receipt.display()
            );
        }
    }
}

#[test]
fn e2e_diverted_or_omitted_cargo_products_fail_build_and_never_run_stale_executables() {
    // 1) Cargo exits 0 but reports a diverted psiv-native-verify executable while
    //    both a stale target binary and a binary at the diverted path exist.
    {
        let repo = clean_repo("e2e-diverted-verify");
        let fake_bin = setup_fake_bin(&repo, true);
        let lock_path = repo.scratch.path.join("divert.lock");
        let trace = repo.scratch.path.join("divert.trace");
        let target_rel = "build/divert target with spaces";
        let stale_verify = repo.path(&format!("{target_rel}/release/psiv-native-verify"));
        let diverted_verify = repo.path(&format!("{target_rel}/diverted/psiv-native-verify"));
        let stale_marker = repo.scratch.path.join("stale-verify-ran");
        let diverted_marker = repo.scratch.path.join("diverted-verify-ran");
        write_canary_binary(&stale_verify, &stale_marker, 99);
        write_canary_binary(&diverted_verify, &diverted_marker, 98);

        let out = run_candidate_cli(
            &repo,
            &fake_bin,
            &lock_path,
            &[],
            &[
                ("FAKE_BUILD_MODE", "divert_verify"),
                ("FAKE_TRACE", trace.to_str().expect("utf8")),
                ("CARGO_TARGET_DIR", target_rel),
            ],
        );
        assert_eq!(
            out.status.code(),
            Some(1),
            "stdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!stale_marker.exists(), "stale psiv-native-verify executed");
        assert!(
            !diverted_marker.exists(),
            "diverted psiv-native-verify executed"
        );

        let (receipt_path, receipt) = read_single_receipt(&repo);
        let run_dir = receipt_path.parent().expect("run dir");
        let exits: Vec<(&str, i32)> = receipt
            .steps
            .iter()
            .map(|s| (s.step.as_str(), s.exit))
            .collect();
        assert_eq!(
            exits,
            [
                ("build", 2),
                ("route", 126),
                ("resume", 126),
                ("issue-refs", 0),
                ("flash-attack", 126),
                ("gate", 126),
            ]
        );
        let build_log = fs::read_to_string(run_dir.join("build.log")).expect("build.log");
        assert!(build_log.contains("cargo build stderr"), "{build_log}");
        assert!(build_log.contains("psiv-native-verify"), "{build_log}");
        let flash_log =
            fs::read_to_string(run_dir.join("flash-attack.log")).expect("flash-attack.log");
        assert!(
            flash_log.contains("no verified build product"),
            "{flash_log}"
        );
        let trace_text = fs::read_to_string(&trace).expect("read trace");
        assert_eq!(
            trace_text.lines().count(),
            1,
            "no unproved binary may run:\n{trace_text}"
        );
    }

    // 2) Cargo exits 0 with build-finished=true but omits psiv-native-verify while
    //    a stale target executable exists.
    {
        let repo = clean_repo("e2e-omitted-verify");
        let fake_bin = setup_fake_bin(&repo, true);
        let lock_path = repo.scratch.path.join("omit.lock");
        let trace = repo.scratch.path.join("omit.trace");
        let target_rel = "build/omit target with spaces";
        let stale_verify = repo.path(&format!("{target_rel}/release/psiv-native-verify"));
        let stale_marker = repo.scratch.path.join("stale-omit-verify-ran");
        write_canary_binary(&stale_verify, &stale_marker, 99);

        let out = run_candidate_cli(
            &repo,
            &fake_bin,
            &lock_path,
            &[],
            &[
                ("FAKE_BUILD_MODE", "omit_verify"),
                ("FAKE_TRACE", trace.to_str().expect("utf8")),
                ("CARGO_TARGET_DIR", target_rel),
            ],
        );
        assert_eq!(
            out.status.code(),
            Some(1),
            "stdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!stale_marker.exists(), "stale psiv-native-verify executed");

        let (receipt_path, receipt) = read_single_receipt(&repo);
        let run_dir = receipt_path.parent().expect("run dir");
        assert_eq!(receipt.steps[0].exit, 2);
        assert_eq!(receipt.steps[1].exit, 126);
        assert_eq!(receipt.steps[2].exit, 126);
        assert_eq!(receipt.steps[3].exit, 0);
        assert_eq!(receipt.steps[4].exit, 126);
        assert_eq!(receipt.steps[5].exit, 126);
        let build_log = fs::read_to_string(run_dir.join("build.log")).expect("build.log");
        assert!(build_log.contains("psiv-native-verify"), "{build_log}");
        let trace_text = fs::read_to_string(&trace).expect("read trace");
        assert_eq!(
            trace_text.lines().count(),
            1,
            "no unproved binary may run:\n{trace_text}"
        );
    }

    // 3) Cargo exits 0 silently (no JSON report) while all three stale binaries exist.
    {
        let repo = clean_repo("e2e-silent-cargo");
        let fake_bin = setup_fake_bin(&repo, true);
        let lock_path = repo.scratch.path.join("silent.lock");
        let target_rel = "build/silent target";
        let stale_campaign = repo.scratch.path.join("stale-campaign-ran");
        let stale_verify = repo.scratch.path.join("stale-verify-ran");
        let stale_gate = repo.scratch.path.join("stale-gate-ran");
        write_canary_binary(
            &repo.path(&format!("{target_rel}/release/psiv-campaign")),
            &stale_campaign,
            99,
        );
        write_canary_binary(
            &repo.path(&format!("{target_rel}/release/psiv-native-verify")),
            &stale_verify,
            99,
        );
        write_canary_binary(
            &repo.path(&format!("{target_rel}/release/psiv-gate")),
            &stale_gate,
            99,
        );

        let out = run_candidate_cli(
            &repo,
            &fake_bin,
            &lock_path,
            &[],
            &[
                ("FAKE_BUILD_MODE", "silent"),
                ("CARGO_TARGET_DIR", target_rel),
            ],
        );
        assert_eq!(out.status.code(), Some(1));
        assert!(!stale_campaign.exists(), "stale psiv-campaign executed");
        assert!(!stale_verify.exists(), "stale psiv-native-verify executed");
        assert!(!stale_gate.exists(), "stale psiv-gate executed");

        let (receipt_path, receipt) = read_single_receipt(&repo);
        let run_dir = receipt_path.parent().expect("run dir");
        assert_eq!(receipt.steps[0].exit, 2);
        assert_eq!(receipt.steps[1].exit, 126);
        assert_eq!(receipt.steps[2].exit, 126);
        assert_eq!(receipt.steps[3].exit, 0);
        assert_eq!(receipt.steps[4].exit, 126);
        assert_eq!(receipt.steps[5].exit, 126);
        let build_log = fs::read_to_string(run_dir.join("build.log")).expect("build.log");
        assert!(build_log.contains("build-finished"), "{build_log}");
    }
}

#[test]
fn e2e_default_target_dir_and_gate_only_override_forward_flags() {
    // 1) Unset CARGO_TARGET_DIR uses a run under rust/target with --locked
    //    and --message-format=json-render-diagnostics, and invokes default
    //    flash-attack with no --gate-bin.
    {
        let repo = clean_repo("e2e-default-target");
        let fake_bin = setup_fake_bin(&repo, true);
        let lock_path = repo.scratch.path.join("default-target.lock");
        let trace = repo.scratch.path.join("default-target.trace");

        let out = run_candidate_cli(
            &repo,
            &fake_bin,
            &lock_path,
            &[],
            &[("FAKE_TRACE", trace.to_str().expect("utf8"))],
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "stdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let trace_text = fs::read_to_string(&trace).expect("read default trace");
        let lines: Vec<&str> = trace_text.lines().collect();
        assert_eq!(lines.len(), 5, "trace:\n{trace_text}");
        assert!(
            lines[0].contains(&format!(
                "jobs=2 target_arg={} target_env= locked=1 msgfmt=json-render-diagnostics",
                super::expected_product_path(&repo, "rust/target")
            )) && lines[0].ends_with("pkgs=psiv-campaign,psiv-native-verify,psiv-gate"),
            "unexpected build trace:\n{trace_text}"
        );
        assert_eq!(lines[3], "VERIFY: held= [flash-attack]");
        assert_eq!(lines[4], "GATE: held= [gate] [--wait]");
    }

    // 2) Explicit PSIV_GATE_BINARY without PSIV_NATIVE_VERIFY_BINARY builds
    //    psiv-native-verify into rust/target and forwards --gate-bin.
    {
        let repo = clean_repo("e2e-gate-only-override");
        let fake_bin = setup_fake_bin(&repo, true);
        let lock_path = repo.scratch.path.join("gate-only.lock");
        let trace = repo.scratch.path.join("gate-only.trace");
        let custom_gate = repo.scratch.path.join("custom gate dir/my psiv-gate");
        write_executable(
            &custom_gate,
            r#"#!/bin/sh
set -eu
printf 'CUSTOM_GATE: [%s] [%s]\n' "${1:-}" "${2:-}" >> "$FAKE_TRACE"
printf 'custom gate ok; receipt=build/gate/custom-only\n'
"#,
        );

        let out = run_candidate_cli(
            &repo,
            &fake_bin,
            &lock_path,
            &[],
            &[
                ("FAKE_TRACE", trace.to_str().expect("utf8")),
                (GATE_BINARY_ENV, custom_gate.to_str().expect("utf8")),
            ],
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "stdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let trace_text = fs::read_to_string(&trace).expect("read gate-only trace");
        let lines: Vec<&str> = trace_text.lines().collect();
        assert_eq!(lines.len(), 5, "trace:\n{trace_text}");
        assert!(
            lines[0].contains(&format!(
                "jobs=2 target_arg={} target_env= locked=1 msgfmt=json-render-diagnostics",
                super::expected_product_path(&repo, "rust/target")
            )) && lines[0].ends_with("pkgs=psiv-campaign,psiv-native-verify"),
            "unexpected gate-only build trace:\n{trace_text}"
        );
        assert_eq!(
            lines[3],
            format!(
                "VERIFY: held= [flash-attack] [--gate-bin] [{}]",
                custom_gate.display()
            )
        );
        assert_eq!(lines[4], "CUSTOM_GATE: [gate] [--wait]");
    }
}

#[test]
fn e2e_shared_target_rebuild_during_route_cannot_change_candidate_steps() {
    let repo = clean_repo("e2e-shared-target");
    let fake_bin = setup_fake_bin(&repo, true);
    let lock = repo.scratch.path.join("shared.lock");
    let trace = repo.scratch.path.join("shared.trace");
    let canary = repo.scratch.path.join("other-revision-ran");
    let out = run_candidate_cli(
        &repo,
        &fake_bin,
        &lock,
        &[],
        &[
            ("CARGO_TARGET_DIR", "build/shared target"),
            ("FAKE_REPLACE_DURING_RUN", canary.to_str().unwrap()),
            ("FAKE_TRACE", trace.to_str().unwrap()),
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for name in ["psiv-campaign", "psiv-native-verify", "psiv-gate"] {
        let path = repo.path(&format!("build/shared target/release/{name}"));
        assert!(fs::read_to_string(path).unwrap().contains("replaced"));
    }
    assert!(
        !canary.exists(),
        "executed a different revision after verification"
    );
    let text = fs::read_to_string(trace).unwrap();
    assert!(text.contains("CAMPAIGN: held= [resume-check]"), "{text}");
    assert!(text.contains("VERIFY: held= [flash-attack]"), "{text}");
    assert!(text.contains("GATE: held= [gate] [--wait]"), "{text}");
    assert!(read_single_receipt(&repo).1.failures.is_empty());
}

#[test]
fn e2e_sigterm_during_stalled_git_status_cancels_cleanly() {
    cancel_git_probe("status");
}

#[test]
fn e2e_sigterm_during_initial_repository_discovery_reaps_git() {
    cancel_git_probe("rev-parse --show-toplevel");
}

#[test]
fn e2e_sigterm_during_lock_path_discovery_cancels_cleanly() {
    cancel_git_probe("rev-parse --path-format=absolute --git-common-dir");
}

fn cancel_git_probe(probe: &str) {
    let repo = clean_repo("e2e-sigterm-git-status");
    let fake_bin = setup_fake_bin(&repo, true);
    let real_git = find_in_path("git");
    write_executable(
        &fake_bin.join("git"),
        r#"#!/bin/sh
set -eu
if [ "$*" = "$FAKE_STALL_GIT_COMMAND" ] || { [ "$FAKE_STALL_GIT_COMMAND" = status ] && [ "${1:-}" = status ]; }; then
  exec "$FAKE_TEST_EXE" --exact e2e::stall_helper --nocapture
fi
exec "$FAKE_REAL_GIT" "$@"
"#,
    );

    let lock_path = repo.scratch.path.join("git-status-cancel.lock");
    let trace = repo.scratch.path.join("git-status-cancel.trace");
    let mut ready_sock = ReadySocket::bind("git-status-stall");
    let mut guard = ChildCleanupGuard::new(
        candidate_command(
            &repo,
            &fake_bin,
            &lock_path,
            &[],
            &[
                ("FAKE_TRACE", trace.to_str().expect("utf8")),
                ("FAKE_REAL_GIT", real_git.to_str().expect("utf8")),
                ("FAKE_STALL_GIT_COMMAND", probe),
                (STALL_ADDR_ENV, ready_sock.name()),
                ("CARGO_TARGET_DIR", "build/git-cancel-target"),
            ],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn candidate"),
    );

    let helper_pid = ready_sock.wait_ready(guard.child_mut(), READY_TIMEOUT);
    let helper_start_ticks = process_start_ticks(helper_pid);
    let mut helper_cleanup = PidCleanupGuard::new(helper_pid, helper_start_ticks);

    send_sigterm(guard.child_mut().id());
    let output = wait_with_output_timeout(guard.take(), WAIT_TIMEOUT);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(143),
        "stdout:\n{}\nstderr:\n{stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        stderr.contains("interrupted by SIGTERM"),
        "expected SIGTERM interruption message:\n{stderr}"
    );
    assert!(
        !process_still_alive(helper_pid, helper_start_ticks),
        "stalled git {probe} helper pid {helper_pid} survived SIGTERM"
    );
    helper_cleanup.disarm();

    assert!(
        !repo.path("build/candidate").exists(),
        "cancelled preflight must not create build/candidate or receipt"
    );
    assert!(
        !trace.exists(),
        "cancelled git {probe} preflight must not reach build"
    );
}

#[test]
fn e2e_stop_unblocks_a_full_pipe_after_the_last_step() {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fs::{
        Mode, OFlags,
        inotify::{self, CreateFlags, WatchFlags},
        open,
    };
    use rustix::io::{Errno, write};
    use std::os::fd::AsRawFd;

    let repo = clean_repo("candidate-full-stdout");
    let fake_bin = setup_fake_bin(&repo, true);
    let custom_gate = repo.scratch.path.join("waiting-gate");
    write_executable(
        &custom_gate,
        r#"#!/bin/sh
exec "$FAKE_TEST_EXE" --exact e2e::stall_helper --nocapture
"#,
    );
    let mut ready = ReadySocket::bind("output");
    let mut guard = ChildCleanupGuard::new(
        candidate_command(
            &repo,
            &fake_bin,
            &repo.scratch.path.join("test.lock"),
            &[],
            &[
                (GATE_BINARY_ENV, custom_gate.to_str().unwrap()),
                (STALL_ADDR_ENV, ready.name()),
            ],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap(),
    );
    ready.wait_ready(guard.child_mut(), READY_TIMEOUT);
    // Pause just the reader, without changing the child's descriptor flags.
    let reader = guard.child_mut().stdout.take().unwrap();
    let writer = open(
        format!("/proc/self/fd/{}", reader.as_raw_fd()),
        OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .unwrap();
    loop {
        match write(&writer, &[0; 4096]) {
            Err(Errno::AGAIN) => break,
            Err(Errno::INTR) | Ok(_) => {}
            Err(e) => panic!("filling pipe: {e}"),
        }
    }
    drop(writer);

    // Reading the final log means the gate has exited and its status is
    // about to be written. Keep the pipe undrained until the parent exits.
    let run = fs::read_dir(repo.path("build/candidate"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let log_open = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&log_open, run.join("gate.log"), WatchFlags::OPEN).unwrap();
    ready.accepted.clear();
    let mut events = [PollFd::new(&log_open, PollFlags::IN)];
    let timeout = Timespec::try_from(READY_TIMEOUT).unwrap();
    assert_eq!(poll(&mut events, Some(&timeout)).unwrap(), 1);
    send_sigterm(guard.child_mut().id());
    let output = wait_with_output_timeout(guard.take(), WAIT_TIMEOUT);
    assert_eq!(output.status.code(), Some(143));
    assert!(String::from_utf8_lossy(&output.stderr).contains("interrupted by SIGTERM"));
    assert!(!run.join("receipt.json").exists());
    drop(reader);
}
