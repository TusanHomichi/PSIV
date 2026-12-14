//! Integration and synthetic-process tests for `psiv-gate tree-rss` and `psiv_gate::procfs`.
//!
//! Maps every test case from the retired Python `tree_rss` test suite
//! (TreeCase, CommandLineCase, ClockCase) plus synthetic `/proc` tree, output
//! routing, UTC formatting, and CLI validation tests.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use psiv_gate::procfs::{ProcessInfo, below, core_clocks, cpu_mhz, load_1m, tree_rss_kb};
use psiv_gate::tree_rss::{
    DEFAULT_INTERVAL_S, MeasureOptions, Measurement, OutputMode, format_utc, measure,
    measure_with_sampler, run_cli, summary_line,
};
use psiv_testkit::scratch_dir;
use serde_json::Value;

/// What the synthetic child holds, in MiB: far above an idle process (~3-10 MiB).
const HELD_MB: usize = 128;

/// Tree samples the sampler takes while the child holds its allocation.
const HELD_SAMPLES: usize = 5;

/// Seconds until an unreleased child gives up and exits nonzero: bounds a
/// failure rather than hanging the suite.
const GIVE_UP_S: u64 = 300;

const HELPER_ENV: &str = "PSIV_TREE_RSS_HELPER";
const HELD_ENV: &str = "PSIV_TREE_RSS_HELD";
const RELEASE_ENV: &str = "PSIV_TREE_RSS_RELEASE";

fn gate_bin() -> &'static str {
    env!("CARGO_BIN_EXE_psiv-gate")
}

fn self_helper_command() -> Vec<String> {
    let exe = env::current_exe()
        .expect("current test executable path")
        .to_string_lossy()
        .into_owned();
    vec![
        exe,
        "--exact".to_owned(),
        "helper_process".to_owned(),
        "--nocapture".to_owned(),
    ]
}

/// Dispatcher invoked in spawned synthetic processes for the tree, exit-code,
/// and output-routing tests. Does nothing when run directly by `cargo test`.
#[test]
fn helper_process() {
    let Some(mode) = env::var_os(HELPER_ENV) else {
        return;
    };
    match mode.to_string_lossy().as_ref() {
        "parent" => {
            let exe = env::current_exe().expect("current test executable path");
            let status = Command::new(exe)
                .args(["--exact", "helper_process", "--nocapture"])
                .env(HELPER_ENV, "child")
                .status()
                .expect("spawn synthetic child");
            let code = status.code().unwrap_or(1);
            std::process::exit(code);
        }
        "child" => {
            let held_path = PathBuf::from(env::var_os(HELD_ENV).expect("held marker path"));
            let release_path =
                PathBuf::from(env::var_os(RELEASE_ENV).expect("release marker path"));
            let mut held = vec![b'x'; HELD_MB * 1024 * 1024];
            for chunk in held.chunks_mut(4096) {
                chunk[0] = b'y';
            }
            std::hint::black_box(&held);
            fs::write(&held_path, b"").expect("create held marker");
            let deadline = Instant::now() + Duration::from_secs(GIVE_UP_S);
            while !release_path.exists() {
                if Instant::now() > deadline {
                    eprintln!("never released");
                    std::process::exit(1);
                }
                thread::sleep(Duration::from_millis(10));
            }
            // Keep `held` alive until after `release_path` is observed.
            std::hint::black_box(held[0]);
            std::hint::black_box(held.len());
            std::process::exit(0);
        }
        "print_and_exit_3" => {
            println!("hello");
            eprintln!("errline");
            std::process::exit(3);
        }
        other => panic!("unknown helper mode: {other}"),
    }
}

fn has_linux_proc() -> bool {
    Path::new("/proc/self/status").is_file()
}

/// Measure the synthetic parent->child process tree using the two-file
/// handshake driven by the sampler's own tree reads.
fn run_parent(descendants: bool, stall: Duration) -> (Measurement, Vec<u64>) {
    let tmp = scratch_dir("tree-rss-parent");
    let held = tmp.join("held");
    let release = tmp.join("release");
    let log = tmp.join("child.log");

    let options = MeasureOptions {
        output: OutputMode::LogFile(log),
        descendants,
        extra_env: vec![
            (OsString::from(HELPER_ENV), OsString::from("parent")),
            (OsString::from(HELD_ENV), held.as_os_str().to_os_string()),
            (
                OsString::from(RELEASE_ENV),
                release.as_os_str().to_os_string(),
            ),
        ],
        ..MeasureOptions::default()
    };

    let proc_root = options.proc_root.clone();
    let mut held_kb = Vec::new();
    let result = measure_with_sampler(&self_helper_command(), &options, |pid, include_kids| {
        if !stall.is_zero() {
            thread::sleep(stall);
        }
        // Checked before the read so a /proc walk begun before the hold never counts.
        let during_hold = held.exists() && !release.exists();
        let kb = tree_rss_kb(pid, &proc_root, include_kids)?;
        if during_hold {
            held_kb.push(kb);
            if held_kb.len() >= HELD_SAMPLES {
                fs::write(&release, b"").expect("create release marker");
            }
        }
        Ok(kb)
    })
    .expect("measure synthetic parent");

    (result, held_kb)
}

fn assert_every_held_read_saw_the_allocation(result: &Measurement, held_kb: &[u64]) {
    let held_mb = HELD_MB as u64;
    assert_eq!(result.exit_code, 0);
    assert_eq!(held_kb.len(), HELD_SAMPLES);
    for &kb in held_kb {
        assert!(
            kb / 1024 >= held_mb,
            "expected >= {held_mb} MiB during hold, got {} KiB",
            kb
        );
    }
    assert!(
        result.peak_tree_rss_mb >= held_mb,
        "peak_tree_rss_mb {} < {held_mb}",
        result.peak_tree_rss_mb
    );
    assert!(
        result.peak_tree_rss_mb < held_mb + 100,
        "peak_tree_rss_mb {} >= {}",
        result.peak_tree_rss_mb,
        held_mb + 100
    );
    assert!(result.tree_samples >= HELD_SAMPLES as u64);
}

#[test]
fn the_tree_peak_holds_the_childs_allocation() {
    if !has_linux_proc() {
        return;
    }
    let (result, held_kb) = run_parent(true, Duration::ZERO);
    assert_every_held_read_saw_the_allocation(&result, &held_kb);
}

#[test]
fn a_sampler_slower_than_the_interval_still_sees_the_allocation() {
    if !has_linux_proc() {
        return;
    }
    // 5x the interval per read: the handshake guarantees HELD_SAMPLES reads
    // fall inside the hold regardless of host load (#232).
    let stall = Duration::from_secs_f64(5.0 * DEFAULT_INTERVAL_S);
    let (result, held_kb) = run_parent(true, stall);
    assert_every_held_read_saw_the_allocation(&result, &held_kb);
}

#[test]
fn negative_control_a_sampler_that_misses_children_reads_low() {
    if !has_linux_proc() {
        return;
    }
    let (result, held_kb) = run_parent(false, Duration::ZERO);
    assert_eq!(result.exit_code, 0);
    assert_eq!(held_kb.len(), HELD_SAMPLES);
    assert!(
        result.peak_tree_rss_mb < (HELD_MB as u64) / 2,
        "expected parent-only peak < {} MiB, got {} MiB",
        HELD_MB / 2,
        result.peak_tree_rss_mb
    );
}

#[test]
fn a_process_with_no_children_is_its_own_tree() {
    if !has_linux_proc() {
        return;
    }
    let pid = std::process::id();
    let proc_root = Path::new("/proc");
    // Other test threads can free memory or spawn children between reads.
    // Keep the live checks, then compare the two modes on one process image.
    for descendants in [false, true] {
        assert!(tree_rss_kb(pid, proc_root, descendants).unwrap() > 0);
    }
    let snapshot = scratch_dir("tree-rss-single");
    let process = snapshot.join(pid.to_string());
    fs::create_dir(&process).unwrap();
    for file in ["stat", "status"] {
        let bytes = fs::read(proc_root.join("self").join(file)).unwrap();
        fs::write(process.join(file), bytes).unwrap();
    }
    let here = tree_rss_kb(pid, snapshot.path(), false).unwrap();
    assert!(here > 0, "expected positive VmRSS for current process");
    assert_eq!(tree_rss_kb(pid, snapshot.path(), true).unwrap(), here);
}

#[test]
fn the_exit_code_and_the_json_record() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let tmp = scratch_dir("tree-rss-cli-exit");
    let record = tmp.join("result.json");
    let log = tmp.join("out.log");
    let helper = self_helper_command();

    let output = Command::new(gate_bin())
        .env(HELPER_ENV, "print_and_exit_3")
        .args([
            "tree-rss",
            "--log",
            log.to_str().expect("utf-8 log path"),
            "--json",
            record.to_str().expect("utf-8 json path"),
            "--",
        ])
        .args(&helper)
        .output()
        .expect("run psiv-gate tree-rss");

    assert_eq!(output.status.code(), Some(3));
    assert!(
        output.stderr.is_empty(),
        "unexpected stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let log_text = fs::read_to_string(&log).expect("read log file");
    assert!(log_text.contains("hello"), "log missing stdout: {log_text}");
    assert!(
        log_text.contains("errline"),
        "log missing stderr: {log_text}"
    );

    let raw_json = fs::read_to_string(&record).expect("read json record");
    assert!(raw_json.ends_with('\n'));
    let value: Value = serde_json::from_str(&raw_json).expect("valid json");
    let keys: BTreeSet<&str> = value
        .as_object()
        .expect("json object")
        .keys()
        .map(String::as_str)
        .collect();
    let expected_keys: BTreeSet<&str> = [
        "exit_code",
        "wall_s",
        "peak_tree_rss_mb",
        "tree_samples",
        "mhz_mean",
        "mhz_max",
        "load_1m_max",
        "command",
        "start_utc",
        "interval_s",
        "cores",
    ]
    .into_iter()
    .collect();
    assert_eq!(keys, expected_keys);

    let result: Measurement = serde_json::from_str(&raw_json).expect("deserialize Measurement");
    assert_eq!(result.exit_code, 3);
    assert!((result.interval_s - 0.1).abs() < f64::EPSILON);
    assert_eq!(result.command, helper);
    assert!(result.tree_samples >= 1);
    assert_eq!(result.start_utc.len(), 20);
    assert!(result.start_utc.ends_with('Z'));

    let stdout_text = String::from_utf8(output.stdout).expect("utf-8 stdout");
    assert_eq!(stdout_text.trim(), summary_line(&result));
    assert!(stdout_text.starts_with("exit=3 wall="));
}

#[cfg(unix)]
#[test]
fn a_killed_command_exits_like_the_shell_says() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let tmp = scratch_dir("tree-rss-cli-sigkill");
    let log = tmp.join("out.log");
    let record = tmp.join("result.json");

    let output = Command::new(gate_bin())
        .args([
            "tree-rss",
            "--log",
            log.to_str().expect("utf-8 log path"),
            "--json",
            record.to_str().expect("utf-8 json path"),
            "--",
            "sh",
            "-c",
            "kill -KILL $$",
        ])
        .output()
        .expect("run psiv-gate tree-rss on killed child");

    assert_eq!(output.status.code(), Some(128 + 9));
    let result: Measurement =
        serde_json::from_str(&fs::read_to_string(&record).expect("read json")).expect("parse json");
    assert_eq!(result.exit_code, -9);
    assert_eq!(
        psiv_gate::tree_rss::cli_exit_code(result.exit_code),
        128 + 9
    );
    let stdout_text = String::from_utf8(output.stdout).expect("utf-8 stdout");
    assert_eq!(stdout_text.trim(), summary_line(&result));
    assert!(stdout_text.starts_with("exit=-9 wall="));
}

#[test]
fn output_routing_without_log_inherits_stdout_and_stderr() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let helper = self_helper_command();
    let output = Command::new(gate_bin())
        .env(HELPER_ENV, "print_and_exit_3")
        .args(["tree-rss", "--"])
        .args(&helper)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run psiv-gate tree-rss without --log");

    assert_eq!(output.status.code(), Some(3));
    let stdout_text = String::from_utf8(output.stdout).expect("utf-8 stdout");
    let stderr_text = String::from_utf8(output.stderr).expect("utf-8 stderr");
    assert!(
        stdout_text.contains("hello"),
        "expected child stdout inherited: {stdout_text}"
    );
    assert!(
        stdout_text
            .lines()
            .last()
            .unwrap_or("")
            .starts_with("exit=3 wall="),
        "expected summary line last on stdout: {stdout_text}"
    );
    assert!(
        stderr_text.contains("errline"),
        "expected child stderr inherited: {stderr_text}"
    );
}

#[test]
fn the_mean_over_every_core() {
    let tmp = scratch_dir("tree-rss-cpuinfo");
    let path = tmp.join("cpuinfo");
    // Hand-written, in /proc/cpuinfo's layout: two cores at 2000 and 3000 MHz.
    let text = "processor\t: 0\ncpu MHz\t\t: 2000.000\n\n\
                processor\t: 1\ncpu MHz\t\t: 3000.000\n";
    fs::write(&path, text).expect("write cpuinfo");
    assert_eq!(core_clocks(&path), vec![2000.0, 3000.0]);
    assert_eq!(cpu_mhz(&path), Some(2500.0));
}

#[test]
fn negative_control_no_clock_lines_or_no_file_is_none() {
    let tmp = scratch_dir("tree-rss-cpuinfo-empty");
    let path = tmp.join("cpuinfo");
    fs::write(&path, "processor\t: 0\nmodel name\t: x\n").expect("write cpuinfo");
    assert_eq!(cpu_mhz(&path), None);
    assert!(core_clocks(&path).is_empty());
    assert_eq!(cpu_mhz(&tmp.join("absent")), None);
}

#[test]
fn the_load_is_loadavgs_first_field() {
    let tmp = scratch_dir("tree-rss-loadavg");
    let path = tmp.join("loadavg");
    // Hand-written, /proc/loadavg layout.
    fs::write(&path, "10.11 7.50 4.97 3/1200 1126765\n").expect("write loadavg");
    assert_eq!(load_1m(&path), Some(10.11));
    assert_eq!(load_1m(&tmp.join("absent")), None);
}

fn write_fake_proc_entry(
    proc_root: &Path,
    pid: u32,
    comm: &str,
    state: &str,
    ppid: u32,
    rss_kb: Option<u64>,
) {
    let dir = proc_root.join(pid.to_string());
    fs::create_dir_all(&dir).expect("create fake pid dir");
    fs::write(
        dir.join("stat"),
        format!("{pid} ({comm}) {state} {ppid} 1 1 0 -1\n"),
    )
    .expect("write fake stat");
    let status = match rss_kb {
        Some(kb) => format!("Name:\t{comm}\nState:\t{state}\nVmRSS:\t{kb} kB\n"),
        None => format!("Name:\t{comm}\nState:\t{state}\n"),
    };
    fs::write(dir.join("status"), status).expect("write fake status");
}

#[test]
fn a_non_utf8_process_name_does_not_hide_the_worker_or_its_children() {
    let tmp = scratch_dir("tree-rss-name-bytes");
    fs::create_dir(tmp.join("101")).unwrap();
    fs::write(tmp.join("101/stat"), b"101 (work) \xff) R 100 1 1").unwrap();
    fs::write(
        tmp.join("101/status"),
        b"Name:\twork) \xff\nVmRSS:\t12 kB\n",
    )
    .unwrap();
    write_fake_proc_entry(&tmp, 102, "child", "S", 101, Some(21));
    assert_eq!(tree_rss_kb(100, &tmp, true).unwrap(), 33);
}

#[test]
fn synthetic_proc_tree_handles_comm_parens_descendants_zombies_and_cycles() {
    let tmp = scratch_dir("tree-rss-fake-proc");
    // Non-numeric entry ignored.
    fs::create_dir(tmp.join("self")).expect("create self dir");

    // Root (100) -> child (101, comm with spaces & parens) -> grandchild (102) + zombie (103).
    // Unrelated (200) must not be counted.
    write_fake_proc_entry(&tmp, 100, "parent", "S", 1, Some(1024));
    write_fake_proc_entry(&tmp, 101, "my (weird) worker", "R", 100, Some(2048));
    write_fake_proc_entry(&tmp, 102, "grandchild", "S", 101, Some(4096));
    write_fake_proc_entry(&tmp, 103, "exited", "Z", 101, None);
    write_fake_proc_entry(&tmp, 200, "unrelated", "S", 1, Some(99999));

    let found = below(100, &tmp).unwrap();
    assert_eq!(found.len(), 3);
    assert_eq!(
        found.get(&101),
        Some(&ProcessInfo {
            ppid: 100,
            state: "R".to_owned()
        })
    );
    assert_eq!(
        found.get(&102),
        Some(&ProcessInfo {
            ppid: 101,
            state: "S".to_owned()
        })
    );
    assert_eq!(
        found.get(&103),
        Some(&ProcessInfo {
            ppid: 101,
            state: "Z".to_owned()
        })
    );
    assert!(!found.contains_key(&100));
    assert!(!found.contains_key(&200));

    assert_eq!(tree_rss_kb(100, &tmp, false).unwrap(), 1024);
    assert_eq!(tree_rss_kb(100, &tmp, true).unwrap(), 1024 + 2048 + 4096);

    // Cycle safety: 300 <-> 301 must terminate and sum each once.
    write_fake_proc_entry(&tmp, 300, "a", "S", 301, Some(500));
    write_fake_proc_entry(&tmp, 301, "b", "S", 300, Some(700));
    assert_eq!(tree_rss_kb(300, &tmp, true).unwrap(), 1200);
    let below_cycle = below(300, &tmp).unwrap();
    assert_eq!(below_cycle.len(), 1);
    assert!(below_cycle.contains_key(&301));
}

#[test]
fn clock_and_load_sampling_with_synthetic_and_absent_files() {
    let tmp = scratch_dir("tree-rss-clocks-measure");
    let cpuinfo = tmp.join("cpuinfo");
    let loadavg = tmp.join("loadavg");
    let log = tmp.join("out.log");
    fs::write(
        &cpuinfo,
        "processor\t: 0\ncpu MHz\t\t: 2000.000\nprocessor\t: 1\ncpu MHz\t\t: 3000.000\n",
    )
    .expect("write cpuinfo");
    fs::write(&loadavg, "4.00 3.00 2.00 1/100 123\n").expect("write loadavg");

    fs::write(tmp.join("stat"), "cpu 100\ncpu0 60\ncpu2 40\nintr 3\n").unwrap();
    let present_opts = MeasureOptions {
        proc_root: tmp.to_path_buf(),
        output: OutputMode::LogFile(log.clone()),
        cpuinfo_path: cpuinfo,
        loadavg_path: loadavg,
        extra_env: vec![(
            OsString::from(HELPER_ENV),
            OsString::from("print_and_exit_3"),
        )],
        ..MeasureOptions::default()
    };
    let present =
        measure(&self_helper_command(), &present_opts).expect("measure with synthetic clocks");
    assert_eq!(present.exit_code, 3);
    assert_eq!(present.cores, Some(2));
    assert_eq!(present.mhz_mean, Some(2500));
    assert_eq!(present.mhz_max, Some(3000));
    assert_eq!(present.load_1m_max, Some(4.0));
    let line = summary_line(&present);
    assert!(
        line.contains("mhz_mean=2500 mhz_max=3000 load_1m_max=4.0 "),
        "{line}"
    );

    let absent_opts = MeasureOptions {
        proc_root: tmp.to_path_buf(),
        output: OutputMode::LogFile(log),
        cpuinfo_path: tmp.join("missing-cpuinfo"),
        loadavg_path: tmp.join("missing-loadavg"),
        extra_env: vec![(
            OsString::from(HELPER_ENV),
            OsString::from("print_and_exit_3"),
        )],
        ..MeasureOptions::default()
    };
    let absent = measure(&self_helper_command(), &absent_opts).expect("measure without clocks");
    assert_eq!(absent.mhz_mean, None);
    assert_eq!(absent.mhz_max, None);
    assert_eq!(absent.load_1m_max, None);
    let absent_line = summary_line(&absent);
    assert!(
        absent_line.contains("mhz_mean=None mhz_max=None load_1m_max=None "),
        "{absent_line}"
    );
}

#[test]
fn cli_validation_and_help() {
    let mut out = Vec::new();
    let mut err = Vec::new();
    assert_eq!(run_cli(&["--help".to_owned()], &mut out, &mut err), 0);
    assert!(
        String::from_utf8(out)
            .unwrap()
            .contains("usage: psiv-gate tree-rss")
    );
    assert!(err.is_empty());

    for bad in [
        vec![],
        vec!["--".to_owned()],
        vec!["--unknown".to_owned(), "--".to_owned(), "echo".to_owned()],
        vec!["--interval".to_owned()],
        vec![
            "--interval".to_owned(),
            "-0.5".to_owned(),
            "--".to_owned(),
            "echo".to_owned(),
        ],
        vec![
            "--interval=NaN".to_owned(),
            "--".to_owned(),
            "echo".to_owned(),
        ],
        vec!["--interval=1e300".to_owned(), "echo".to_owned()],
        vec!["--log".to_owned(), "--json".to_owned(), "echo".to_owned()],
        vec!["--json=".to_owned(), "echo".to_owned()],
        vec!["--log".to_owned()],
        vec!["--json".to_owned()],
    ] {
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run_cli(&bad, &mut out, &mut err), 2, "args: {bad:?}");
        assert!(!err.is_empty(), "expected error output for {bad:?}");
    }

    let missing_sub = Command::new(gate_bin())
        .output()
        .expect("run psiv-gate with no args");
    assert_eq!(missing_sub.status.code(), Some(2));
    let unknown_sub = Command::new(gate_bin())
        .arg("not-a-command")
        .output()
        .expect("run psiv-gate with unknown subcommand");
    assert_eq!(unknown_sub.status.code(), Some(2));
    let help = Command::new(gate_bin())
        .arg("--help")
        .output()
        .expect("run psiv-gate --help");
    assert_eq!(help.status.code(), Some(0));
    assert!(String::from_utf8(help.stdout).unwrap().contains("tree-rss"));
}

#[test]
fn format_utc_known_epochs() {
    assert_eq!(format_utc(UNIX_EPOCH), "1970-01-01T00:00:00Z");
    // 2024-02-29T23:59:59Z (leap day)
    let leap = UNIX_EPOCH + Duration::from_secs(1_709_251_199);
    assert_eq!(format_utc(leap), "2024-02-29T23:59:59Z");
    // Current system time matches ISO-8601 UTC seconds format.
    let now = format_utc(SystemTime::now());
    assert_eq!(now.len(), 20);
    assert_eq!(&now[4..5], "-");
    assert_eq!(&now[7..8], "-");
    assert_eq!(&now[10..11], "T");
    assert_eq!(&now[13..14], ":");
    assert_eq!(&now[16..17], ":");
    assert_eq!(&now[19..20], "Z");
}

#[test]
fn missing_output_paths_never_start_a_job_or_touch_the_separator() {
    let dir = scratch_dir("tree-rss-missing-path");
    for flag in ["--log", "--json"] {
        fs::write(dir.join("--"), "keep").unwrap();
        let out = Command::new(gate_bin())
            .current_dir(&dir)
            .env(HELPER_ENV, "print_and_exit_3")
            .args(["tree-rss", flag, "--"])
            .args(self_helper_command())
            .output()
            .unwrap();
        assert_eq!(fs::read_to_string(dir.join("--")).unwrap(), "keep");
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn a_failed_process_scan_cannot_report_a_peak() {
    let tmp = scratch_dir("tree-rss-no-proc");
    let options = MeasureOptions {
        proc_root: tmp.join("absent"),
        output: OutputMode::LogFile(tmp.join("out")),
        ..MeasureOptions::default()
    };
    assert_eq!(
        measure(&self_helper_command(), &options)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound
    );
}

#[cfg(target_os = "linux")]
#[test]
fn interrupting_only_the_sampler_kills_and_reaps_the_job() {
    let dir = scratch_dir("tree-rss-interrupt");
    let status = Command::new(gate_bin())
        .current_dir(&dir)
        .args([
            "tree-rss",
            "--interval",
            "60",
            "--json",
            "result",
            "--",
            "sh",
            "-c",
            "echo $$ > pid && kill -INT \"$PPID\" && exec sleep 10",
        ])
        .status()
        .unwrap();
    let pid = fs::read_to_string(dir.join("pid")).unwrap();
    assert_eq!(status.code(), Some(130));
    assert!(!Path::new("/proc").join(pid.trim()).exists());
    assert!(!dir.join("result").exists());
}
