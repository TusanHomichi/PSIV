#![cfg(target_os = "linux")]
//! Shared synthetic process fixtures and self-spawned helpers for
//! certification signal-cancellation tests (`#887`).

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use psiv_gate::locations::LockPaths;
use psiv_gate::reservation::{Request, Reservation, cap};
use psiv_gate::supervise;
use psiv_native_verify::certification::{
    CertificationPlan, CertifyFlags, CertifyReceipt, CompareBackend, DisplayMode, ExecutionConfig,
    ExitLeakBackend, LaunchTimeout, Pair, build_xvfb_config_with_trampoline,
    collect_git_provenance, execute_plan, write_receipt,
};
use psiv_native_verify::godot::{GodotEnv, VERSION_FILE, resolve};
use psiv_native_verify::run_root::create_run_root;
use psiv_pack::png::encode_rgb;
use rustix::process::{Pid, Signal, kill_process, setsid};

use crate::run_root_common::Checkout;

pub(super) const BIN: &str = env!("CARGO_BIN_EXE_psiv-native-verify");
const GATE_HELPER_ENV: &str = "PSIV_CERTIFY_TEST_GATE_LOCK";
pub(super) const CAPTURE_HELPER_ENV: &str = "PSIV_CERTIFY_TEST_CAPTURE_HELPER";
const ORPHAN_MODE_ENV: &str = "PSIV_CERTIFY_TEST_ORPHAN_MODE";
const ORPHAN_PID_ENV: &str = "PSIV_CERTIFY_TEST_ORPHAN_PID";
const ORPHAN_STUBBORN_ENV: &str = "PSIV_CERTIFY_TEST_ORPHAN_STUBBORN";
pub(super) const TIMEOUT: Duration = Duration::from_secs(15);

pub(super) fn write_executable(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create executable parent dir");
    }
    fs::write(path, body).expect("write executable script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

fn process_alive(pid: u32) -> bool {
    let Some(raw) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
        return false;
    };
    match rustix::process::test_kill_process(raw) {
        Ok(()) => true,
        Err(errno) => errno != rustix::io::Errno::SRCH,
    }
}

pub(super) fn send_signal(pid: u32, signal: Signal) {
    let raw = Pid::from_raw(i32::try_from(pid).expect("pid fits i32")).expect("nonzero pid");
    kill_process(raw, signal).expect("deliver signal");
}

pub(super) fn assert_dead_soon(pid: u32, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if !process_alive(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("{label} pid {pid} remained alive after cancellation");
}

pub(super) fn wait_for_pid(child: &mut Child, path: &Path) -> u32 {
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        if let Ok(text) = fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<u32>()
            && pid > 0
        {
            return pid;
        }
        check_running(child, path, deadline);
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for pid file {}", path.display());
}

pub(super) fn wait_for_file(child: &mut Child, path: &Path) {
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        if path.is_file() {
            return;
        }
        check_running(child, path, deadline);
        std::thread::sleep(Duration::from_millis(15));
    }
    panic!("timed out waiting for {}", path.display());
}

fn check_running(child: &mut Child, path: &Path, deadline: Instant) {
    if child.try_wait().expect("poll child").is_some() {
        let out = collect_output(child, deadline.saturating_duration_since(Instant::now()));
        panic!(
            "child exited early ({}) before creating {}\nstdout:\n{}\nstderr:\n{}",
            out.status,
            path.display(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

pub(super) fn wait_child_output(child: Child) -> Output {
    wait_child_output_for(child, TIMEOUT)
}

pub(super) fn wait_child_output_for(mut child: Child, timeout: Duration) -> Output {
    collect_output(&mut child, timeout)
}

// Wait for both stream EOFs and process exit under one deadline. Waiting
// before reading can fill either pipe. Reading to EOF after exit can hang
// on a still-running descendant that inherited the write end.
fn collect_output(child: &mut Child, timeout: Duration) -> Output {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::io::{Errno, read};
    use rustix::process::{PidfdFlags, pidfd_open};
    use std::os::fd::AsFd;

    let mut deadline = Instant::now() + timeout;
    let mut timed_out = false;
    drop(child.stdin.take());
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut streams = Vec::new();
    if let Some(stream) = &stdout {
        streams.push((stream.as_fd(), &mut out));
    }
    if let Some(stream) = &stderr {
        streams.push((stream.as_fd(), &mut err));
    }
    let pid = Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
    // A pidfd can wake poll on exit even when descendants hold a pipe open.
    // Older kernels and restricted builders may only support try_wait.
    let process = if child.try_wait().unwrap().is_none() {
        pidfd_open(pid, PidfdFlags::empty()).ok()
    } else {
        None
    };
    let mut buffer = [0; 8192];
    loop {
        let status = child.try_wait().expect("poll test child");
        if !timed_out
            && let Some(status) = status
            && streams.is_empty()
        {
            return Output {
                status,
                stdout: out,
                stderr: err,
            };
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || (timed_out && status.is_some()) {
            if status.is_none() {
                if !timed_out {
                    // Drain while the gate forwards TERM and reaps its group.
                    // Exiting during this grace period still fails the test.
                    timed_out = true;
                    let _ = kill_process(pid, Signal::TERM);
                    deadline = Instant::now() + Duration::from_secs(8);
                    continue;
                }
                let _ = child.kill();
                let _ = child.wait();
            }
            panic!(
                "child or output pipe timed out after {timeout:?}\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&out),
                String::from_utf8_lossy(&err)
            );
        }
        let mut fds: Vec<_> = streams
            .iter()
            .map(|(fd, _)| PollFd::from_borrowed_fd(*fd, PollFlags::IN))
            .collect();
        let wait = match (status, &process) {
            (None, Some(process)) => {
                fds.push(PollFd::new(process, PollFlags::IN));
                remaining
            }
            (None, None) => remaining.min(Duration::from_millis(20)),
            (Some(_), _) => remaining,
        };
        let wait = Timespec::try_from(wait).unwrap();
        match poll(&mut fds, Some(&wait)) {
            Err(Errno::INTR) => continue,
            Err(error) => panic!("poll test child: {error}"),
            Ok(_) => {}
        }
        for i in (0..streams.len()).rev() {
            if fds[i].revents().is_empty() {
                continue;
            }
            match read(streams[i].0, &mut buffer[..]) {
                Ok(0) => {
                    streams.remove(i);
                }
                Ok(n) => streams[i].1.extend_from_slice(&buffer[..n]),
                Err(Errno::INTR | Errno::AGAIN) => {}
                Err(error) => panic!("read test output: {error}"),
            }
        }
    }
}

pub(super) fn is_lock_held(path: &Path) -> bool {
    let Ok(file) = File::options().read(true).write(true).open(path) else {
        return false;
    };
    match file.try_lock() {
        Ok(()) => {
            file.unlock().expect("release independent lock probe");
            false
        }
        Err(fs::TryLockError::WouldBlock) => true,
        Err(error) => panic!("cannot probe lock {}: {error}", path.display()),
    }
}

#[track_caller]
pub(super) fn assert_lock_released(path: &Path) {
    assert!(
        !is_lock_held(path),
        "heavy lock {} remained held after cancellation",
        path.display()
    );
}

pub(super) fn orphan_spawn_snippet(pid_file: &Path, stubborn: bool) -> String {
    let exe = std::env::current_exe().expect("current test executable");
    format!(
        "{mode}=spawn {pid}='{pid_path}' {stub}={stub_val} '{exe}' --exact detached_orphan_helper --nocapture",
        mode = ORPHAN_MODE_ENV,
        pid = ORPHAN_PID_ENV,
        pid_path = pid_file.display(),
        stub = ORPHAN_STUBBORN_ENV,
        stub_val = if stubborn { "1" } else { "0" },
        exe = exe.display(),
    )
}

pub(super) fn setup_checkout_with_version(label: &str) -> Checkout {
    let checkout = Checkout::new(label);
    fs::write(checkout.source.join(VERSION_FILE), "4.7.1\n").expect("write .godot-version");
    fs::create_dir_all(checkout.source.join("rust")).expect("create rust dir");
    fs::write(
        checkout.source.join("rust/Cargo.toml"),
        "[workspace]\nmembers = []\n",
    )
    .expect("write dummy Cargo.toml");
    let _ = Command::new("git")
        .args(["add", VERSION_FILE, "rust/Cargo.toml"])
        .current_dir(&checkout.source)
        .output();
    let _ = Command::new("git")
        .args(["commit", "-m", "add version and manifest"])
        .current_dir(&checkout.source)
        .output();
    checkout
}

/// Run the generated wrapper through its interpreter. Linux can refuse
/// direct execution with ETXTBSY if a sibling fork inherited the writer.
/// The script still execs the lock helper, preserving the signal target.
pub(super) fn gate_wrapper_command(wrapper: &Path) -> Command {
    let mut command = Command::new("/bin/sh");
    command.arg(wrapper);
    command
}

/// Build an executable wrapper that delegates `psiv-gate lock ...` directly to
/// the shared `psiv_gate::locations` and `psiv_gate::reservation` production
/// helpers without exporting `psiv-gate`'s CLI module.
pub(super) fn setup_real_gate_wrapper(dir: &Path) -> PathBuf {
    let exe = std::env::current_exe().expect("current test executable");
    let wrapper = dir.join("bin/real-psiv-gate");
    write_executable(
        &wrapper,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             if [ \"${{1:-}}\" != 'lock' ]; then\n\
               echo \"unexpected subcommand: ${{1:-}}\" >&2\n\
               exit 2\n\
             fi\n\
             shift\n\
             sep=\"$(printf '\\037')\"\n\
             joined=''\n\
             first=1\n\
             for arg in \"$@\"; do\n\
               if [ \"$first\" -eq 1 ]; then\n\
                 joined=\"$arg\"\n\
                 first=0\n\
               else\n\
                 joined=\"${{joined}}${{sep}}${{arg}}\"\n\
               fi\n\
             done\n\
             export {GATE_HELPER_ENV}=\"$joined\"\n\
             if [ \"$#\" -eq 0 ] || [ \"$1\" = 'slots' ]; then\n\
               out=\"$('{}' --exact psiv_gate_lock_helper --nocapture)\" || exit $?\n\
               printf '%s\\n' \"$out\" | tail -n 1\n\
               exit 0\n\
             fi\n\
             exec '{}' --exact psiv_gate_lock_helper --nocapture\n",
            exe.display(),
            exe.display(),
        ),
    );
    wrapper
}

pub(super) fn setup_fake_godot_version_only(dir: &Path) -> PathBuf {
    let bin = dir.join("bin/fake-godot");
    write_executable(
        &bin,
        "#!/bin/sh\n\
         if [ \"${1:-}\" = '--version' ]; then\n\
           echo '4.7.1.stable.official.synthetic'\n\
           exit 0\n\
         fi\n\
         exit 0\n",
    );
    bin
}

pub(super) fn setup_fake_xvfb(
    dir: &Path,
    pid_file: &Path,
    sleep_pid_file: &Path,
    orphan_pid_file: &Path,
    stubborn: bool,
) -> PathBuf {
    let bin = dir.join("bin/fake-xvfb");
    let trap_line = if stubborn {
        "trap '' TERM INT HUP"
    } else {
        "trap 'exit 0' TERM INT HUP"
    };
    let spawn_orphan = orphan_spawn_snippet(orphan_pid_file, stubborn);
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             fd=''\n\
             while [ \"$#\" -gt 0 ]; do\n\
               if [ \"$1\" = '-displayfd' ]; then\n\
                 fd=\"$2\"; shift 2\n\
               else\n\
                 shift\n\
               fi\n\
             done\n\
             {trap_line}\n\
             printf '%s\\n' \"$$\" > '{pid}.tmp'\n\
             mv '{pid}.tmp' '{pid}'\n\
             sleep 120 &\n\
             printf '%s\\n' \"$!\" > '{sleep_pid}.tmp'\n\
             mv '{sleep_pid}.tmp' '{sleep_pid}'\n\
             {spawn_orphan}\n\
             printf '89\\n' > \"/proc/self/fd/$fd\"\n\
             while true; do sleep 1; done\n",
            pid = pid_file.display(),
            sleep_pid = sleep_pid_file.display(),
        ),
    );
    bin
}

pub(super) fn solid_retail_png(rgb: [u8; 3]) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(320 * 224 * 3);
    for _ in 0..(320 * 224) {
        pixels.extend_from_slice(&rgb);
    }
    encode_rgb(320, 224, &pixels).expect("encode retail PNG")
}

/// Self-helper entrypoint backing `setup_real_gate_wrapper` through the shared
/// `psiv_gate::reservation::Reservation::run_configured_command` path.
pub(crate) fn run_gate_lock_helper_if_requested() {
    let Some(raw) = std::env::var_os(GATE_HELPER_ENV) else {
        return;
    };
    let args: Vec<OsString> = if raw.is_empty() {
        Vec::new()
    } else {
        raw.as_bytes()
            .split(|&b| b == 0x1f)
            .map(|slice| OsStr::from_bytes(slice).to_os_string())
            .collect()
    };
    let code = match args.as_slice() {
        [] => match LockPaths::current() {
            Ok(paths) => {
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(paths.heavy.as_os_str().as_bytes());
                let _ = writeln!(out);
                0
            }
            Err(err) => {
                eprintln!("{err}");
                2
            }
        },
        [cmd] if cmd == "slots" => match cap() {
            Ok(slots) => {
                println!("{slots}");
                0
            }
            Err(err) => {
                eprintln!("{err}");
                2
            }
        },
        [cmd, rest @ ..] if cmd == "run" => {
            let mut class: Option<String> = None;
            let mut slots = 1usize;
            let mut idx = 0usize;
            let mut argv: Option<&[OsString]> = None;
            while idx < rest.len() {
                let token = &rest[idx];
                if token == "--class" {
                    class = rest
                        .get(idx + 1)
                        .and_then(|v| v.to_str())
                        .map(str::to_owned);
                    idx += 2;
                } else if token == "--slots" {
                    slots = rest
                        .get(idx + 1)
                        .and_then(|v| v.to_str())
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(1);
                    idx += 2;
                } else if token == "--" {
                    argv = Some(&rest[idx + 1..]);
                    break;
                } else {
                    eprintln!("unexpected lock run flag: {token:?}");
                    std::process::exit(2);
                }
            }
            let Some(class) = class else {
                eprintln!("missing --class");
                std::process::exit(2);
            };
            let Some(argv) = argv.filter(|a| !a.is_empty()) else {
                eprintln!("missing command after --");
                std::process::exit(2);
            };
            let paths = match LockPaths::current() {
                Ok(paths) => paths,
                Err(err) => {
                    eprintln!("{err}");
                    std::process::exit(2);
                }
            };
            let request = Request {
                class: &class,
                priority: false,
                slots,
            };
            supervise::install().expect("install lock helper supervision");
            match Reservation::run_configured_command(
                &paths.heavy,
                request,
                Command::new(&argv[0]).args(&argv[1..]),
                None,
                &mut std::io::stderr(),
            ) {
                Ok(code) => code,
                Err(err) => {
                    eprintln!("{err}");
                    2
                }
            }
        }
        other => {
            eprintln!("unsupported lock helper args: {other:?}");
            2
        }
    };
    std::process::exit(i32::from(code));
}

/// Self-helper entrypoint that double-forks a detached `setsid` orphan adopted
/// directly by the nearest subreaper.
pub(crate) fn run_detached_orphan_helper_if_requested() {
    let Some(mode) = std::env::var_os(ORPHAN_MODE_ENV) else {
        return;
    };
    let pid_file = PathBuf::from(std::env::var_os(ORPHAN_PID_ENV).expect("orphan pid file"));
    let stubborn = std::env::var_os(ORPHAN_STUBBORN_ENV).as_deref() == Some(OsStr::new("1"));
    match mode.to_str() {
        Some("spawn") => {
            use std::io::Read;
            use std::os::fd::OwnedFd;
            use std::os::unix::net::UnixStream;

            // The fake editor may exit immediately after this helper returns.
            // Keep it alive until the new session and signal handling exist.
            // Use fd 0 for the handshake so libtest output cannot satisfy it.
            let (mut ready, notify) = UnixStream::pair().expect("orphan readiness channel");
            ready.set_read_timeout(Some(TIMEOUT)).unwrap();
            let exe = std::env::current_exe().expect("current test executable");
            let mut child = Command::new(exe)
                .args(["--exact", "detached_orphan_helper", "--nocapture"])
                .env(ORPHAN_MODE_ENV, "hold")
                .stdin(Stdio::from(OwnedFd::from(notify)))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn detached orphan");
            let mut message = [0; 5];
            let publish = ready.read_exact(&mut message).and_then(|()| {
                if &message != b"ready" {
                    return Err(std::io::Error::other("unexpected orphan readiness message"));
                }
                let tmp = pid_file.with_extension("tmp");
                fs::write(&tmp, format!("{}\n", child.id()))?;
                fs::rename(tmp, &pid_file)
            });
            if let Err(error) = publish {
                let _ = child.kill();
                let _ = child.wait();
                panic!("detached orphan did not become ready: {error}");
            }
            std::process::exit(0);
        }
        Some("hold") => {
            setsid().expect("setsid in detached orphan");
            if stubborn {
                let err = Command::new("/bin/sh")
                    .args([
                        "-c",
                        "trap '' TERM INT HUP; printf ready >&0 || exit 1; exec 0</dev/null; \
                         while true; do sleep 1; done",
                    ])
                    .exec();
                panic!("exec stubborn orphan shell failed: {err}");
            }
            assert_eq!(
                rustix::io::write(std::io::stdin(), b"ready").expect("announce detached orphan"),
                5
            );
            loop {
                std::thread::park();
            }
        }
        other => panic!("unknown orphan helper mode: {other:?}"),
    }
}

/// Self-helper entrypoint exercising full multi-pair capture cancellation with
/// real `psiv_gate::supervise`, real `RunRoot`, real `__exec-pdeathsig` fake
/// Xvfb, production `LaunchTimeout::Scaled` (`timeout <N>s <godot>`),
/// `execute_plan`, and atomic `write_receipt`.
pub(crate) fn run_capture_helper_if_requested() {
    let Some(root_raw) = std::env::var_os(CAPTURE_HELPER_ENV) else {
        return;
    };
    supervise::install().expect("install supervision in capture helper");
    let cancel = supervise::cancel_flag().expect("cancel flag armed");

    let work_dir = PathBuf::from(root_raw);
    let source = PathBuf::from(std::env::var_os("TEST_SOURCE").expect("TEST_SOURCE"));
    let receipt = PathBuf::from(std::env::var_os("TEST_RECEIPT").expect("TEST_RECEIPT"));
    let godot_bin = PathBuf::from(std::env::var_os("TEST_GODOT").expect("TEST_GODOT"));
    let xvfb_bin = PathBuf::from(std::env::var_os("TEST_XVFB").expect("TEST_XVFB"));
    let fixtures = PathBuf::from(std::env::var_os("TEST_FIXTURES").expect("TEST_FIXTURES"));
    let expected_sha = std::env::var("TEST_EXPECTED_SHA").expect("TEST_EXPECTED_SHA");

    let godot_env = GodotEnv::new().with_godot(godot_bin.to_string_lossy().as_ref());
    let godot = resolve(&godot_env, &source.join(VERSION_FILE)).expect("resolve fake godot");
    let run_root = create_run_root(
        &receipt.join("run-root"),
        &psiv_native_verify::run_root::RunRootOptions::new(&source).with_projects(1),
    )
    .expect("create run root");

    let env_1: &[(&str, &str)] = &[("PSIV_DEBUG_PAIR", "first")];
    let env_2: &[(&str, &str)] = &[("PSIV_DEBUG_PAIR", "second")];
    let env_3: &[(&str, &str)] = &[("PSIV_DEBUG_PAIR", "third")];
    let pairs = vec![
        Pair {
            name: "pair-first",
            env: env_1,
            tick: 300,
            oracle_frame: "expected/frame_1.png",
            oracle_sha256: &expected_sha,
            recipe: None,
        },
        Pair {
            name: "pair-second",
            env: env_2,
            tick: 200,
            oracle_frame: "expected/frame_2.png",
            oracle_sha256: &expected_sha,
            recipe: None,
        },
        Pair {
            name: "pair-third",
            env: env_3,
            tick: 100,
            oracle_frame: "expected/frame_3.png",
            oracle_sha256: &expected_sha,
            recipe: None,
        },
    ];
    let flags = CertifyFlags::bundled().expect("bundled flags");
    let plan = CertificationPlan::from_pairs(pairs, flags.clone()).expect("build plan");
    let xvfb_cfg = build_xvfb_config_with_trampoline(&flags, &xvfb_bin, Path::new(BIN));
    let mut inherited: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    inherited.insert(
        "FAKE_SHOT_FIXTURES".to_owned(),
        fixtures.to_string_lossy().into_owned(),
    );

    // Exercise the actual production `LaunchTimeout::Scaled` path (`timeout <N>s <godot>`).
    let mut config = ExecutionConfig::new(&work_dir, &receipt, 1, &flags)
        .with_display(DisplayMode::xvfb_with(xvfb_cfg))
        .with_launch_timeout(LaunchTimeout::Scaled)
        .with_inherited_env(inherited)
        .with_cancel(cancel);
    if let Some(binary) = std::env::var_os("TEST_CERTIFY_COMPARE") {
        config = config.with_compare(CompareBackend::Command(binary.into()));
    }
    if let Some(binary) = std::env::var_os("TEST_CERTIFY_SCANNER") {
        config = config.with_exit_leaks(ExitLeakBackend::Command(binary.into()));
    }

    let outcome = execute_plan(&plan, &run_root, &godot, &config).expect("execute synthetic plan");
    supervise::stop_descendants_within(Duration::from_secs(1));
    run_root.release().expect("release run root");

    let stop_sig = supervise::stopped().ok().flatten();
    if stop_sig.is_some() {
        assert!(outcome.interrupted.is_some(), "executor lost interruption");
        assert!(!outcome.all_passed());
    }
    let interrupted = match stop_sig {
        Some(sig) => Some(supervise::format_stop_reason(sig)),
        None => outcome.interrupted.clone(),
    };
    let receipt_record = CertifyReceipt {
        git: collect_git_provenance(&source),
        jobs: 1,
        launches: outcome.planned_launches,
        oracle_s: outcome.oracle_s,
        capture_s: outcome.capture_s,
        interrupted,
        backend: psiv_native_verify::certification::CaptureBackendKind::Godot,
        run_root: Some(run_root.record.clone()),
        bevy: None,
        pairs: outcome.verdicts.clone(),
    };
    write_receipt(&receipt, &receipt_record).expect("write partial receipt");

    let code = match stop_sig {
        Some(sig) => 128i32 + i32::from(sig),
        None if outcome.all_passed() => 0,
        None => 1,
    };
    std::process::exit(code);
}
