//! Xvfb and configured X11 display lifecycle for certified native captures.
//!
//! Each worker owns one display for its life: either a dedicated Xvfb server
//! allocated via `-displayfd` (matching `tools/certify.py`) or a caller-pinned
//! `:<N>` display validated through [`super::schedule::validate_display_name`].
//! Displays are opened on the caller's thread before worker threads start and
//! torn down deterministically on [`DisplayLease`] drop.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use std::ffi::OsStr;
#[cfg(target_os = "linux")]
use std::fs::{self, File};
#[cfg(target_os = "linux")]
use std::process::Stdio;

use super::flags::{CertifyFlags, XVFB_START_S};
use super::runner::ExecutionError;
use super::schedule::validate_display_name;

/// Default grace period given to an Xvfb server after `SIGTERM` before `SIGKILL`.
pub const XVFB_TERMINATE_TIMEOUT: Duration = Duration::from_secs(10);

/// Bounded grace period used when tearing down Xvfb during signal cancellation.
pub(crate) const CANCEL_TERMINATE_GRACE: Duration = Duration::from_secs(1);

const ETXTBSY_RETRY_WINDOW: Duration = Duration::from_millis(200);
const ETXTBSY_RETRY_STEP: Duration = Duration::from_millis(5);
#[cfg(target_os = "linux")]
const DISPLAYFD_POLL_STEP: Duration = Duration::from_millis(50);
#[cfg(target_os = "linux")]
const MAX_DISPLAYFD_BYTES: usize = 64;

/// Configuration for launching worker-owned Xvfb servers via `-displayfd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XvfbConfig {
    /// Executable name or path (defaults to `"Xvfb"`).
    pub program: OsString,
    /// Optional wrapper prefix placed before [`Self::program`] (for example a
    /// parent-death-signal exec trampoline or a synthetic test interpreter).
    pub prefix: Vec<OsString>,
    /// Screen and server arguments appended after `-displayfd <fd>`.
    pub args: Vec<String>,
    /// Maximum wait for Xvfb to write its allocated display number.
    pub start_timeout: Duration,
    /// Grace period after `SIGTERM` before escalating to `SIGKILL` on teardown.
    pub terminate_timeout: Duration,
}

impl XvfbConfig {
    /// Build the default Xvfb configuration from bundled or parsed [`CertifyFlags`].
    #[must_use]
    pub fn from_flags(flags: &CertifyFlags) -> Self {
        Self {
            program: OsString::from("Xvfb"),
            prefix: Vec::new(),
            args: flags.xvfb_args.clone(),
            start_timeout: Duration::from_secs(XVFB_START_S),
            terminate_timeout: XVFB_TERMINATE_TIMEOUT,
        }
    }

    /// Override the Xvfb executable program.
    #[must_use]
    pub fn with_program(mut self, program: impl Into<OsString>) -> Self {
        self.program = program.into();
        self
    }

    /// Prepend wrapper command tokens ahead of [`Self::program`].
    #[must_use]
    pub fn with_prefix<I, S>(mut self, prefix: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.prefix = prefix.into_iter().map(Into::into).collect();
        self
    }

    /// Override the `-displayfd` readiness timeout.
    #[must_use]
    pub fn with_start_timeout(mut self, timeout: Duration) -> Self {
        self.start_timeout = timeout;
        self
    }

    /// Override the graceful shutdown timeout before `SIGKILL`.
    #[must_use]
    pub fn with_terminate_timeout(mut self, timeout: Duration) -> Self {
        self.terminate_timeout = timeout;
        self
    }
}

/// How certification workers obtain their X11 `DISPLAY` values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayMode {
    /// Spawn one dedicated Xvfb server per worker (`xvfb-<worker>.log`).
    Xvfb(XvfbConfig),
    /// Reuse caller-provided distinct X11 displays (`:<N>`), one per worker.
    Configured(Vec<String>),
}

impl DisplayMode {
    /// Spawn worker-owned Xvfb servers using `flags.xvfb_args`.
    #[must_use]
    pub fn xvfb(flags: &CertifyFlags) -> Self {
        Self::Xvfb(XvfbConfig::from_flags(flags))
    }

    /// Spawn worker-owned Xvfb servers using a custom [`XvfbConfig`].
    #[must_use]
    pub fn xvfb_with(config: XvfbConfig) -> Self {
        Self::Xvfb(config)
    }

    /// Target a single already-running X11 display (supports 1 worker).
    #[must_use]
    pub fn configured(display: impl Into<String>) -> Self {
        Self::Configured(vec![display.into()])
    }

    /// Target caller-configured distinct X11 displays (one per worker).
    #[must_use]
    pub fn configured_displays<I, S>(displays: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::Configured(displays.into_iter().map(Into::into).collect())
    }
}

struct XvfbProcess {
    child: Child,
    terminate_timeout: Duration,
}

/// Owned worker display lease. Dropping an Xvfb-backed lease terminates and
/// reaps its server (`SIGTERM`, bounded grace wait, then `SIGKILL`).
pub struct DisplayLease {
    display: String,
    log_path: Option<PathBuf>,
    process: Option<XvfbProcess>,
}

impl std::fmt::Debug for DisplayLease {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DisplayLease")
            .field("display", &self.display)
            .field("log_path", &self.log_path)
            .field("pid", &self.pid())
            .finish()
    }
}

impl DisplayLease {
    /// Construct a non-owning lease for an existing validated `:<N>` display.
    pub fn configured(display: impl Into<String>) -> Result<Self, ExecutionError> {
        let display = display.into();
        validate_display_name(&display).map_err(ExecutionError::Validation)?;
        Ok(Self {
            display,
            log_path: None,
            process: None,
        })
    }

    /// The `DISPLAY` string (`:<N>`) bound to this worker.
    #[must_use]
    pub fn display(&self) -> &str {
        &self.display
    }

    /// Log file for an Xvfb-backed lease, or `None` for a configured display.
    #[must_use]
    pub fn log_path(&self) -> Option<&Path> {
        self.log_path.as_deref()
    }

    /// OS process ID of the Xvfb server, if owned by this lease.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.process.as_ref().map(|proc| proc.child.id())
    }

    pub(crate) fn cap_terminate_timeout(&mut self, max: Duration) {
        if let Some(process) = &mut self.process {
            process.terminate_timeout = process.terminate_timeout.min(max);
        }
    }
}

impl Drop for DisplayLease {
    fn drop(&mut self) {
        if let Some(mut process) = self.process.take() {
            let _ = terminate_and_wait(&mut process.child, process.terminate_timeout);
        }
    }
}

/// Composable display allocator used by worker execution and synthetic tests.
pub trait DisplayProvider {
    /// Acquire one display lease for `worker_index`, logging Xvfb output to `log_path`.
    fn acquire(
        &mut self,
        worker_index: usize,
        log_path: &Path,
    ) -> Result<DisplayLease, ExecutionError>;
}

/// Default [`DisplayProvider`] backed by [`DisplayMode`].
pub struct ModeDisplayProvider {
    mode: DisplayMode,
    validated_displays: Vec<String>,
    cancel: Option<Arc<AtomicBool>>,
}

impl ModeDisplayProvider {
    /// Validate `mode` for `workers` before any display process starts.
    pub fn new(mode: DisplayMode, workers: usize) -> Result<Self, ExecutionError> {
        let validated_displays = match &mode {
            DisplayMode::Xvfb(config) => {
                if config.program.is_empty() {
                    return Err(ExecutionError::Validation(
                        "Xvfb program must not be empty".to_owned(),
                    ));
                }
                if let Some(first) = config.prefix.first()
                    && first.is_empty()
                {
                    return Err(ExecutionError::Validation(
                        "Xvfb prefix program must not be empty".to_owned(),
                    ));
                }
                Vec::new()
            }
            DisplayMode::Configured(displays) => {
                let mut seen = BTreeSet::new();
                for display in displays {
                    validate_display_name(display).map_err(ExecutionError::Validation)?;
                    if !seen.insert(display.as_str()) {
                        return Err(ExecutionError::Validation(format!(
                            "duplicate configured display {display:?}"
                        )));
                    }
                }
                if displays.len() < workers {
                    return Err(ExecutionError::Validation(format!(
                        "{workers} workers need {workers} distinct displays, not {}",
                        displays.len()
                    )));
                }
                displays.clone()
            }
        };
        Ok(Self {
            mode,
            validated_displays,
            cancel: None,
        })
    }

    /// Attach a cooperative cancellation flag polled during Xvfb startup.
    #[must_use]
    pub fn with_cancel(mut self, cancel: Arc<AtomicBool>) -> Self {
        self.cancel = Some(cancel);
        self
    }
}

impl DisplayProvider for ModeDisplayProvider {
    fn acquire(
        &mut self,
        worker_index: usize,
        log_path: &Path,
    ) -> Result<DisplayLease, ExecutionError> {
        if self
            .cancel
            .as_deref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            return Err(ExecutionError::Interrupted(
                "interrupted while acquiring display".to_owned(),
            ));
        }
        match &self.mode {
            DisplayMode::Xvfb(config) => {
                spawn_xvfb_cancellable(config, log_path, self.cancel.as_deref())
            }
            DisplayMode::Configured(_) => {
                let display = self.validated_displays.get(worker_index).ok_or_else(|| {
                    ExecutionError::Validation(format!(
                        "missing configured display for worker {worker_index}"
                    ))
                })?;
                DisplayLease::configured(display.clone())
            }
        }
    }
}

/// Acquire `workers` displays sequentially on the caller's thread.
///
/// If acquiring worker `k` fails, leases `0..k` are dropped immediately and
/// their Xvfb servers terminated.
pub fn acquire_displays(
    mode: &DisplayMode,
    workers: usize,
    receipt: &Path,
) -> Result<Vec<DisplayLease>, ExecutionError> {
    let mut provider = ModeDisplayProvider::new(mode.clone(), workers)?;
    acquire_displays_with(&mut provider, workers, receipt)
}

/// Drop display leases concurrently when tearing down multiple workers so
/// stubborn Xvfb servers share one bounded grace window.
pub(crate) fn release_leases(leases: Vec<DisplayLease>) {
    if leases.len() <= 1 {
        drop(leases);
        return;
    }
    std::thread::scope(|scope| {
        for lease in leases {
            scope.spawn(move || drop(lease));
        }
    });
}

/// Acquire `workers` displays through an arbitrary [`DisplayProvider`].
pub fn acquire_displays_with<P: DisplayProvider + ?Sized>(
    provider: &mut P,
    workers: usize,
    receipt: &Path,
) -> Result<Vec<DisplayLease>, ExecutionError> {
    let mut leases = Vec::with_capacity(workers);
    for worker in 0..workers {
        let log_path = receipt.join(format!("xvfb-{worker}.log"));
        match provider.acquire(worker, &log_path) {
            Ok(lease) => leases.push(lease),
            Err(error @ ExecutionError::Interrupted(_)) => {
                for lease in &mut leases {
                    lease.cap_terminate_timeout(CANCEL_TERMINATE_GRACE);
                }
                release_leases(leases);
                return Err(error);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(leases)
}

/// Spawn one Xvfb server with `-displayfd` and wait up to `config.start_timeout`
/// for its allocated `:<N>` display.
pub fn spawn_xvfb(config: &XvfbConfig, log_path: &Path) -> Result<DisplayLease, ExecutionError> {
    spawn_xvfb_cancellable(config, log_path, None)
}

/// Spawn one Xvfb server with `-displayfd`, aborting cleanly if `cancel` trips
/// while waiting for display readiness.
#[cfg(target_os = "linux")]
pub fn spawn_xvfb_cancellable(
    config: &XvfbConfig,
    log_path: &Path,
    cancel: Option<&AtomicBool>,
) -> Result<DisplayLease, ExecutionError> {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::sync::Mutex;

    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::io::{FdFlags, fcntl_setfd};

    static SPAWN_GUARD: Mutex<()> = Mutex::new(());

    if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(ExecutionError::Interrupted(
            "cancelled before Xvfb started".to_owned(),
        ));
    }

    if config.program.is_empty() {
        return Err(ExecutionError::Validation(
            "Xvfb program must not be empty".to_owned(),
        ));
    }
    if let Some(parent) = log_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|error| ExecutionError::Io {
            path: Some(parent.to_path_buf()),
            message: format!("cannot create Xvfb log directory: {error}"),
        })?;
    }
    let log_stdout = File::create(log_path).map_err(|error| ExecutionError::Io {
        path: Some(log_path.to_path_buf()),
        message: format!("cannot create Xvfb log: {error}"),
    })?;
    let log_stderr = log_stdout.try_clone().map_err(|error| ExecutionError::Io {
        path: Some(log_path.to_path_buf()),
        message: format!("cannot duplicate Xvfb log handle: {error}"),
    })?;

    let (mut read_end, write_end) = std::io::pipe().map_err(|error| ExecutionError::Display {
        message: format!("cannot create Xvfb displayfd pipe: {error}"),
        log: Some(log_path.to_path_buf()),
    })?;

    let mut child = {
        let _guard = SPAWN_GUARD
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        fcntl_setfd(&write_end, FdFlags::empty()).map_err(|error| ExecutionError::Display {
            message: format!("cannot mark Xvfb displayfd inheritable: {error}"),
            log: Some(log_path.to_path_buf()),
        })?;

        let write_fd = write_end.as_raw_fd().to_string();
        let mut cmd = build_xvfb_command(config, &write_fd);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::from(log_stdout))
            .stderr(Stdio::from(log_stderr));

        let spawned = spawn_retrying_etxtbsy(&mut cmd);
        drop(write_end);
        spawned.map_err(|error| ExecutionError::Display {
            message: format!(
                "cannot start Xvfb ({}): {error}",
                Path::new(&config.program).display()
            ),
            log: Some(log_path.to_path_buf()),
        })?
    };

    let deadline = Instant::now() + config.start_timeout;
    let mut raw = Vec::new();
    let mut byte_buf = [0u8; MAX_DISPLAYFD_BYTES];

    loop {
        if raw.contains(&b'\n') {
            break;
        }
        if cancel.is_some_and(|flag| flag.load(Ordering::Acquire)) {
            let _ = terminate_and_wait(
                &mut child,
                config.terminate_timeout.min(CANCEL_TERMINATE_GRACE),
            );
            return Err(ExecutionError::Interrupted(
                "interrupted while starting Xvfb".to_owned(),
            ));
        }
        let now = Instant::now();
        if now >= deadline {
            let _ = terminate_and_wait(&mut child, config.terminate_timeout);
            return Err(ExecutionError::Display {
                message: format!(
                    "Xvfb reported no display within {} s; log={}",
                    config.start_timeout.as_secs(),
                    log_path.display()
                ),
                log: Some(log_path.to_path_buf()),
            });
        }
        let slice = deadline
            .saturating_duration_since(now)
            .min(DISPLAYFD_POLL_STEP);
        let timeout = Timespec {
            tv_sec: i64::try_from(slice.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: i64::from(slice.subsec_nanos()),
        };
        let mut poll_fds = [PollFd::new(&read_end, PollFlags::IN)];
        match poll(&mut poll_fds, Some(&timeout)) {
            Ok(0) => {
                if let Ok(Some(status)) = child.try_wait() {
                    let _ = terminate_and_wait(&mut child, config.terminate_timeout);
                    return Err(ExecutionError::Display {
                        message: format!(
                            "Xvfb exited {} before reporting a display; log={}",
                            status_exit_code(&status),
                            log_path.display()
                        ),
                        log: Some(log_path.to_path_buf()),
                    });
                }
            }
            Ok(_) => {
                let revents = poll_fds[0].revents();
                if revents.contains(PollFlags::IN) || revents.contains(PollFlags::HUP) {
                    match read_end.read(&mut byte_buf) {
                        Ok(0) => {
                            let _ = terminate_and_wait(&mut child, config.terminate_timeout);
                            return Err(ExecutionError::Display {
                                message: format!(
                                    "Xvfb reported no display within {} s; log={}",
                                    config.start_timeout.as_secs(),
                                    log_path.display()
                                ),
                                log: Some(log_path.to_path_buf()),
                            });
                        }
                        Ok(count) => {
                            raw.extend_from_slice(&byte_buf[..count]);
                            if raw.len() > MAX_DISPLAYFD_BYTES && !raw.contains(&b'\n') {
                                let _ = terminate_and_wait(&mut child, config.terminate_timeout);
                                return Err(ExecutionError::Display {
                                    message: format!(
                                        "Xvfb displayfd output exceeded {MAX_DISPLAYFD_BYTES} bytes; log={}",
                                        log_path.display()
                                    ),
                                    log: Some(log_path.to_path_buf()),
                                });
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(error) => {
                            let _ = terminate_and_wait(&mut child, config.terminate_timeout);
                            return Err(ExecutionError::Display {
                                message: format!(
                                    "cannot read Xvfb displayfd: {error}; log={}",
                                    log_path.display()
                                ),
                                log: Some(log_path.to_path_buf()),
                            });
                        }
                    }
                } else if revents.intersects(PollFlags::ERR | PollFlags::NVAL) {
                    let _ = terminate_and_wait(&mut child, config.terminate_timeout);
                    return Err(ExecutionError::Display {
                        message: format!(
                            "Xvfb displayfd poll error ({revents:?}); log={}",
                            log_path.display()
                        ),
                        log: Some(log_path.to_path_buf()),
                    });
                }
            }
            Err(errno) if errno == rustix::io::Errno::INTR => continue,
            Err(errno) => {
                let _ = terminate_and_wait(&mut child, config.terminate_timeout);
                return Err(ExecutionError::Display {
                    message: format!(
                        "poll failed on Xvfb displayfd: {errno}; log={}",
                        log_path.display()
                    ),
                    log: Some(log_path.to_path_buf()),
                });
            }
        }
    }

    let line_end = raw.iter().position(|&b| b == b'\n').unwrap_or(raw.len());
    let number_text = std::str::from_utf8(&raw[..line_end])
        .map(str::trim)
        .map_err(|_| {
            let _ = terminate_and_wait(&mut child, config.terminate_timeout);
            ExecutionError::Display {
                message: format!(
                    "Xvfb reported non-UTF-8 display value; log={}",
                    log_path.display()
                ),
                log: Some(log_path.to_path_buf()),
            }
        })?;
    let number: u32 = number_text.parse().map_err(|_| {
        let _ = terminate_and_wait(&mut child, config.terminate_timeout);
        ExecutionError::Display {
            message: format!(
                "Xvfb reported invalid display number {number_text:?}; log={}",
                log_path.display()
            ),
            log: Some(log_path.to_path_buf()),
        }
    })?;
    let display = format!(":{number}");
    if let Err(reason) = validate_display_name(&display) {
        let _ = terminate_and_wait(&mut child, config.terminate_timeout);
        return Err(ExecutionError::Display {
            message: format!("{reason}; log={}", log_path.display()),
            log: Some(log_path.to_path_buf()),
        });
    }

    Ok(DisplayLease {
        display,
        log_path: Some(log_path.to_path_buf()),
        process: Some(XvfbProcess {
            child,
            terminate_timeout: config.terminate_timeout,
        }),
    })
}

/// Non-Linux fallback: Xvfb `-displayfd` management is only supported on Linux;
/// callers on other platforms should supply [`DisplayMode::Configured`].
#[cfg(not(target_os = "linux"))]
pub fn spawn_xvfb_cancellable(
    _config: &XvfbConfig,
    log_path: &Path,
    _cancel: Option<&AtomicBool>,
) -> Result<DisplayLease, ExecutionError> {
    Err(ExecutionError::Display {
        message: "Xvfb -displayfd display allocation requires Linux".to_owned(),
        log: Some(log_path.to_path_buf()),
    })
}

#[cfg(target_os = "linux")]
fn build_xvfb_command(config: &XvfbConfig, write_fd: &str) -> Command {
    let mut cmd = if let Some((first, rest)) = config.prefix.split_first() {
        let mut c = Command::new(first);
        c.args(rest);
        c.arg(&config.program);
        c
    } else {
        Command::new(&config.program)
    };
    cmd.arg("-displayfd").arg(write_fd).args(&config.args);
    cmd
}

/// Safe Linux exec trampoline that arms `PR_SET_PDEATHSIG(SIGTERM)`, verifies
/// `getppid() == expected_ppid` (closing the fork/prctl race), and replaces the
/// current process with `program args...` via `CommandExt::exec`.
///
/// The parent CLI can expose this behind an internal helper subcommand and pass
/// it as [`XvfbConfig::prefix`] so a `SIGKILL`-ed runner never orphans Xvfb
/// servers, without introducing any `unsafe` code.
#[cfg(target_os = "linux")]
pub fn exec_with_parent_death_signal(
    expected_ppid: u32,
    program: &OsStr,
    args: &[OsString],
) -> Result<(), ExecutionError> {
    use std::os::unix::process::CommandExt;

    use rustix::process::{Signal, getppid, set_parent_process_death_signal};

    set_parent_process_death_signal(Some(Signal::TERM)).map_err(|errno| {
        ExecutionError::Display {
            message: format!("cannot set PR_SET_PDEATHSIG: {errno}"),
            log: None,
        }
    })?;
    let current_ppid = getppid().map(|pid| pid.as_raw_nonzero().get() as u32);
    if current_ppid != Some(expected_ppid) {
        return Err(ExecutionError::Display {
            message: format!(
                "parent process {expected_ppid} exited before exec (current ppid {current_ppid:?})"
            ),
            log: None,
        });
    }
    let error = Command::new(program).args(args).exec();
    Err(ExecutionError::Display {
        message: format!("cannot exec {}: {error}", Path::new(program).display()),
        log: None,
    })
}

/// Spawn `cmd`, retrying briefly on `ExecutableFileBusy` (`ETXTBSY`) when
/// concurrent threads fork while freshly written test scripts are closing.
pub(crate) fn spawn_retrying_etxtbsy(cmd: &mut Command) -> io::Result<Child> {
    let deadline = Instant::now() + ETXTBSY_RETRY_WINDOW;
    loop {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(error)
                if error.kind() == io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(ETXTBSY_RETRY_STEP);
            }
            Err(error) => return Err(error),
        }
    }
}

/// Send `SIGTERM` to `child` (and its subtree on Linux), wait up to `grace`
/// for exit, then escalate to `SIGKILL` and reap the child.
pub(crate) fn terminate_and_wait(child: &mut Child, grace: Duration) -> io::Result<ExitStatus> {
    #[cfg(target_os = "linux")]
    {
        psiv_gate::supervise::terminate_child_tree(child, grace)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = grace;
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let _ = child.kill();
        child.wait()
    }
}

/// Normalize a process `ExitStatus` into Python `subprocess.returncode` semantics:
/// `>= 0` for normal exit, `-signal` when terminated by a Unix signal.
pub(crate) fn status_exit_code(status: &ExitStatus) -> i32 {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .or_else(|| status.signal().map(|sig| -sig))
            .unwrap_or(-1)
    }
    #[cfg(not(unix))]
    {
        status.code().unwrap_or(-1)
    }
}
