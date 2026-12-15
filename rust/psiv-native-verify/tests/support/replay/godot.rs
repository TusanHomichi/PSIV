//! Synthetic Godot launch and process lifetime shared by the replay helpers.

use std::fs;
use std::io::{self, BufRead, BufReader};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use super::readiness::{signal_ready_fifo, wait_for_file_ready};
use super::{LAUNCH_TIMEOUT, TEST_GODOT_VERSION};
use crate::signal_helpers::write_executable;

pub(crate) fn sh_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

pub(crate) fn write_fake_godot_stub(
    path: &Path,
    version_suffix: &str,
    preamble: &str,
    helper_env: &str,
    args_env: &str,
) -> PathBuf {
    let self_exe = std::env::current_exe().expect("current test executable");
    let self_exe_q = sh_single_quote(&self_exe.to_string_lossy());
    let version_line = format!("{TEST_GODOT_VERSION}.stable.official.{version_suffix}");
    let version_q = sh_single_quote(&version_line);
    let script = format!(
        "#!/bin/sh\n\
         set -eu\n\
         if [ \"$#\" -eq 1 ] && [ \"$1\" = '--version' ]; then\n\
           printf '%s\\n' {version_q}\n\
           exit 0\n\
         fi\n\
         {preamble}\n\
         sep=\"$(printf '\\037')\"\n\
         joined=\"$0\"\n\
         for arg in \"$@\"; do\n\
           joined=\"${{joined}}${{sep}}${{arg}}\"\n\
         done\n\
         if [ \"${{FAKE_STUBBORN:-0}}\" = '1' ]; then\n\
           trap '' TERM INT HUP\n\
         fi\n\
         export {helper_env}='1'\n\
         export {args_env}=\"$joined\"\n\
         exec {self_exe_q} --exact fake_godot_helper --nocapture >/dev/null\n"
    );
    write_executable(path, &script);
    path.to_path_buf()
}

/// Keep the staged shell mapped at the expected library path and inode until
/// the helper closes stdin or dies, including when it receives SIGKILL.
pub(crate) struct MappedLibraryHolder {
    child: Option<Child>,
    keepalive: Option<ChildStdin>,
    maps_watch: OwnedFd,
}

impl MappedLibraryHolder {
    fn spawn(target: &Path) -> Self {
        use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
        use std::os::unix::process::CommandExt;

        let mut cmd = Command::new(target);
        // Nix supplies /bin/sh as BusyBox. Select the shell applet while
        // keeping the actual mapped filename under the private run root.
        cmd.arg0("sh");
        cmd.args(["-c", "printf 'mapped\\n'; IFS= read -r _ || true"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = spawn_retrying_etxtbsy(&mut cmd)
            .unwrap_or_else(|err| panic!("spawn synthetic extension {}: {err}", target.display()));
        let maps_watch = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)
            .expect("watch synthetic process maps");
        inotify::add_watch(
            &maps_watch,
            format!("/proc/{}/maps", child.id()),
            WatchFlags::CLOSE_NOWRITE,
        )
        .expect("watch the mapped library holder before announcing readiness");
        let keepalive = child.stdin.take().expect("piped holder stdin");
        let stdout = child.stdout.take().expect("piped holder stdout");
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .unwrap_or_else(|err| panic!("read holder readiness from {}: {err}", target.display()));
        assert_eq!(
            line,
            "mapped\n",
            "synthetic extension {} exited before signaling mapped readiness",
            target.display()
        );
        Self {
            child: Some(child),
            keepalive: Some(keepalive),
            maps_watch,
        }
    }

    fn pid(&self) -> u32 {
        self.child.as_ref().expect("active holder child").id()
    }

    /// Keep a short replay visible until the verifier has read /proc/maps.
    /// A fast verifier may already have sampled it before we armed the watch.
    /// In that case bound this wait and let its actual mapping decide the test.
    pub(crate) fn finish(self) {
        use rustix::event::{PollFd, PollFlags, Timespec, poll};

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut fds = [PollFd::new(&self.maps_watch, PollFlags::IN)];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let timeout = Timespec::try_from(remaining).unwrap();
            match poll(&mut fds, Some(&timeout)) {
                Err(rustix::io::Errno::INTR) if !remaining.is_zero() => continue,
                other => {
                    other.expect("wait for a process map read");
                    break;
                }
            }
        }
    }

    fn close(&mut self) {
        drop(self.keepalive.take());
        if let Some(mut child) = self.child.take() {
            let _ = child.wait();
        }
    }
}

impl Drop for MappedLibraryHolder {
    fn drop(&mut self) {
        self.close();
    }
}

fn spawn_retrying_etxtbsy(cmd: &mut Command) -> io::Result<Child> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(error)
                if error.kind() == io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error),
        }
    }
}

pub(crate) fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

pub(crate) fn flag_value<'a>(argv: &'a [String], flag: &str) -> Option<&'a str> {
    argv.get(1..)
        .unwrap_or_default()
        .windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].as_str())
}

pub(crate) fn write_atomic(path: &Path, text: &str) {
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp_path = PathBuf::from(tmp);
    fs::write(&tmp_path, text).expect("write atomic temp file");
    fs::rename(&tmp_path, path).expect("rename atomic temp file");
}

fn resolve_map_target(argv: &[String]) -> Option<PathBuf> {
    let mode = std::env::var("FAKE_MAP_MODE").unwrap_or_else(|_| "run_root".to_owned());
    match mode.as_str() {
        "run_root" => {
            let project = flag_value(argv, "--path")?;
            let root = Path::new(project).parent()?;
            Some(root.join("rust/target/debug/libpsiv_godot.so"))
        }
        "checkout" => {
            let lib = std::env::var_os("FAKE_CHECKOUT_LIB")
                .expect("FAKE_CHECKOUT_LIB required when FAKE_MAP_MODE=checkout");
            Some(PathBuf::from(lib))
        }
        "none" => None,
        other => panic!("unknown FAKE_MAP_MODE: {other}"),
    }
}

pub(crate) fn map_library(argv: &[String]) -> Option<MappedLibraryHolder> {
    let holder = resolve_map_target(argv).map(|target| MappedLibraryHolder::spawn(&target));
    if let Some(holder_pid_file) = non_empty_env("FAKE_HOLDER_PID_FILE")
        && let Some(active) = holder.as_ref()
    {
        write_atomic(Path::new(&holder_pid_file), &format!("{}\n", active.pid()));
    }

    holder
}

pub(crate) fn spawn_orphan_if_requested() {
    if let Some(orphan_cmd) = non_empty_env("FAKE_ORPHAN_CMD") {
        let status = Command::new("/bin/sh")
            .args(["-c", &orphan_cmd])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("spawn detached orphan");
        assert!(status.success(), "orphan spawn failed: {status}");
        if let Some(pid_file) = non_empty_env("FAKE_ORPHAN_PID_FILE") {
            let path = PathBuf::from(pid_file);
            assert!(
                wait_for_file_ready(&path, LAUNCH_TIMEOUT),
                "detached orphan pid file never appeared: {}",
                path.display()
            );
        }
    }
}

pub(crate) fn signal_godot_ready() {
    let self_pid_line = format!("{}\n", std::process::id());
    if let Some(ready_file) = non_empty_env("FAKE_READY_FILE") {
        write_atomic(Path::new(&ready_file), &self_pid_line);
    }
    if let Some(ready_fifo) = non_empty_env("FAKE_READY_FIFO") {
        signal_ready_fifo(Path::new(&ready_fifo), &self_pid_line);
    }
}
