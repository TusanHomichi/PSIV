//! Self-spawned Rust subprocess helper modes (no Python or shell required).

use crate::harness::{
    CommandOutput, GATE_BIN, HEAVY_LOCK_ENV, HELD_CLASS_ENV, HELD_ENV, HELD_SLOTS_ENV, TIMEOUT,
    clean_command, run_output_timeout,
};
use crate::probes::probe_lock_state;
use nix::fcntl::{FcntlArg, FdFlag, fcntl};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

pub const HELPER_MODE_ENV: &str = "PSIV_LOCK_CLI_HELPER";
const HELPER_INNER_MODE_ENV: &str = "PSIV_LOCK_CLI_HELPER_INNER";
pub const HELPER_PATH_ENV: &str = "PSIV_LOCK_CLI_HELPER_PATH";
pub const HELPER_ARG_ENV: &str = "PSIV_LOCK_CLI_HELPER_ARG";
pub const HELPER_EXTRA_ENV: &str = "PSIV_LOCK_CLI_HELPER_EXTRA";
const HELPER_CODE_ENV: &str = "PSIV_LOCK_CLI_HELPER_CODE";
const HELPER_PARENT_LOCK_ENV: &str = "PSIV_LOCK_CLI_PARENT_LOCK";
const HELPER_PARENT_FLOCK_ENV: &str = "PSIV_LOCK_CLI_PARENT_FLOCK";
const HELPER_PARENT_STYLE_ENV: &str = "PSIV_LOCK_CLI_PARENT_STYLE";
const HELPER_PARENT_PID_FILE_ENV: &str = "PSIV_LOCK_CLI_PARENT_PID_FILE";
const HELPER_CMD_ENV: &str = "PSIV_LOCK_CLI_HELPER_CMD";
const HELPER_ARGS_ENV: &str = "PSIV_LOCK_CLI_HELPER_ARGS";
const HELPER_SET_KEY_ENV: &str = "PSIV_LOCK_CLI_HELPER_SET_KEY";
const HELPER_SET_VAL_ENV: &str = "PSIV_LOCK_CLI_HELPER_SET_VAL";
const ARG_SEP_STR: &str = "\x1f";
const ARG_SEP_CHAR: char = '\x1f';
pub const READY_LINE: &str = "HELD_READY";

/// Command-line tokens to invoke this integration test binary's helper test.
pub fn self_helper_argv() -> Vec<OsString> {
    vec![
        env::current_exe()
            .expect("current test executable")
            .into_os_string(),
        OsString::from("--exact"),
        OsString::from("helper_process"),
        OsString::from("--nocapture"),
    ]
}

pub fn self_helper_command() -> Command {
    let argv = self_helper_argv();
    let mut cmd = clean_command(&argv[0]);
    cmd.args(&argv[1..]);
    cmd
}

/// Spawn a raw-flock parent process that holds `lock` without exporting
/// `PSIV_HEAVY_LOCK_HELD` and runs `psiv-gate lock <args>`.
///
/// When `inherit_fd` is `false`, `FD_CLOEXEC` remains set and the parent spawns
/// `psiv-gate` as a child (exercising ancestor detection). When `inherit_fd` is
/// `true`, `FD_CLOEXEC` is cleared and the helper `exec`s `psiv-gate` directly
/// (exercising self-inherited descriptor detection).
pub fn run_under_raw_flock_parent(
    lock: &Path,
    exclusive: bool,
    inherit_fd: bool,
    lock_args: &[String],
    pid_file: &Path,
    inner_env: &[(&str, String)],
) -> CommandOutput {
    let mut cmd = self_helper_command();
    cmd.env(HELPER_MODE_ENV, "raw_flock_parent")
        .env(HELPER_PARENT_LOCK_ENV, lock)
        .env(
            HELPER_PARENT_FLOCK_ENV,
            if exclusive { "exclusive" } else { "shared" },
        )
        .env(
            HELPER_PARENT_STYLE_ENV,
            if inherit_fd { "inherit" } else { "child" },
        )
        .env(HELPER_PARENT_PID_FILE_ENV, pid_file)
        .env(HELPER_ARGS_ENV, lock_args.join(ARG_SEP_STR))
        .env(HEAVY_LOCK_ENV, lock);
    for (key, val) in inner_env {
        cmd.env(key, val);
    }
    run_output_timeout(cmd, TIMEOUT)
}

/// Build an argument vector and environment invoking `helper_process` to exec
/// `program` with `args`, one overridden environment variable (`key=val`), and
/// optional inner-helper environment entries.
pub fn exec_with_env_helper(
    key: &str,
    val: &str,
    program: &str,
    args: &[String],
    inner_env: &[(&'static str, String)],
) -> (Vec<OsString>, Vec<(&'static str, String)>) {
    let argv = self_helper_argv();
    let mut envs = vec![
        (HELPER_MODE_ENV, "exec_with_env".to_owned()),
        (HELPER_SET_KEY_ENV, key.to_owned()),
        (HELPER_SET_VAL_ENV, val.to_owned()),
        (HELPER_CMD_ENV, program.to_owned()),
        (HELPER_ARGS_ENV, args.join(ARG_SEP_STR)),
    ];
    for (k, v) in inner_env {
        if *k == HELPER_MODE_ENV {
            envs.push((HELPER_INNER_MODE_ENV, v.clone()));
        } else {
            envs.push((*k, v.clone()));
        }
    }
    (argv, envs)
}

pub fn append_order_inner_envs(order: &Path, name: &str) -> Vec<(&'static str, String)> {
    vec![
        (HELPER_INNER_MODE_ENV, "append_order".to_owned()),
        (HELPER_PATH_ENV, order.to_string_lossy().into_owned()),
        (HELPER_ARG_ENV, name.to_owned()),
    ]
}

/// Helper mode for probing exported markers, lock state, and stream routing.
pub fn probe_env_helper_envs(
    stdout_tag: &str,
    stderr_tag: &str,
    exit_code: i32,
) -> Vec<(&'static str, String)> {
    vec![
        (HELPER_MODE_ENV, "probe_env".to_owned()),
        (HELPER_ARG_ENV, stdout_tag.to_owned()),
        (HELPER_EXTRA_ENV, stderr_tag.to_owned()),
        (HELPER_CODE_ENV, exit_code.to_string()),
    ]
}

/// Helper mode for verifying `PROJ_WAIT_DIR` is empty while the child runs.
pub fn assert_wait_dir_empty_envs(wait_dir: &Path) -> Vec<(&'static str, String)> {
    vec![
        (HELPER_MODE_ENV, "assert_wait_dir_empty".to_owned()),
        (HELPER_PATH_ENV, wait_dir.to_string_lossy().into_owned()),
    ]
}

/// Helper mode for verifying exact stream separation and exit code.
pub fn streams_and_exit_envs(
    stdout_line: &str,
    stderr_line: &str,
    exit_code: i32,
) -> Vec<(&'static str, String)> {
    vec![
        (HELPER_MODE_ENV, "streams_and_exit".to_owned()),
        (HELPER_ARG_ENV, stdout_line.to_owned()),
        (HELPER_EXTRA_ENV, stderr_line.to_owned()),
        (HELPER_CODE_ENV, exit_code.to_string()),
    ]
}

pub fn self_sigterm_envs() -> Vec<(&'static str, String)> {
    vec![(HELPER_MODE_ENV, "self_sigterm".to_owned())]
}

fn flush_and_exit(code: i32) -> ! {
    let _ = io::stdout().flush();
    let _ = io::stderr().flush();
    std::process::exit(code);
}

fn open_rw_create(path: &Path) -> File {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .unwrap_or_else(|err| panic!("open {}: {err}", path.display()))
}

pub fn run_helper_if_requested() {
    let Some(mode) = env::var_os(HELPER_MODE_ENV) else {
        return;
    };
    match mode.to_string_lossy().as_ref() {
        "hold_until_stdin" => {
            println!("{READY_LINE}");
            let _ = io::stdout().flush();
            let mut buf = Vec::new();
            let _ = io::stdin().read_to_end(&mut buf);
            flush_and_exit(0);
        }
        "append_order" => {
            let path = PathBuf::from(env::var_os(HELPER_PATH_ENV).expect("order path"));
            let name = env::var(HELPER_ARG_ENV).expect("entry name");
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .expect("open order file");
            writeln!(file, "{name}").expect("append order entry");
            file.flush().expect("flush order file");
            flush_and_exit(0);
        }
        "streams_and_exit" => {
            let out = env::var(HELPER_ARG_ENV).expect("stdout line");
            let err = env::var(HELPER_EXTRA_ENV).expect("stderr line");
            let code: i32 = env::var(HELPER_CODE_ENV)
                .expect("exit code")
                .parse()
                .expect("parse exit code");
            println!("{out}");
            eprintln!("{err}");
            flush_and_exit(code);
        }
        "probe_env" => {
            let out_tag = env::var(HELPER_ARG_ENV).unwrap_or_default();
            let err_tag = env::var(HELPER_EXTRA_ENV).unwrap_or_default();
            let code: i32 = env::var(HELPER_CODE_ENV)
                .unwrap_or_else(|_| "0".to_owned())
                .parse()
                .expect("parse exit code");
            let held = env::var(HELD_ENV).unwrap_or_default();
            let class = env::var(HELD_CLASS_ENV).unwrap_or_default();
            let slots = env::var(HELD_SLOTS_ENV).unwrap_or_default();
            let state = if held.is_empty() {
                "absent".to_owned()
            } else {
                format!("{:?}", probe_lock_state(Path::new(&held)))
            };
            println!("PROBE_HELD={held}");
            println!("PROBE_CLASS={class}");
            println!("PROBE_SLOTS={slots}");
            println!("PROBE_LOCK_STATE={state}");
            if !out_tag.is_empty() {
                println!("{out_tag}");
            }
            if !err_tag.is_empty() {
                eprintln!("{err_tag}");
            }
            flush_and_exit(code);
        }
        "assert_wait_dir_empty" => {
            let dir = PathBuf::from(env::var_os(HELPER_PATH_ENV).expect("wait dir"));
            let count = fs::read_dir(&dir)
                .expect("read wait dir")
                .filter_map(Result::ok)
                .count();
            if count != 0 {
                eprintln!(
                    "wait dir {} was not empty during run: {count} entries",
                    dir.display()
                );
                flush_and_exit(91);
            }
            flush_and_exit(0);
        }
        "self_sigterm" => {
            let _ = io::stdout().flush();
            let _ = io::stderr().flush();
            let _ = kill(Pid::from_raw(std::process::id() as i32), Signal::SIGTERM);
            thread::sleep(Duration::from_secs(5));
            flush_and_exit(99);
        }
        "raw_flock_hold" => {
            let path = PathBuf::from(env::var_os(HELPER_PATH_ENV).expect("lock path"));
            let mode = env::var(HELPER_ARG_ENV).expect("flock mode");
            let mut file = open_rw_create(&path);
            if mode == "exclusive" {
                file.lock().expect("lock exclusive");
            } else {
                file.lock_shared().expect("lock shared");
            }
            if let Ok(body) = env::var(HELPER_EXTRA_ENV) {
                file.set_len(0).expect("truncate locked file");
                file.write_all(body.as_bytes())
                    .expect("write locked content");
                file.flush().expect("flush locked content");
            }
            println!("{READY_LINE}");
            let _ = io::stdout().flush();
            let mut buf = Vec::new();
            let _ = io::stdin().read_to_end(&mut buf);
            drop(file);
            flush_and_exit(0);
        }
        "raw_queue_entry" => {
            let dir = PathBuf::from(env::var_os(HELPER_PATH_ENV).expect("queue dir"));
            let prefix = env::var(HELPER_ARG_ENV).expect("rank-seq prefix");
            let class = env::var(HELPER_EXTRA_ENV).expect("class");
            let path = dir.join(format!("{prefix}-{}-{class}", std::process::id()));
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap_or_else(|err| panic!("create {}: {err}", path.display()));
            file.lock().expect("lock queue entry");
            println!("{READY_LINE}");
            let _ = io::stdout().flush();
            let mut buf = Vec::new();
            let _ = io::stdin().read_to_end(&mut buf);
            let _ = fs::remove_file(&path);
            drop(file);
            flush_and_exit(0);
        }
        "raw_flock_parent" => {
            let lock = PathBuf::from(env::var_os(HELPER_PARENT_LOCK_ENV).expect("lock path"));
            let mode = env::var(HELPER_PARENT_FLOCK_ENV).expect("flock mode");
            let style = env::var(HELPER_PARENT_STYLE_ENV).expect("parent style");
            let pid_file =
                PathBuf::from(env::var_os(HELPER_PARENT_PID_FILE_ENV).expect("pid file"));
            let raw_args = env::var(HELPER_ARGS_ENV).expect("lock args");
            let args: Vec<&str> = if raw_args.is_empty() {
                Vec::new()
            } else {
                raw_args.split(ARG_SEP_CHAR).collect()
            };
            let file = open_rw_create(&lock);
            if mode == "exclusive" {
                file.lock().expect("parent lock exclusive");
            } else {
                file.lock_shared().expect("parent lock shared");
            }
            fs::write(&pid_file, format!("{}\n", std::process::id())).expect("write parent pid");
            let mut cmd = Command::new(GATE_BIN);
            cmd.arg("lock")
                .args(&args)
                .env_remove(HELPER_INNER_MODE_ENV)
                .env_remove(HELPER_PARENT_LOCK_ENV)
                .env_remove(HELPER_PARENT_FLOCK_ENV)
                .env_remove(HELPER_PARENT_STYLE_ENV)
                .env_remove(HELPER_PARENT_PID_FILE_ENV)
                .env_remove(HELPER_ARGS_ENV)
                .env_remove(HELD_ENV)
                .env_remove(HELD_CLASS_ENV)
                .env_remove(HELD_SLOTS_ENV);
            if let Ok(inner) = env::var(HELPER_INNER_MODE_ENV) {
                cmd.env(HELPER_MODE_ENV, inner);
            } else {
                cmd.env_remove(HELPER_MODE_ENV);
            }
            if style == "inherit" {
                fcntl(file.as_raw_fd(), FcntlArg::F_SETFD(FdFlag::empty()))
                    .expect("clear FD_CLOEXEC");
                let err = cmd.exec();
                panic!("exec psiv-gate failed: {err}");
            }
            let status = cmd.status().expect("spawn psiv-gate under raw parent");
            drop(file);
            flush_and_exit(status.code().unwrap_or(1));
        }
        "exec_with_env" => {
            let key = env::var(HELPER_SET_KEY_ENV).expect("env key");
            let val = env::var(HELPER_SET_VAL_ENV).expect("env val");
            let program = env::var(HELPER_CMD_ENV).expect("program");
            let raw_args = env::var(HELPER_ARGS_ENV).expect("args");
            let args: Vec<&str> = if raw_args.is_empty() {
                Vec::new()
            } else {
                raw_args.split(ARG_SEP_CHAR).collect()
            };
            let mut cmd = Command::new(program);
            cmd.args(&args)
                .env_remove(HELPER_INNER_MODE_ENV)
                .env_remove(HELPER_SET_KEY_ENV)
                .env_remove(HELPER_SET_VAL_ENV)
                .env_remove(HELPER_CMD_ENV)
                .env_remove(HELPER_ARGS_ENV)
                .env(key, val);
            if let Ok(inner) = env::var(HELPER_INNER_MODE_ENV) {
                cmd.env(HELPER_MODE_ENV, inner);
            } else {
                cmd.env_remove(HELPER_MODE_ENV);
            }
            let err = cmd.exec();
            panic!("exec_with_env failed: {err}");
        }
        name @ ("stop_child" | "stop_grandchild" | "stop_detach" | "stop_orphan") => {
            super::cancellation::helper(name);
        }
        other => panic!("unknown lock_cli helper mode: {other}"),
    }
}
