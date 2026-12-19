//! Pure-Rust synthetic `psiv-campaign` fixture backed by the integration-test
//! binary itself (`#887`).

use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use psiv_native_verify::route::fnv1a64;

use crate::replay::readiness::{signal_ready_fifo, wait_for_file_ready};
use crate::signal_helpers::sh_single_quote;
use crate::{LAUNCH_TIMEOUT, write_executable};

const FAKE_CAMPAIGN_ACTIVE_ENV: &str = "PSIV_ROUTE_TEST_FAKE_CAMPAIGN";
const FAKE_CAMPAIGN_ARGS_ENV: &str = "PSIV_ROUTE_TEST_FAKE_CAMPAIGN_ARGS";

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|v| !v.is_empty())
}

fn write_atomic(path: &Path, body: &str) {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, body).expect("write temp file");
    fs::rename(&tmp, path).expect("rename temp file");
}

pub(crate) fn setup_fake_campaign(dir: &Path) -> PathBuf {
    let bin = dir.join("bin/fake-psiv-campaign");
    let self_exe = std::env::current_exe().expect("current test executable");
    let self_exe_q = sh_single_quote(&self_exe.to_string_lossy());
    let script = format!(
        "#!/bin/sh\n\
         set -eu\n\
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
         if [ \"${{FAKE_CAMPAIGN_STUBBORN:-0}}\" = '1' ]; then\n\
           trap '' TERM INT HUP\n\
         fi\n\
         export {FAKE_CAMPAIGN_ACTIVE_ENV}='1'\n\
         export {FAKE_CAMPAIGN_ARGS_ENV}=\"$joined\"\n\
         exec {self_exe_q} --exact fake_campaign_helper --nocapture >/dev/null\n"
    );
    write_executable(&bin, &script);
    bin
}

fn decode_joined_args(env_key: &str) -> Vec<String> {
    let Some(raw) = std::env::var_os(env_key) else {
        return Vec::new();
    };
    if raw.is_empty() {
        return Vec::new();
    }
    raw.as_bytes()
        .split(|&b| b == 0x1f)
        .map(|slice| String::from_utf8_lossy(slice).into_owned())
        .collect()
}

pub(crate) fn run_fake_campaign_helper_if_requested() {
    if std::env::var_os(FAKE_CAMPAIGN_ACTIVE_ENV).is_none() {
        return;
    }
    let args = decode_joined_args(FAKE_CAMPAIGN_ARGS_ENV);
    if let Some(log_path) = non_empty_env("FAKE_CAMPAIGN_LOG") {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
            .expect("open campaign log");
        let _ = writeln!(f, "{}", args.join(" "));
    }

    if let Some(orphan_cmd) = non_empty_env("FAKE_CAMPAIGN_ORPHAN_CMD") {
        let status = Command::new("/bin/sh")
            .args(["-c", &orphan_cmd])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("spawn campaign orphan");
        assert!(status.success(), "campaign orphan spawn failed: {status}");
        if let Some(pid_file) = non_empty_env("FAKE_CAMPAIGN_ORPHAN_PID_FILE") {
            let path = PathBuf::from(pid_file);
            assert!(
                wait_for_file_ready(&path, LAUNCH_TIMEOUT),
                "campaign orphan pid file never appeared: {}",
                path.display()
            );
        }
    }

    let self_pid_line = format!("{}\n", std::process::id());
    if let Some(ready_fifo) = non_empty_env("FAKE_CAMPAIGN_READY_FIFO") {
        signal_ready_fifo(Path::new(&ready_fifo), &self_pid_line);
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }
    if let Some(ready) = non_empty_env("FAKE_CAMPAIGN_HOLD_READY") {
        write_atomic(Path::new(&ready), &self_pid_line);
        loop {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    let exit_code: i32 = std::env::var("FAKE_CAMPAIGN_EXIT_CODE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if exit_code != 0 {
        if let Ok(err) = std::env::var("FAKE_CAMPAIGN_STDERR") {
            eprintln!("{err}");
        }
        std::process::exit(exit_code);
    }

    assert_eq!(args.len(), 4, "expected save-probe-tape <save> <tape> 0");
    assert_eq!(args[0], "save-probe-tape");
    assert_eq!(args[3], "0");
    let save_bytes = fs::read(&args[1]).expect("read save for probe tape");
    let fnv = fnv1a64(&save_bytes);
    let tape_text = format!("psiv-tape 1\nstart save {fnv:016x}\nframes 0\npads\n");
    fs::write(&args[2], tape_text).expect("write probe.tape");
    std::process::exit(0);
}
