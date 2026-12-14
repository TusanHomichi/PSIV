//! Host freshness verification, exclusive rebuild locking, and caching.

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use super::build::{HostBuild, build};
use super::error::HostBinaryError;
use super::fingerprint::{SourceFingerprint, display_path, source_fingerprint_with_root};
use super::launch::{FrameDumpRequest, HostInvocation};
use super::{HostConfig, LOCK_NAME, NO_REBUILD_ENV, OFF_VALUES};

/// Policy governing whether [`ensure`] may rebuild a missing or stale host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RebuildPolicy {
    /// Follow `PSIV_ORACLE_NO_REBUILD` in the process environment.
    #[default]
    FromEnv,
    /// Rebuild when missing or stale.
    Allow,
    /// Refuse to rebuild when missing or stale.
    Refuse,
}

impl RebuildPolicy {
    pub(crate) fn allows_rebuild(self) -> bool {
        match self {
            Self::FromEnv => rebuilding_allowed(),
            Self::Allow => true,
            Self::Refuse => false,
        }
    }
}

/// A verified host binary path whose reported `--build-id` matched the host
/// sources when resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostBinary {
    path: PathBuf,
    build_id: SourceFingerprint,
}

impl HostBinary {
    pub(crate) fn new(path: PathBuf, build_id: SourceFingerprint) -> Self {
        Self { path, build_id }
    }

    /// Path to the verified host executable.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Verified source fingerprint reported by `--build-id`.
    #[must_use]
    pub fn build_id(&self) -> &SourceFingerprint {
        &self.build_id
    }

    /// Consume the handle and return the executable path.
    #[must_use]
    pub fn into_path(self) -> PathBuf {
        self.path
    }

    /// Build a safe, argv-only frame-dump invocation bound to this verified host.
    pub fn prepare_frame_dump(
        &self,
        request: &FrameDumpRequest,
    ) -> Result<HostInvocation, HostBinaryError> {
        request.build_invocation(self)
    }
}

/// Lock file path beside `binary` (`<binary.parent>/.psiv_oracle.lock`).
#[must_use]
pub fn lock_path(binary: &Path) -> PathBuf {
    binary
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join(LOCK_NAME)
}

/// True unless `value` is one of [`OFF_VALUES`] (trimmed, ASCII case-insensitive).
#[must_use]
pub fn rebuilding_allowed_from_value(value: Option<&str>) -> bool {
    let Some(raw) = value else {
        return true;
    };
    let normalized = raw.trim().to_ascii_lowercase();
    !OFF_VALUES.contains(&normalized.as_str())
}

/// True unless `PSIV_ORACLE_NO_REBUILD` in the current process environment is
/// set to one of [`OFF_VALUES`].
#[must_use]
pub fn rebuilding_allowed() -> bool {
    let value = env::var(NO_REBUILD_ENV).ok();
    rebuilding_allowed_from_value(value.as_deref())
}

/// Ask `binary` for `--build-id`, returning `None` if it is missing, cannot be
/// started, exits non-zero, or emits empty / non-UTF-8 output.
#[must_use]
pub fn reported_build_id(binary: &Path) -> Option<String> {
    if !binary.exists() {
        return None;
    }
    let output = Command::new(binary).arg("--build-id").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Diagnostic sentence describing why `binary` is missing or stale relative to
/// `expected`.
#[must_use]
pub fn mismatch_message(
    binary: &Path,
    reported: Option<&str>,
    expected: &SourceFingerprint,
    repo_root: Option<&Path>,
) -> String {
    let shown = display_path(binary, repo_root);
    match reported {
        None => format!(
            "{shown} is missing, or does not report a build id (it was not built by psiv-oracle); the host sources hash to {expected}"
        ),
        Some(actual) => {
            format!("{shown} was built from {actual}, but the host sources hash to {expected}")
        }
    }
}

struct BuildLock {
    file: File,
}

impl BuildLock {
    fn acquire(path: &Path, repo_root: Option<&Path>) -> Result<Self, HostBinaryError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|source| HostBinaryError::Io {
                context: format!(
                    "creating lock directory {}",
                    display_path(parent, repo_root)
                ),
                source,
            })?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|source| HostBinaryError::Io {
                context: format!("opening lock file {}", display_path(path, repo_root)),
                source,
            })?;
        loop {
            match file.lock() {
                Ok(()) => return Ok(Self { file }),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(source) => {
                    return Err(HostBinaryError::Io {
                        context: format!("locking {}", display_path(path, repo_root)),
                        source,
                    });
                }
            }
        }
    }
}

impl Drop for BuildLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Return a verified host binary matching `config.host_dir`, rebuilding under
/// an exclusive lock beside `config.binary` if needed and permitted.
pub fn ensure(config: &HostConfig) -> Result<HostBinary, HostBinaryError> {
    let mut stderr = io::stderr();
    ensure_with_rebuild_and_log(config, build, &mut stderr)
}

pub(crate) fn ensure_with_rebuild_and_log<F, W>(
    config: &HostConfig,
    rebuild_fn: F,
    log: &mut W,
) -> Result<HostBinary, HostBinaryError>
where
    F: FnOnce(&HostConfig) -> Result<HostBuild, HostBinaryError>,
    W: Write,
{
    let root = config.repo_root.as_deref();
    let want = source_fingerprint_with_root(&config.host_dir, root)?;
    let reported = reported_build_id(&config.binary);
    if reported.as_deref() == Some(want.as_str()) {
        return Ok(HostBinary::new(config.binary.clone(), want));
    }

    let problem = mismatch_message(&config.binary, reported.as_deref(), &want, root);
    if !config.rebuild.allows_rebuild() {
        return Err(HostBinaryError::StaleHost {
            binary: display_path(&config.binary, root),
            reported,
            expected: want,
            problem,
        });
    }

    let lock_file = lock_path(&config.binary);
    {
        let _guard = BuildLock::acquire(&lock_file, root)?;
        // Concurrent waiters re-check after acquiring the lock so only the
        // first builder compiles the host.
        if reported_build_id(&config.binary).as_deref() != Some(want.as_str()) {
            let _ = writeln!(log, "oracle: rebuilding the host; {problem}");
            let built = rebuild_fn(config)?;
            let _ = writeln!(log, "{}", built.summary(root));
        }
    }

    if reported_build_id(&config.binary).as_deref() != Some(want.as_str()) {
        return Err(HostBinaryError::StillStaleAfterRebuild {
            binary: display_path(&config.binary, root),
            expected: want,
        });
    }
    Ok(HostBinary::new(config.binary.clone(), want))
}

/// Ensure the repository's default host binary (`oracle/bin/psiv_oracle` from
/// `oracle/host`).
pub fn ensure_default() -> Result<HostBinary, HostBinaryError> {
    ensure(&HostConfig::default_repo())
}

static ENSURED: Mutex<Option<HostBinary>> = Mutex::new(None);

/// [`ensure_default`] checked once per process and cached on success so loops
/// do not re-hash sources and re-probe `--build-id` on every iteration.
pub fn ensure_once() -> Result<HostBinary, HostBinaryError> {
    let mut cached = ENSURED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(host) = cached.as_ref() {
        return Ok(host.clone());
    }
    let host = ensure_default()?;
    *cached = Some(host.clone());
    Ok(host)
}
