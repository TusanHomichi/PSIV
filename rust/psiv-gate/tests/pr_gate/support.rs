//! Shared scratch repository fixture and stand-in harness for `pr-gate` tests.

use nix::errno::Errno;
use nix::fcntl::{FcntlArg, OFlag, fcntl};
use nix::sys::epoll::{Epoll, EpollCreateFlags, EpollEvent, EpollFlags, EpollTimeout};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use psiv_gate::procfs::{PROC_ROOT, below};
use psiv_testkit::{TempDir, scratch_dir};
use rustix::fs::fstat;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

pub(super) const EXE: &str = env!("CARGO_BIN_EXE_psiv-gate");
pub(super) const STEP_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const MAIN_GATE_SPEC_PATH: &str = "synthetic/main-gate.json";
pub(super) const TRUSTED_MAIN_SPEC: &str = "{\"tag\":\"trusted-main-v1\",\"mode\":\"worktree\"}\n";
pub(super) const POISONED_CANDIDATE_SPEC: &str =
    "{\"tag\":\"poisoned-candidate\",\"mode\":\"worktree_fail\"}\n";
pub(super) const POISONED_INPUTS_SPEC: &str =
    "{\"tag\":\"poisoned-inputs\",\"mode\":\"inputs_fail\"}\n";

const IGNORED: &str = "/rust/target\n/build\n";

static SPEC_COUNTER: AtomicUsize = AtomicUsize::new(0);

pub(super) fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub(super) fn write_helper_shim(path: &Path, mode: &str, extra_env: &[(&str, &str)]) {
    let test_exe = env::current_exe().unwrap();
    let mut script = String::from("#!/bin/sh\n");
    script.push_str(&format!("export PR_GATE_HELPER_MODE={}\n", sh_quote(mode)));
    script.push_str("export PR_GATE_HELPER_SELF=\"$0\"\n");
    for (k, v) in extra_env {
        script.push_str(&format!("export {k}={}\n", sh_quote(v)));
    }
    script.push_str("i=0\nfor a in \"$@\"; do\n");
    script.push_str("  export \"PR_GATE_HELPER_ARG_$i=$a\"\n");
    script.push_str("  i=$((i + 1))\n");
    script.push_str("done\n");
    script.push_str("export PR_GATE_HELPER_ARGC=\"$i\"\n");
    script.push_str("export PR_GATE_HELPER_SAVED_STDOUT=3\n");
    script.push_str("exec 3>&1 1>/dev/null\n");
    script.push_str(&format!(
        "exec {} --exact helper --nocapture --quiet\n",
        sh_quote(&test_exe.to_string_lossy())
    ));
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

pub(super) fn which_in_path(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    for dir in env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub(super) fn git(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed in {}: {}",
        cwd.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

pub(super) fn alive(pid: i32) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .is_some_and(|state| state != "Z")
}

pub(super) fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "{} never appeared",
            path.display()
        );
        thread::sleep(Duration::from_millis(50));
    }
}

pub(super) fn read_until(
    stdout: &mut ChildStdout,
    needle: &str,
    timeout: Duration,
) -> Result<String, String> {
    let epoll = Epoll::new(EpollCreateFlags::EPOLL_CLOEXEC).map_err(|e| e.to_string())?;
    epoll
        .add(
            stdout.as_fd(),
            EpollEvent::new(
                EpollFlags::EPOLLIN | EpollFlags::EPOLLHUP | EpollFlags::EPOLLERR,
                0,
            ),
        )
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    let mut buf = [0u8; 256];
    let mut events = [EpollEvent::empty()];
    while !String::from_utf8_lossy(&seen).contains(needle) {
        let now = Instant::now();
        if now >= deadline {
            return Err(format!(
                "{needle:?} did not arrive in {}s; got {:?}",
                timeout.as_secs(),
                String::from_utf8_lossy(&seen)
            ));
        }
        let rem = deadline
            .saturating_duration_since(now)
            .min(Duration::from_secs(10));
        let epoll_timeout = EpollTimeout::try_from(rem).unwrap_or(EpollTimeout::ZERO);
        match epoll.wait(&mut events, epoll_timeout) {
            Ok(0) => continue,
            Err(Errno::EINTR) => continue,
            Err(err) => return Err(format!("epoll wait failed: {err}")),
            Ok(_) => {}
        }
        let n = stdout
            .read(&mut buf)
            .map_err(|err| format!("read stdout: {err}"))?;
        if n == 0 {
            return Err(format!(
                "{needle:?} never arrived before EOF; got {:?}",
                String::from_utf8_lossy(&seen)
            ));
        }
        seen.extend_from_slice(&buf[..n]);
    }
    Ok(String::from_utf8_lossy(&seen).into_owned())
}

fn set_nonblocking(fd: i32) {
    let flags = fcntl(fd, FcntlArg::F_GETFL).expect("get pipe flags");
    let mut oflags = OFlag::from_bits_truncate(flags);
    oflags.insert(OFlag::O_NONBLOCK);
    fcntl(fd, FcntlArg::F_SETFL(oflags)).expect("set O_NONBLOCK on pipe");
}

fn drain_nonblocking<R: Read>(stream: &mut Option<R>, out: &mut Vec<u8>, deadline: Instant) {
    let Some(reader) = stream.as_mut() else {
        return;
    };
    let mut buf = [0u8; 4096];
    for _ in 0..16 {
        if Instant::now() >= deadline {
            break;
        }
        match reader.read(&mut buf) {
            Ok(0) => {
                *stream = None;
                break;
            }
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                *stream = None;
                break;
            }
        }
    }
}

fn kill_pipe_holders(inodes: &[(u64, u64)]) {
    if inodes.is_empty() {
        return;
    }
    let self_pid = std::process::id();
    let Ok(entries) = fs::read_dir(PROC_ROOT) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        let Ok(fds) = fs::read_dir(entry.path().join("fd")) else {
            continue;
        };
        for fd_entry in fds.flatten() {
            let Ok(meta) = fs::metadata(fd_entry.path()) else {
                continue;
            };
            if inodes.contains(&(meta.dev(), meta.ino())) {
                let _ = kill(Pid::from_raw(pid as i32), Signal::SIGKILL);
                break;
            }
        }
    }
}

fn kill_tree_and_reap(child: &mut Child, pipe_inodes: &[(u64, u64)]) {
    if let Ok(tree) = below(child.id(), Path::new(PROC_ROOT)) {
        for (pid, info) in tree {
            if info.state != "Z" {
                let _ = kill(Pid::from_raw(pid as i32), Signal::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    kill_pipe_holders(pipe_inodes);
}

fn pipe_inodes_of(stdout: Option<&ChildStdout>, stderr: Option<&ChildStderr>) -> Vec<(u64, u64)> {
    let mut inodes = Vec::new();
    if let Some(s) = stdout
        && let Ok(st) = fstat(s)
    {
        inodes.push((st.st_dev, st.st_ino));
    }
    if let Some(s) = stderr
        && let Ok(st) = fstat(s)
    {
        inodes.push((st.st_dev, st.st_ino));
    }
    inodes
}

pub(super) fn wait_child_bounded(mut child: Child, timeout: Duration) -> (i32, String) {
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let epoll = Epoll::new(EpollCreateFlags::EPOLL_CLOEXEC).expect("create epoll");
    let pipe_inodes = pipe_inodes_of(stdout.as_ref(), stderr.as_ref());
    if let Some(ref s) = stdout {
        set_nonblocking(s.as_raw_fd());
        let _ = epoll.add(
            s.as_fd(),
            EpollEvent::new(
                EpollFlags::EPOLLIN | EpollFlags::EPOLLHUP | EpollFlags::EPOLLERR,
                1,
            ),
        );
    }
    if let Some(ref s) = stderr {
        set_nonblocking(s.as_raw_fd());
        let _ = epoll.add(
            s.as_fd(),
            EpollEvent::new(
                EpollFlags::EPOLLIN | EpollFlags::EPOLLHUP | EpollFlags::EPOLLERR,
                2,
            ),
        );
    }

    let deadline = Instant::now() + timeout;
    let mut out_bytes = Vec::new();
    let mut err_bytes = Vec::new();
    let mut status = None;
    let mut events = [EpollEvent::empty(); 2];

    loop {
        drain_nonblocking(&mut stdout, &mut out_bytes, deadline);
        drain_nonblocking(&mut stderr, &mut err_bytes, deadline);
        if status.is_none() {
            status = child.try_wait().expect("try_wait child");
        }
        if let Some(exit) = status
            && stdout.is_none()
            && stderr.is_none()
        {
            return (
                exit.code().unwrap_or(-1),
                format!(
                    "{}{}",
                    String::from_utf8_lossy(&out_bytes),
                    String::from_utf8_lossy(&err_bytes)
                ),
            );
        }
        let now = Instant::now();
        if now >= deadline {
            let reason = if status.is_none() {
                "child did not exit"
            } else {
                "child exited but a surviving descendant kept stdout/stderr open"
            };
            kill_tree_and_reap(&mut child, &pipe_inodes);
            drop(stdout);
            drop(stderr);
            panic!(
                "{reason} within {}s\nstdout:\n{}\nstderr:\n{}",
                timeout.as_secs(),
                String::from_utf8_lossy(&out_bytes),
                String::from_utf8_lossy(&err_bytes)
            );
        }
        let rem = deadline
            .saturating_duration_since(now)
            .min(Duration::from_millis(20));
        if stdout.is_some() || stderr.is_some() {
            let epoll_timeout = EpollTimeout::try_from(rem).unwrap_or(EpollTimeout::ZERO);
            match epoll.wait(&mut events, epoll_timeout) {
                Ok(_) | Err(Errno::EINTR) => {}
                Err(err) => panic!("epoll wait failed: {err}"),
            }
        } else {
            thread::sleep(rem);
        }
    }
}

#[derive(Default)]
pub(super) struct RunOpts<'a> {
    pub(super) commit: Option<&'a str>,
    pub(super) directory: Option<&'a Path>,
    pub(super) env: &'a [(&'a str, &'a str)],
    pub(super) summary: Option<&'a Path>,
    pub(super) cwd: Option<&'a Path>,
}

pub(super) struct ScratchRepo {
    _tmp_guard: TempDir,
    pub(super) tmp: PathBuf,
    pub(super) repo: PathBuf,
    pub(super) main_sha: String,
    pub(super) head: String,
    pub(super) gate_dir: PathBuf,
    pub(super) fake_gate_sh: PathBuf,
    pub(super) summary_file: PathBuf,
    pub(super) bin: PathBuf,
    pub(super) systemd_log: PathBuf,
    pub(super) archive_log: PathBuf,
    pub(super) cargo_log: PathBuf,
    pub(super) worktree_log: PathBuf,
    pub(super) isolated_tmp: PathBuf,
    pub(super) real_git: PathBuf,
}

impl ScratchRepo {
    pub(super) fn new(prefix: &str) -> Self {
        let guard = scratch_dir(prefix);
        let tmp = fs::canonicalize(&guard).unwrap();
        let repo = tmp.join("repo");
        fs::create_dir_all(repo.join("synthetic")).unwrap();
        let real_git = which_in_path("git").expect("git in PATH");

        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "maintenance.auto", "false"]);
        git(&repo, &["config", "user.email", "test@example.invalid"]);
        git(&repo, &["config", "user.name", "test"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        fs::write(repo.join(".gitignore"), IGNORED).unwrap();
        fs::write(repo.join(MAIN_GATE_SPEC_PATH), TRUSTED_MAIN_SPEC).unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "main"]);
        let main_sha = git(&repo, &["rev-parse", "HEAD"]);
        git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);

        fs::write(repo.join(MAIN_GATE_SPEC_PATH), POISONED_CANDIDATE_SPEC).unwrap();
        fs::write(repo.join("change.txt"), "the pull request\n").unwrap();
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "head"]);
        let head = git(&repo, &["rev-parse", "HEAD"]);
        fs::create_dir(repo.join("build")).unwrap();

        let gate_dir = tmp.join("gate");
        let fake_gate_sh = tmp.join("fake-gate");
        write_helper_shim(&fake_gate_sh, "fake-gate", &[]);
        let summary_file = tmp.join("summary.md");
        let bin = tmp.join("bin");
        fs::create_dir(&bin).unwrap();
        for name in ["systemd-run", "systemctl", "git", "cargo"] {
            write_helper_shim(&bin.join(name), name, &[]);
        }
        let isolated_tmp = tmp.join("tmp");
        fs::create_dir(&isolated_tmp).unwrap();

        Self {
            _tmp_guard: guard,
            systemd_log: tmp.join("systemd.log"),
            archive_log: tmp.join("archive.log"),
            cargo_log: tmp.join("cargo.log"),
            worktree_log: tmp.join("worktree.log"),
            tmp,
            repo,
            main_sha,
            head,
            gate_dir,
            fake_gate_sh,
            summary_file,
            bin,
            isolated_tmp,
            real_git,
        }
    }

    pub(super) fn advance_main(&self, name: &str, text: &str) -> String {
        let main = git(&self.repo, &["rev-parse", "origin/main"]);
        let index_file = self.tmp.join("main-index");
        let mut hash_cmd = Command::new(&self.real_git);
        hash_cmd
            .args(["hash-object", "-w", "--stdin"])
            .current_dir(&self.repo)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = hash_cmd.spawn().unwrap();
        std::io::Write::write_all(child.stdin.as_mut().unwrap(), text.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        let blob = String::from_utf8_lossy(&out.stdout).trim().to_owned();

        let run_idx = |args: &[&str]| -> String {
            let out = Command::new(&self.real_git)
                .args(args)
                .current_dir(&self.repo)
                .env("GIT_INDEX_FILE", &index_file)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        };
        run_idx(&["read-tree", &main]);
        run_idx(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{blob},{name}"),
        ]);
        let tree = run_idx(&["write-tree"]);
        let moved = git(
            &self.repo,
            &["commit-tree", &tree, "-p", &main, "-m", "main moves on"],
        );
        git(
            &self.repo,
            &["update-ref", "refs/remotes/origin/main", &moved],
        );
        moved
    }

    pub(super) fn gate(&self, spec: Value) -> Vec<String> {
        let idx = SPEC_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = self.tmp.join(format!("spec-{idx}.json"));
        fs::write(&path, spec.to_string()).unwrap();
        vec![
            self.fake_gate_sh.to_string_lossy().into_owned(),
            path.to_string_lossy().into_owned(),
        ]
    }

    pub(super) fn base_env(&self, extra: &[(&str, &str)]) -> BTreeMap<OsString, OsString> {
        let mut map: BTreeMap<OsString, OsString> = env::vars_os().collect();
        let old_path = env::var_os("PATH").unwrap_or_default();
        let path =
            env::join_paths(std::iter::once(self.bin.clone()).chain(env::split_paths(&old_path)))
                .unwrap();
        map.insert(OsString::from("PATH"), path);
        map.insert(
            OsString::from("TMPDIR"),
            self.isolated_tmp.as_os_str().to_owned(),
        );
        map.insert(
            OsString::from("FAKE_REAL_GIT"),
            self.real_git.as_os_str().to_owned(),
        );
        map.insert(
            OsString::from("FAKE_SYSTEMD_LOG"),
            self.systemd_log.as_os_str().to_owned(),
        );
        map.insert(
            OsString::from("FAKE_ARCHIVE_LOG"),
            self.archive_log.as_os_str().to_owned(),
        );
        map.insert(
            OsString::from("FAKE_CARGO_LOG"),
            self.cargo_log.as_os_str().to_owned(),
        );
        map.insert(
            OsString::from("FAKE_WORKTREE_LOG"),
            self.worktree_log.as_os_str().to_owned(),
        );
        for &(k, v) in extra {
            map.insert(OsString::from(k), OsString::from(v));
        }
        map
    }

    pub(super) fn start(&self, gate: &[String], opts: RunOpts<'_>) -> Child {
        let dir = opts.directory.unwrap_or(&self.gate_dir);
        let commit = opts.commit.unwrap_or(&self.head);
        let summary = opts.summary.unwrap_or(&self.summary_file);
        let cwd = opts.cwd.unwrap_or(&self.repo);
        let mut cmd = Command::new(EXE);
        cmd.arg("pr-gate")
            .arg(dir)
            .arg(commit)
            .arg("--summary")
            .arg(summary)
            .arg("--")
            .args(gate)
            .current_dir(cwd)
            .env_clear()
            .envs(self.base_env(opts.env))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd.spawn().expect("spawn psiv-gate pr-gate")
    }

    pub(super) fn start_at_lock(&self, gate: &[String], opts: RunOpts<'_>) -> (Child, String) {
        let mut child = self.start(gate, opts);
        let pipe_inodes = pipe_inodes_of(child.stdout.as_ref(), child.stderr.as_ref());
        let printed = {
            let stdout = child.stdout.as_mut().expect("piped stdout");
            read_until(stdout, "pr gate: waiting for ", STEP_TIMEOUT)
        };
        let printed = match printed {
            Ok(text) => text,
            Err(err) => {
                kill_tree_and_reap(&mut child, &pipe_inodes);
                panic!("{err}");
            }
        };
        thread::sleep(Duration::from_millis(500));
        if child.try_wait().unwrap().is_some() {
            kill_tree_and_reap(&mut child, &pipe_inodes);
            panic!("pr-gate got past lock early: {printed}");
        }
        (child, printed)
    }

    pub(super) fn run_pr_gate(
        &self,
        gate: &[String],
        opts: RunOpts<'_>,
    ) -> (i32, Option<String>, String) {
        let summary_path = opts.summary.unwrap_or(&self.summary_file).to_path_buf();
        let child = self.start(gate, opts);
        let (code, combined) = wait_child_bounded(child, STEP_TIMEOUT);
        let said = fs::read_to_string(&summary_path).ok();
        (code, said, combined)
    }

    pub(super) fn ran(&self) -> Option<Value> {
        let text = fs::read_to_string(self.repo.join("build/ran.json")).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub(super) fn cargo_calls(&self) -> Vec<Value> {
        read_jsonl(&self.cargo_log)
    }

    pub(super) fn main_gate_calls(&self) -> Vec<Value> {
        read_jsonl(&self.worktree_log)
    }

    pub(super) fn worktree_calls(&self) -> Vec<Value> {
        self.main_gate_calls()
            .into_iter()
            .filter(|v| v["argv"][0] == json!("worktree"))
            .collect()
    }

    pub(super) fn local_inputs_calls(&self) -> Vec<Value> {
        self.main_gate_calls()
            .into_iter()
            .filter(|v| v["argv"][0] == json!("local-inputs"))
            .collect()
    }
}

fn read_jsonl(path: &Path) -> Vec<Value> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}
