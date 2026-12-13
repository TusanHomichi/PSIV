//! Measure a command's peak process-tree memory, CPU clock, and 1-minute load.
//!
//! Runs a command and, every `--interval` seconds (default `0.1`), sums the
//! resident set size (`VmRSS`) of the command and every process descended from
//! it via `/proc/<pid>/stat` parent ids. Samples `/proc/cpuinfo` and
//! `/proc/loadavg` once per second.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::procfs::{self, CPUINFO_PATH, LOADAVG_PATH, PROC_ROOT};

/// Seconds between process-tree RSS samples (default `0.1`).
pub const DEFAULT_INTERVAL_S: f64 = 0.1;

/// Seconds between CPU clock and 1-minute load samples.
pub const CLOCK_INTERVAL_S: f64 = 1.0;

/// Initial backoff poll step while waiting for the child process to exit.
const WAIT_POLL_INITIAL: Duration = Duration::from_micros(500);

/// Maximum backoff poll step while waiting for the child process to exit.
const WAIT_POLL_MAX: Duration = Duration::from_millis(10);

/// Measurement record serialized to JSON and formatted for the summary line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    pub exit_code: i32,
    pub wall_s: f64,
    pub peak_tree_rss_mb: u64,
    pub tree_samples: u64,
    pub mhz_mean: Option<u64>,
    pub mhz_max: Option<u64>,
    pub load_1m_max: Option<f64>,
    pub command: Vec<String>,
    pub start_utc: String,
    pub interval_s: f64,
    pub cores: Option<usize>,
}

/// Where the measured command's stdout and stderr are routed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputMode {
    /// Inherit this process's stdout and stderr.
    Inherit,
    /// Redirect both stdout and stderr to the same opened file.
    LogFile(PathBuf),
}

/// Options for [`measure`] and [`measure_with_sampler`].
#[derive(Debug, Clone)]
pub struct MeasureOptions {
    pub interval_s: f64,
    pub output: OutputMode,
    pub descendants: bool,
    pub proc_root: PathBuf,
    pub cpuinfo_path: PathBuf,
    pub loadavg_path: PathBuf,
    pub interrupted: Arc<AtomicBool>,
    pub extra_env: Vec<(OsString, OsString)>,
}

impl Default for MeasureOptions {
    fn default() -> Self {
        Self {
            interval_s: DEFAULT_INTERVAL_S,
            output: OutputMode::Inherit,
            descendants: true,
            proc_root: PathBuf::from(PROC_ROOT),
            cpuinfo_path: PathBuf::from(CPUINFO_PATH),
            loadavg_path: PathBuf::from(LOADAVG_PATH),
            extra_env: Vec::new(),
            interrupted: Arc::default(),
        }
    }
}

/// Ensures a spawned child is killed and reaped if measurement aborts early
/// (for example on an I/O error or a panic inside a test sampler).
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn as_mut(&mut self) -> Option<&mut Child> {
        self.0.as_mut()
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Format a UTC timestamp as `%Y-%m-%dT%H:%M:%SZ`.
#[must_use]
pub fn format_utc(time: SystemTime) -> String {
    let secs = time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, of_day) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60
    )
}

/// Convert a child `ExitStatus` into Python `Popen.returncode` semantics:
/// normal exit code `>= 0`, or `-signal` when terminated by a Unix signal.
pub fn status_exit_code(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if let Some(signal) = status.signal() {
            return -signal;
        }
    }
    1
}

/// Convert a recorded `exit_code` into the CLI's shell-style exit status:
/// `-N` (killed by signal `N`) maps to `128 + N`.
#[must_use]
pub fn cli_exit_code(exit_code: i32) -> i32 {
    if exit_code < 0 {
        128 - exit_code
    } else {
        exit_code
    }
}

/// Wait for `child` to exit for at most `timeout`, polling with short adaptive
/// backoff so short-lived commands finish promptly.
fn wait_for_exit(
    child: &mut Child,
    timeout: Duration,
    interrupted: &AtomicBool,
) -> io::Result<Option<ExitStatus>> {
    let started = Instant::now();
    let mut step = WAIT_POLL_INITIAL;
    loop {
        if interrupted.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "measurement interrupted",
            ));
        }
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let remaining = timeout.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            return Ok(None);
        }
        thread::sleep(step.min(remaining));
        step = (step * 2).min(WAIT_POLL_MAX);
    }
}

/// Round `value` to `0.1` precision using ties-to-even (matching Python's
/// `round(x, 1)`).
fn round_tenths(value: f64) -> f64 {
    let rounded = (value * 10.0).round_ties_even() / 10.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// Round a non-negative `f64` to `u64` using ties-to-even (matching Python's
/// `round(x)`).
fn round_u64(value: f64) -> u64 {
    value.max(0.0).round_ties_even() as u64
}

/// Run `command` and measure its peak process-tree RSS, live CPU clock, and
/// 1-minute load average.
pub fn measure(command: &[String], options: &MeasureOptions) -> io::Result<Measurement> {
    let proc_root = options.proc_root.clone();
    measure_with_sampler(command, options, |pid, descendants| {
        procfs::tree_rss_kb(pid, &proc_root, descendants)
    })
}

/// Like [`measure`], but routes each tree-RSS read through `sample_rss_kb` so
/// tests can observe and synchronize with real sampling ticks.
pub fn measure_with_sampler<F>(
    command: &[String],
    options: &MeasureOptions,
    mut sample_rss_kb: F,
) -> io::Result<Measurement>
where
    F: FnMut(u32, bool) -> io::Result<u64>,
{
    if command.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no command to run",
        ));
    }
    let interval = Duration::try_from_secs_f64(options.interval_s)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;

    let start_utc = format_utc(SystemTime::now());
    let started = Instant::now();
    let clock_interval = Duration::from_secs_f64(CLOCK_INTERVAL_S);

    let mut cmd = Command::new(&command[0]);
    cmd.args(&command[1..]);
    for (key, value) in &options.extra_env {
        cmd.env(key, value);
    }
    match &options.output {
        OutputMode::Inherit => {
            cmd.stdout(Stdio::inherit()).stderr(Stdio::inherit());
        }
        OutputMode::LogFile(path) => {
            let out_file = File::create(path)?;
            let err_file = out_file.try_clone()?;
            cmd.stdout(Stdio::from(out_file))
                .stderr(Stdio::from(err_file));
        }
    }

    let child = cmd.spawn()?;
    let pid = child.id();
    let mut guard = ChildGuard::new(child);

    let mut peak_kb = 0u64;
    let mut samples = 0u64;
    let mut clocks: Vec<f64> = Vec::new();
    let mut fastest: Vec<f64> = Vec::new();
    let mut loads: Vec<f64> = Vec::new();
    let mut next_clock = started;

    let status = loop {
        peak_kb = peak_kb.max(sample_rss_kb(pid, options.descendants)?);
        samples += 1;
        let now = Instant::now();
        if now >= next_clock {
            let core_readings = procfs::core_clocks(&options.cpuinfo_path);
            if !core_readings.is_empty() {
                let mean = core_readings.iter().sum::<f64>() / core_readings.len() as f64;
                let max_core = core_readings
                    .iter()
                    .copied()
                    .fold(f64::NEG_INFINITY, f64::max);
                clocks.push(mean);
                fastest.push(max_core);
            }
            if let Some(load) = procfs::load_1m(&options.loadavg_path) {
                loads.push(load);
            }
            next_clock = now + clock_interval;
        }
        let child_ref = guard
            .as_mut()
            .expect("child guard remains armed until exit status is observed");
        if let Some(status) = wait_for_exit(child_ref, interval, &options.interrupted)? {
            guard.disarm();
            break status;
        }
    };

    let wall_s = round_tenths(started.elapsed().as_secs_f64());
    let peak_tree_rss_mb = round_u64(peak_kb as f64 / 1024.0);
    let mhz_mean = if clocks.is_empty() {
        None
    } else {
        Some(round_u64(clocks.iter().sum::<f64>() / clocks.len() as f64))
    };
    let mhz_max = fastest.iter().copied().reduce(f64::max).map(round_u64);
    let load_1m_max = loads.iter().copied().reduce(f64::max);
    let cores = procfs::online_cpus(&options.proc_root);

    Ok(Measurement {
        exit_code: status_exit_code(status),
        wall_s,
        peak_tree_rss_mb,
        tree_samples: samples,
        mhz_mean,
        mhz_max,
        load_1m_max,
        command: command.to_vec(),
        start_utc,
        interval_s: options.interval_s,
        cores,
    })
}

fn fmt_opt_u64(value: Option<u64>) -> String {
    value.map_or_else(|| "None".to_owned(), |v| v.to_string())
}

fn fmt_opt_f64(value: Option<f64>) -> String {
    // Rust's Debug format for finite f64 keeps `.0` on integer-valued floats
    // (e.g. `10.0`), matching Python's `str(float)`.
    value.map_or_else(|| "None".to_owned(), |v| format!("{v:?}"))
}

/// The single summary line printed by the `tree-rss` CLI.
#[must_use]
pub fn summary_line(result: &Measurement) -> String {
    format!(
        "exit={} wall={:.1}s peak_tree_rss={}MB mhz_mean={} mhz_max={} load_1m_max={} cmd={}",
        result.exit_code,
        result.wall_s,
        result.peak_tree_rss_mb,
        fmt_opt_u64(result.mhz_mean),
        fmt_opt_u64(result.mhz_max),
        fmt_opt_f64(result.load_1m_max),
        result.command.join(" "),
    )
}

#[derive(Debug, PartialEq)]
enum ParseOutcome {
    Help,
    Run(CliArgs),
}

#[derive(Debug, PartialEq)]
struct CliArgs {
    interval_s: f64,
    log: Option<PathBuf>,
    json: Option<PathBuf>,
    command: Vec<String>,
}

fn usage() -> &'static str {
    "usage: psiv-gate tree-rss [--interval S] [--log FILE] [--json FILE] -- <command...>\n\
     \n\
     Measure a command's peak process-tree memory, live CPU clock, and 1-minute load.\n\
     \n\
     options:\n\
       --interval S   seconds between tree samples (default 0.1)\n\
       --log FILE     write the command's stdout and stderr here\n\
       --json FILE    also write the measurement record here as JSON\n\
       -h, --help     show this help message and exit"
}

fn parse_interval(raw: &str) -> Result<f64, String> {
    let value = raw
        .parse::<f64>()
        .map_err(|_| format!("invalid --interval value: {raw}"))?;
    if Duration::try_from_secs_f64(value).is_err() {
        return Err(format!("invalid --interval value: {raw}"));
    }
    Ok(value)
}

fn parse_cli_args(args: &[String]) -> Result<ParseOutcome, String> {
    let mut interval_s = DEFAULT_INTERVAL_S;
    let mut log: Option<PathBuf> = None;
    let mut json: Option<PathBuf> = None;
    let mut command: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            command.extend_from_slice(&args[i + 1..]);
            break;
        }
        if matches!(arg, "-h" | "--help") {
            return Ok(ParseOutcome::Help);
        }
        if let Some(raw) = arg.strip_prefix("--interval=") {
            interval_s = parse_interval(raw)?;
            i += 1;
            continue;
        }
        if arg == "--interval" {
            let Some(raw) = args.get(i + 1) else {
                return Err("missing value for --interval".to_owned());
            };
            interval_s = parse_interval(raw)?;
            i += 2;
            continue;
        }
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg, None), |(key, value)| (key, Some(value)));
        if matches!(key, "--log" | "--json") {
            let path = match inline {
                Some(path) => path,
                None => {
                    i += 1;
                    args.get(i)
                        .map(String::as_str)
                        .filter(|s| *s == "-" || !s.starts_with('-'))
                        .ok_or_else(|| format!("missing value for {key}"))?
                }
            };
            if path.is_empty() {
                return Err(format!("missing value for {key}"));
            }
            let target = if key == "--log" { &mut log } else { &mut json };
            *target = Some(PathBuf::from(path));
            i += 1;
            continue;
        }
        if arg.starts_with('-') {
            return Err(format!("unrecognized argument: {arg}"));
        }
        // Remainder command without an explicit `--` separator.
        command.extend_from_slice(&args[i..]);
        break;
    }

    if command.is_empty() {
        return Err("no command: give it after --".to_owned());
    }
    Ok(ParseOutcome::Run(CliArgs {
        interval_s,
        log,
        json,
        command,
    }))
}

fn write_json(path: &Path, result: &Measurement) -> io::Result<()> {
    let mut text = serde_json::to_string_pretty(result).map_err(io::Error::other)?;
    text.push('\n');
    fs::write(path, text)
}

/// Entrypoint for `psiv-gate tree-rss`.
pub fn run_cli<W: Write, E: Write>(args: &[String], stdout: &mut W, stderr: &mut E) -> i32 {
    let parsed = match parse_cli_args(args) {
        Ok(ParseOutcome::Help) => {
            let _ = writeln!(stdout, "{}", usage());
            let _ = stdout.flush();
            return 0;
        }
        Ok(ParseOutcome::Run(cli)) => cli,
        Err(err) => {
            let _ = writeln!(stderr, "tree-rss: {err}");
            let _ = writeln!(stderr, "{}", usage());
            return 2;
        }
    };

    let options = MeasureOptions {
        interval_s: parsed.interval_s,
        output: parsed.log.map_or(OutputMode::Inherit, OutputMode::LogFile),
        ..MeasureOptions::default()
    };

    // A signal sent only to the sampler must still run ChildGuard's cleanup.
    #[cfg(unix)]
    let handler = match signal_hook::flag::register(
        signal_hook::consts::SIGINT,
        Arc::clone(&options.interrupted),
    ) {
        Ok(id) => id,
        Err(err) => {
            let _ = writeln!(stderr, "tree-rss: {err}");
            return 1;
        }
    };
    let measured = measure(&parsed.command, &options);
    #[cfg(unix)]
    signal_hook::low_level::unregister(handler);
    let result = match measured {
        Err(err) if err.kind() == io::ErrorKind::Interrupted => return 130,
        Ok(result) => result,
        Err(err) => {
            let _ = writeln!(stderr, "tree-rss: {err}");
            return 1;
        }
    };

    if let Err(err) = writeln!(stdout, "{}", summary_line(&result)).and_then(|()| stdout.flush()) {
        let _ = writeln!(stderr, "tree-rss: failed to write summary: {err}");
        return 1;
    }

    if let Some(json_path) = parsed.json
        && let Err(err) = write_json(&json_path, &result)
    {
        let _ = writeln!(
            stderr,
            "tree-rss: failed to write {}: {err}",
            json_path.display()
        );
        return 1;
    }

    cli_exit_code(result.exit_code)
}
