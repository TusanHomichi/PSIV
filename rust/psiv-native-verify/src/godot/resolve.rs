//! Godot executable discovery (`PSIV_GODOT` / `PATH`), flake runtime-env
//! lookup, and pinned-version validation (`check` / `resolve` / `require`).

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use super::probe::{VersionProbeError, VersionProbeOutput, is_executable_file, probe_version};
use super::version::{ReportedVersion, reported_version, required_version, same_version};
use super::{ENV, GodotError, LINUX_RUNTIME_ENV_RELATIVE, VERSION_FILE};

/// Isolated environment snapshot used for Godot discovery (`PSIV_GODOT`,
/// `PATH`, `HOME`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GodotEnv {
    vars: BTreeMap<String, String>,
}

impl GodotEnv {
    /// Empty environment with no variables set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot the current process environment.
    #[must_use]
    pub fn from_process() -> Self {
        Self {
            vars: std::env::vars().collect(),
        }
    }

    /// Wrap an existing variable map.
    #[must_use]
    pub fn from_map(vars: BTreeMap<String, String>) -> Self {
        Self { vars }
    }

    /// Construct from an iterator of `(key, value)` pairs.
    #[must_use]
    pub fn from_pairs<K, V>(pairs: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: Into<String>,
        V: Into<String>,
    {
        Self {
            vars: pairs
                .into_iter()
                .map(|(key, value)| (key.into(), value.into()))
                .collect(),
        }
    }

    /// Insert or replace `key` with `value`.
    #[must_use]
    pub fn with_var(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.vars.insert(key.into(), value.into());
        self
    }

    /// Set `PSIV_GODOT`.
    #[must_use]
    pub fn with_godot(self, value: impl Into<String>) -> Self {
        self.with_var(ENV, value)
    }

    /// Set `PATH`.
    #[must_use]
    pub fn with_path(self, value: impl Into<String>) -> Self {
        self.with_var("PATH", value)
    }

    /// Set `HOME` (used for leading `~` expansion in `PSIV_GODOT`).
    #[must_use]
    pub fn with_home(self, value: impl Into<String>) -> Self {
        self.with_var("HOME", value)
    }

    /// Look up `key`.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.vars.get(key).map(String::as_str)
    }

    /// Value of `PSIV_GODOT`, if present.
    #[must_use]
    pub fn psiv_godot(&self) -> Option<&str> {
        self.get(ENV)
    }

    /// Value of `PATH`, if present.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        self.get("PATH")
    }

    /// Value of `HOME`, if present.
    #[must_use]
    pub fn home(&self) -> Option<&str> {
        self.get("HOME")
    }
}

impl From<BTreeMap<String, String>> for GodotEnv {
    fn from(vars: BTreeMap<String, String>) -> Self {
        Self::from_map(vars)
    }
}

/// A Godot executable that has passed [`check`] or [`resolve`].
///
/// Fields are private so callers cannot construct an unverified handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GodotExecutable {
    path: PathBuf,
    reported: ReportedVersion,
}

impl GodotExecutable {
    /// Executable path as resolved.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Parsed version and build status returned by `<path> --version`.
    #[must_use]
    pub fn reported(&self) -> &ReportedVersion {
        &self.reported
    }

    /// Leading numeric version string reported by Godot.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.reported.version
    }

    /// Build status reported by Godot (`"stable"` for validated executables).
    #[must_use]
    pub fn status(&self) -> &str {
        &self.reported.status
    }
}

impl AsRef<Path> for GodotExecutable {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl fmt::Display for GodotExecutable {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.path.display())
    }
}

fn expand_tilde(raw: &str, home: Option<&str>) -> PathBuf {
    let Some(home_dir) = home.filter(|value| !value.is_empty()) else {
        return PathBuf::from(raw);
    };
    if raw == "~" {
        return PathBuf::from(home_dir);
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        let trimmed = rest.trim_start_matches('/');
        if trimmed.is_empty() {
            return PathBuf::from(home_dir);
        }
        return Path::new(home_dir).join(trimmed);
    }
    PathBuf::from(raw)
}

/// Locate an executable named `program` inside `path_var` (a `PATH`-style list).
///
/// Returns `None` when `path_var` is `None` or empty, and skips directories or
/// non-executable entries just as `shutil.which` does.
#[must_use]
pub fn find_on_path(program: &str, path_var: Option<&str>) -> Option<PathBuf> {
    let path_str = path_var.filter(|value| !value.is_empty())?;
    for dir in std::env::split_paths(path_str) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(program);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Find the Godot executable named by `PSIV_GODOT` (if non-empty), else `godot`
/// on `PATH`, without running `--version`.
#[must_use]
pub fn find(env: &GodotEnv) -> Option<PathBuf> {
    find_with(env, find_on_path)
}

/// Find the Godot executable using a caller-supplied `which` lookup for `PATH`.
#[must_use]
pub fn find_with<F>(env: &GodotEnv, mut which: F) -> Option<PathBuf>
where
    F: FnMut(&str, Option<&str>) -> Option<PathBuf>,
{
    if let Some(named) = env.psiv_godot().filter(|value| !value.is_empty()) {
        return Some(expand_tilde(named, env.home()));
    }
    which("godot", env.path())
}

/// Sibling `share/godot-runtime-env.json` beside `executable`'s resolved
/// package root, if that file exists.
#[must_use]
pub fn linux_runtime_env_file_for_executable(executable: &Path) -> Option<PathBuf> {
    let resolved = fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
    let candidate = resolved
        .parent()?
        .parent()?
        .join(LINUX_RUNTIME_ENV_RELATIVE);
    candidate.is_file().then_some(candidate)
}

/// Sibling `share/godot-runtime-env.json` beside the discovered Godot wrapper,
/// if any.
#[must_use]
pub fn linux_runtime_env_file(env: &GodotEnv) -> Option<PathBuf> {
    linux_runtime_env_file_with(env, find_on_path)
}

/// Sibling `share/godot-runtime-env.json` using a caller-supplied `which` hook.
#[must_use]
pub fn linux_runtime_env_file_with<F>(env: &GodotEnv, which: F) -> Option<PathBuf>
where
    F: FnMut(&str, Option<&str>) -> Option<PathBuf>,
{
    let found = find_with(env, which)?;
    linux_runtime_env_file_for_executable(&found)
}

fn format_exit_code(code: Option<i32>) -> String {
    code.map_or_else(|| "unknown".to_owned(), |value| value.to_string())
}

/// Verify that `path` is an executable file reporting the stable version pinned
/// in `version_file`.
pub fn check(path: Option<&Path>, version_file: &Path) -> Result<GodotExecutable, GodotError> {
    check_with_probe(path, version_file, probe_version)
}

/// Verify `path` against `version_file` using a caller-supplied `--version`
/// probe (for deterministic timeout, signal, and spawn-error testing).
pub fn check_with_probe<F>(
    path: Option<&Path>,
    version_file: &Path,
    mut probe: F,
) -> Result<GodotExecutable, GodotError>
where
    F: FnMut(&Path) -> Result<VersionProbeOutput, VersionProbeError>,
{
    let required = required_version(version_file)?;
    let Some(path) = path else {
        return Err(GodotError::new(format!(
            "no Godot: set {ENV} to the Godot {required} executable, or put it on PATH as `godot`"
        )));
    };
    if !is_executable_file(path) {
        return Err(GodotError::new(format!(
            "{} is not an executable file ({ENV}, or `godot` on PATH)",
            path.display()
        )));
    }
    let output = probe(path).map_err(|error| {
        GodotError::new(format!("cannot run {} --version: {error}", path.display()))
    })?;
    let reported = reported_version(&output.stdout);
    let (Some(reported), true) = (reported, output.exit_code == Some(0)) else {
        let code = format_exit_code(output.exit_code);
        return Err(GodotError::new(format!(
            "{} --version reported no version (exit {code})",
            path.display()
        )));
    };
    let version_file_name = version_file.file_name().map_or_else(
        || VERSION_FILE.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    if !reported.is_stable() {
        return Err(GodotError::new(format!(
            "{} is Godot {} {}; PSIV needs the stable {required} release ({version_file_name})",
            path.display(),
            reported.version,
            reported.status_label()
        )));
    }
    if !same_version(&reported.version, required.as_str()) {
        return Err(GodotError::new(format!(
            "{} is Godot {}; PSIV needs {required} ({version_file_name})",
            path.display(),
            reported.version
        )));
    }
    Ok(GodotExecutable {
        path: path.to_path_buf(),
        reported,
    })
}

/// Find and validate the pinned Godot executable from `env` and `version_file`.
pub fn resolve(env: &GodotEnv, version_file: &Path) -> Result<GodotExecutable, GodotError> {
    resolve_with(env, version_file, find_on_path, probe_version)
}

/// Find and validate the pinned Godot executable with injectable `which` and
/// `--version` probe hooks.
pub fn resolve_with<W, P>(
    env: &GodotEnv,
    version_file: &Path,
    which: W,
    probe: P,
) -> Result<GodotExecutable, GodotError>
where
    W: FnMut(&str, Option<&str>) -> Option<PathBuf>,
    P: FnMut(&Path) -> Result<VersionProbeOutput, VersionProbeError>,
{
    let found = find_with(env, which);
    check_with_probe(found.as_deref(), version_file, probe)
}

/// Early launcher check: verify the pinned Godot resolves without returning it.
pub fn require(env: &GodotEnv, version_file: &Path) -> Result<(), GodotError> {
    let _ = resolve(env, version_file)?;
    Ok(())
}
