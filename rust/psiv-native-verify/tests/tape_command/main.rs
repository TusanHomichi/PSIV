#![cfg(target_os = "linux")]
//! Hermetic synthetic integration tests for `psiv-native-verify tape` (`#887`).
//!
//! Zero live runs, zero ROM/pack inputs, zero real Godot/Xvfb, zero network,
//! zero Python: every external tool is a tiny POSIX `/bin/sh` stub inside a
//! per-test scratch directory, and Linux `/proc/<pid>/maps` extension-mapping
//! verification is exercised for real by staging a copy of `/bin/sh` as the
//! synthetic `libpsiv_godot.so` and having the direct Rust fake-Godot helper
//! own a process executing that snapshotted binary while blocked on a pipe.

#[expect(dead_code, reason = "shared hermetic run-root test fixture")]
#[path = "../run_root_common/mod.rs"]
mod run_root_common;

mod cli_and_lock;
mod controls;
mod evidence_controls;
mod fake_godot;
mod rss_and_supervision;
#[expect(dead_code, reason = "shared signal and psiv-gate lock test helpers")]
#[path = "../certification/signals/helpers.rs"]
mod signal_helpers;
mod signals;

use std::fs;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use psiv_native_verify::godot::VERSION_FILE;
use psiv_native_verify::native_rss;
use psiv_native_verify::run_root::sha256_file;
use serde_json::{Value, json};

use crate::fake_godot::setup_fake_godot;
use crate::run_root_common::Checkout;

pub(crate) const BIN: &str = env!("CARGO_BIN_EXE_psiv-native-verify");
pub(crate) const TEST_GODOT_VERSION: &str = "4.7.1";
pub(crate) const EVERY: i64 = 2500;
pub(crate) const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn write_executable(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create executable parent dir");
    }
    fs::write(path, body).expect("write executable script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod +x");
}

/// Log the admission request but exercise real locks and ancestor evidence,
/// including in tests that use an explicit helper binary.
fn recording_gate(dir: &Path, log: &Path, lock: &Path) -> PathBuf {
    let gate = signal_helpers::setup_real_gate_wrapper(dir);
    let bin = dir.join("bin/record-gate");
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\nset -eu\n\
             printf '%s\\n' \"$*\" >> '{log}'\n\
             if [ \"${{PSIV_HEAVY_LOCK_HELD:-}}\" = '{lock}' ]; then\n\
               printf 'NESTED %s\\n' \"${{PSIV_HEAVY_LOCK_CLASS:-}}\" >> '{log}'\n\
             fi\n\
             export PSIV_HEAVY_LOCK='{lock}'\n\
             exec '{gate}' \"$@\"\n",
            log = log.display(),
            lock = lock.display(),
            gate = gate.display(),
        ),
    );
    bin
}

pub(crate) fn setup_fake_xvfb_run(dir: &Path, log_file: &Path) -> PathBuf {
    let bin = dir.join("bin/fake-xvfb-run");
    write_executable(
        &bin,
        &format!(
            "#!/bin/sh\n\
             set -eu\n\
             printf '%s\\n' \"$*\" >> '{log}'\n\
             if [ \"${{1:-}}\" = '-a' ]; then\n\
               shift\n\
             fi\n\
             export DISPLAY=':99'\n\
             \"$@\"\n",
            log = log_file.display()
        ),
    );
    bin
}

pub(crate) struct TapeFixture {
    pub checkout: Checkout,
    pub library_sha256: String,
    pub gate_bin: PathBuf,
    pub gate_log: PathBuf,
    pub lock_file: PathBuf,
    pub godot_bin: PathBuf,
    pub xvfb_run_bin: PathBuf,
    pub xvfb_log: PathBuf,
    pub pack: PathBuf,
    pub tape: PathBuf,
    pub probe_save: PathBuf,
}

impl TapeFixture {
    fn start_from_save(&self, save: &Path) -> Vec<u8> {
        let initial = fs::read(&self.tape).unwrap();
        let hash = psiv_runtime::tape::fnv1a64(&fs::read(save).unwrap());
        let text = std::str::from_utf8(&initial)
            .unwrap()
            .replace("start new-game", &format!("start save {hash:016x}"));
        fs::write(&self.tape, text).unwrap();
        initial
    }

    pub fn new(label: &str) -> Self {
        let checkout = Checkout::new(label);
        fs::copy("/bin/sh", &checkout.library).expect("stage synthetic extension executable");
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&checkout.library, fs::Permissions::from_mode(0o755))
                .expect("chmod +x synthetic extension");
        }
        let library_sha256 = sha256_file(&checkout.library).expect("hash synthetic extension");
        fs::write(
            checkout.source.join(VERSION_FILE),
            format!("{TEST_GODOT_VERSION}\n"),
        )
        .expect("write .godot-version");
        fs::create_dir_all(checkout.source.join("rust")).expect("create rust dir");
        fs::write(checkout.source.join("rust/Cargo.toml"), "[workspace]\n")
            .expect("write Cargo.toml");
        fs::create_dir_all(checkout.source.join("tools/native")).expect("create tools/native");
        fs::write(
            checkout.source.join("tools/native/native_tape.gd"),
            "# synthetic driver\n",
        )
        .expect("write native_tape.gd");
        checkout.git(&["config", "user.name", "Test User"]);
        checkout.git(&["config", "user.email", "test@example.invalid"]);
        checkout.git(&[
            "add",
            ".godot-version",
            "godot/project.godot",
            "godot/psiv.gdextension",
            "rust/Cargo.toml",
            "tools/native/native_tape.gd",
        ]);
        checkout.git(&["commit", "-qm", "base"]);

        let gate_log = checkout.dir.join("gate.log");
        let lock_file = checkout.dir.join("heavy.lock");
        let gate_bin = recording_gate(&checkout.dir, &gate_log, &lock_file);
        let godot_bin = setup_fake_godot(&checkout.dir);
        let xvfb_log = checkout.dir.join("xvfb.log");
        let xvfb_run_bin = setup_fake_xvfb_run(&checkout.dir, &xvfb_log);

        let pack = checkout.dir.join("pack");
        fs::create_dir_all(&pack).expect("create pack");
        fs::write(pack.join("manifest.json"), "{}\n").expect("write pack manifest");

        let tape = checkout.dir.join("run.tape");
        fs::write(
            &tape,
            b"psiv-tape 1\nstart new-game\nframes 100000\npads\n00 100000\n",
        )
        .expect("write tape");

        let probe_save = checkout.dir.join("academy.sram");
        fs::write(&probe_save, b"probe save").expect("write probe save");

        Self {
            checkout,
            library_sha256,
            gate_bin,
            gate_log,
            lock_file,
            godot_bin,
            xvfb_run_bin,
            xvfb_log,
            pack,
            tape,
            probe_save,
        }
    }

    /// The test itself is the supervisor for a direct worker invocation.
    pub fn hold(&self, class: &str) -> psiv_gate::reservation::Reservation {
        use psiv_gate::reservation::{Request, Reservation};
        let grant = Reservation::obtain_for_grant(
            &self.lock_file,
            Request {
                class,
                slots: 1,
                priority: false,
            },
            false,
        )
        .expect("obtain real isolated test reservation");
        assert!(!grant.is_nested());
        grant
    }

    pub fn base_command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.arg("tape")
            .arg("--root")
            .arg(&self.checkout.source)
            .arg("--gate-bin")
            .arg(&self.gate_bin)
            .env("PSIV_GODOT", &self.godot_bin)
            .env("HOME", &self.checkout.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.checkout.home.join("gitconfig"))
            .env("GIT_CEILING_DIRECTORIES", &self.checkout.dir)
            .env_remove("PSIV_HEAVY_LOCK_HELD")
            .env_remove("PSIV_HEAVY_LOCK_CLASS")
            .env_remove("PSIV_HEAVY_LOCK_SLOTS")
            .env_remove("PSIV_GATE_BINARY");
        cmd
    }

    pub fn run_tape(
        &self,
        out_name: &str,
        extra_args: &[&str],
        extra_env: &[(&str, String)],
    ) -> (Output, PathBuf) {
        let out = self.checkout.dir.join(out_name);
        let mut cmd = self.base_command();
        cmd.arg("--tape")
            .arg(&self.tape)
            .arg("--pack")
            .arg(&self.pack)
            .arg("--out")
            .arg(&out)
            .arg("--timeout")
            .arg("60")
            .args(extra_args);
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let output = cmd.output().expect("run psiv-native-verify tape");
        (output, out)
    }
}

pub(crate) fn read_receipt(out: &Path) -> Value {
    let text = fs::read_to_string(out.join("receipt.json")).expect("read receipt.json");
    serde_json::from_str(&text).expect("parse receipt.json")
}

pub(crate) fn synthetic_samples(rows: &[(f64, f64, i64, i64)]) -> Value {
    let mut out = Vec::with_capacity(rows.len());
    for (index, &(rss, static_mb, objects, map_id)) in rows.iter().enumerate() {
        let i = (index + 1) as i64;
        out.push(json!({
            "frame": EVERY * i,
            "elapsed_ms": 1000 * i,
            "rss_kb": (rss * 1024.0) as i64,
            "static_kb": (static_mb * 1024.0) as i64,
            "rust_live_bytes": ((rss - static_mb) * 1024.0 * 1024.0) as i64,
            "objects": objects,
            "map": map_id,
            "activity": "field",
        }));
    }
    Value::Array(out)
}

pub(crate) fn synthetic_probe(static_mb: f64, objects: i64, extension_mb: f64) -> Value {
    let settle = native_rss::PROBE_SETTLE_FRAMES;
    let every = native_rss::PROBE_SAMPLE_EVERY;
    let count = native_rss::PROBE_SAMPLES;
    let caches = json!({
        "battle_command_tiles": {
            "entries": 0.0,
            "textures": 0.0,
            "nodes": 0.0,
            "other_objects": 0.0,
            "bytes": 0.0,
            "ceiling": 100.0,
        }
    });
    let samples: Vec<Value> = (0..count)
        .map(|i| {
            json!({
                "frame": settle + every * ((i + 1) as i64),
                "rss_kb": ((static_mb + extension_mb) * 1024.0) as i64,
                "rust_live_bytes": (extension_mb * 1024.0 * 1024.0) as i64,
                "static_kb": (static_mb * 1024.0) as i64,
                "objects": objects,
                "orphan_nodes": 0,
                "nodes": 30,
                "caches": caches,
                "activity": "field",
                "map": 19,
            })
        })
        .collect();
    json!({
        "settled": true,
        "frames_waited": settle + 2000,
        "objects_per_texture": 2,
        "orphan_monitor_alive": true,
        "samples": samples,
    })
}

pub(crate) fn synthetic_bracket(start_static: f64, end_static: f64) -> Value {
    json!({
        "start": synthetic_probe(start_static, 2800, 150.0),
        "end": synthetic_probe(end_static, 2800, 150.0),
    })
}

/// Pre-opened `O_RDWR | O_NONBLOCK` named pipe for event-based readiness
/// signaling between test harnesses and child processes without polling loops.
pub(crate) struct ReadyFifo {
    path: PathBuf,
    fd: OwnedFd,
}

impl ReadyFifo {
    pub fn create(path: PathBuf) -> Self {
        use rustix::fs::{CWD, Mode, OFlags, mkfifoat, open};
        mkfifoat(CWD, &path, Mode::RUSR | Mode::WUSR)
            .unwrap_or_else(|err| panic!("mkfifoat {}: {err}", path.display()));
        let fd = open(
            &path,
            OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap_or_else(|err| panic!("open ready fifo {}: {err}", path.display()));
        Self { path, fd }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn write_line(&self, line: &str) {
        use rustix::io::{Errno, write};
        let payload = format!("{line}\n");
        let bytes = payload.as_bytes();
        let mut written = 0;
        while written < bytes.len() {
            match write(&self.fd, &bytes[written..]) {
                Ok(n) => written += n,
                Err(err) if err == Errno::INTR => continue,
                Err(err) => panic!("write ready fifo {}: {err}", self.path.display()),
            }
        }
    }

    pub fn wait_line_until_wake(
        &self,
        wake_fd: BorrowedFd<'_>,
        timeout: Duration,
    ) -> Result<String, String> {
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
                return Err(format!(
                    "timed out after {timeout:?} waiting for {}",
                    self.path.display()
                ));
            };
            let wait = Timespec::try_from(remaining)
                .map_err(|err| format!("invalid poll timeout: {err}"))?;
            let mut fds = [
                PollFd::from_borrowed_fd(self.fd.as_fd(), PollFlags::IN),
                PollFd::from_borrowed_fd(wake_fd, PollFlags::empty()),
            ];
            match poll(&mut fds, Some(&wait)) {
                Err(err) if err == Errno::INTR => continue,
                Err(err) => {
                    return Err(format!(
                        "poll failed waiting for {}: {err}",
                        self.path.display()
                    ));
                }
                Ok(0) => continue,
                Ok(_) => {}
            }
            if fds[0].revents().contains(PollFlags::IN) {
                loop {
                    match read(&self.fd, &mut chunk[..]) {
                        Ok(0) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            if buf.contains(&b'\n') {
                                break;
                            }
                        }
                        Err(err)
                            if err == Errno::INTR
                                || err == Errno::AGAIN
                                || err == Errno::WOULDBLOCK =>
                        {
                            break;
                        }
                        Err(err) => {
                            return Err(format!("read failed on {}: {err}", self.path.display()));
                        }
                    }
                }
                if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    return Ok(String::from_utf8_lossy(&buf[..pos]).trim().to_owned());
                }
            }
            if !fds[1].revents().is_empty() {
                return Err(format!(
                    "stopped waiting for {} before readiness arrived",
                    self.path.display()
                ));
            }
        }
    }

    pub fn wait_line_or_child_exit(
        &self,
        child: &mut Child,
        timeout: Duration,
    ) -> Result<String, String> {
        // Poll for a hangup without consuming the child's diagnostics. Reading
        // either stream to EOF here could block on a grandchild holding it open.
        let stderr = child.stderr.as_ref().expect("piped stderr for readiness");
        self.wait_line_until_wake(stderr.as_fd(), timeout)
            .map_err(|why| format!("{why} (child status {:?})", child.try_wait()))
    }
}

pub(crate) fn wait_exited_briefly(
    child: &mut Child,
    limit: Duration,
) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) fn wait_for_file_ready(path: &Path, limit: Duration) -> bool {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    use rustix::io::{Errno, read};

    if path.is_file() {
        return true;
    }
    let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return false;
    };
    let inotify_fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)
        .expect("inotify_init1 for file readiness");
    inotify::add_watch(
        &inotify_fd,
        parent,
        WatchFlags::CREATE | WatchFlags::MOVED_TO,
    )
    .unwrap_or_else(|err| panic!("inotify_add_watch {}: {err}", parent.display()));
    if path.is_file() {
        return true;
    }

    let deadline = Instant::now() + limit;
    let mut buf = [0u8; 4096];
    loop {
        if path.is_file() {
            return true;
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return path.is_file();
        };
        let Ok(wait) = Timespec::try_from(remaining) else {
            return path.is_file();
        };
        let mut fds = [PollFd::from_borrowed_fd(inotify_fd.as_fd(), PollFlags::IN)];
        match poll(&mut fds, Some(&wait)) {
            Err(err) if err == Errno::INTR => continue,
            Err(err) => panic!("poll inotify {}: {err}", path.display()),
            Ok(0) => continue,
            Ok(_) => loop {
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
                    Err(err) => panic!("read inotify {}: {err}", path.display()),
                }
            },
        }
    }
}

pub(crate) fn wait_for_pid_gone(pid: u32, limit: Duration) -> bool {
    let stat_path = PathBuf::from(format!("/proc/{pid}/stat"));
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        match fs::read_to_string(&stat_path) {
            Err(_) => return true,
            Ok(text) => {
                if let Some((_, after)) = text.split_once(") ")
                    && matches!(after.as_bytes().first(), Some(b'Z' | b'X'))
                {
                    return true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
fn fake_godot_helper() {
    fake_godot::run_fake_godot_helper_if_requested();
}

#[test]
fn psiv_gate_lock_helper() {
    signal_helpers::run_gate_lock_helper_if_requested();
}

#[test]
fn detached_orphan_helper() {
    signal_helpers::run_detached_orphan_helper_if_requested();
}
