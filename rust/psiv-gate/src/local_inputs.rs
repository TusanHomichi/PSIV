//! Link the main checkout's local inputs into a worktree, with `runtime-pack`
//! built once per builder and shared across worktrees.
//!
//! Identify each build by its Git inputs, ROM hash and builder. An entry
//! stays locked through the private snapshot, build, freeze and atomic
//! publication. Pruning tries the same lock before removing old entries.

mod build;
mod cli;
mod fs_ops;
mod key_format;

pub(crate) use fs_ops::lock_file;
pub(crate) use key_format::sha256_bytes;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;

pub use build::{
    build_with_lock, build_with_lock_options, main_checkout, snapshot, snapshot_trees,
};
pub use cli::{run_cli, run_cli_in, usage};

/// Command exit codes.
pub const EXIT_OK: u8 = 0;
pub const EXIT_FAILED: u8 = 1;
pub const EXIT_REFUSED: u8 = 2;

/// Every local input a worktree links from the main checkout.
pub const LINKED_INPUTS: &[&str] = &[
    "runtime-pack",
    "reference",
    "saves",
    "build",
    "roms",
    "oracle/gpgx-src",
    "oracle/core",
    "oracle/bin",
    "oracle/frames",
    "oracle/states",
    "oracle/layouts",
    "oracle/logs",
    "Phantasy Star IV (USA).md",
];

/// Ignored files inside tracked directories, linked one by one.
pub const LINKED_INPUT_GLOBS: &[&str] = &["oracle/fixtures/battle_animation_art/*.png"];

/// Retail ROM filename expected in the main checkout.
pub const ROM_NAME: &str = "Phantasy Star IV (USA).md";

/// Heavy-run lock path override, matching `psiv-gate lock`.
pub const HEAVY_LOCK_ENV: &str = "PSIV_HEAVY_LOCK";

/// Bumped when what goes into a cache key changes.
pub const KEY_FORMAT: u32 = 3;

/// Where Cargo builds `psiv-pack` for the cache: inside the build's own
/// snapshot, so no other build shares artifacts with it.
pub const CARGO_TARGET: &str = "cargo-target";

/// Where cached entries live under the main checkout.
pub const CACHE_DIR: &str = "build/inputs";

/// Seconds between "still waiting" lines while another job builds an entry.
pub const WAIT_REPORT_S: u64 = 60;

/// An entry not linked for this long is removed after the next build.
pub const PRUNE_AFTER_S: u64 = 3 * 24 * 3600;

/// Timestamp file touched under the entry lock on every build or reuse.
pub const USED_FILE: &str = "used";

/// JSON key receipt written into every cached entry before atomic rename.
pub const KEY_FILE: &str = "key.json";

/// How many times a job retries when its inputs changed while waiting on a lock.
pub const ATTEMPTS: usize = 3;

/// One cached input definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub name: &'static str,
    pub trees: &'static [&'static str],
    pub lock_class: &'static str,
    pub command: &'static [&'static str],
    pub copies: &'static [&'static str],
}

/// What each cached input is built from and by.
pub const ENTRIES: &[Entry] = &[Entry {
    name: "runtime-pack",
    trees: &[
        "oracle/fixtures",
        "rust/Cargo.lock",
        "rust/Cargo.toml",
        "rust/psiv-core",
        "rust/psiv-data",
        "rust/psiv-pack",
        "rust/psiv-runtime",
    ],
    lock_class: "build",
    command: &[
        "cargo",
        "run",
        "--release",
        "--locked",
        "--quiet",
        "--manifest-path",
        "rust/Cargo.toml",
        "-p",
        "psiv-pack",
        "--",
        "{rom}",
        "{output}",
    ],
    copies: &["oracle/fixtures", "rust"],
}];

/// Canonical cache identity for format 3.
///
/// Field declaration order MUST remain strictly alphabetical (`format`,
/// `input`, `rom_sha256`, `trees`) so `serde_json` matches Python's
/// `json.dumps(..., sort_keys=True)` byte-for-byte.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EntryKey {
    pub format: u32,
    pub input: String,
    pub rom_sha256: String,
    pub trees: BTreeMap<String, String>,
}

impl EntryKey {
    /// Compact JSON matching Python's `json.dumps(key, sort_keys=True)`.
    #[must_use]
    pub fn to_compact_json(&self) -> String {
        key_format::format_python_compact(self)
    }

    /// Pretty JSON matching Python's `json.dumps(key, indent=2, sort_keys=True)`.
    #[must_use]
    pub fn to_pretty_json(&self) -> String {
        key_format::format_python_pretty(self)
    }

    /// 24-hex-character SHA-256 digest of the canonical key JSON.
    #[must_use]
    pub fn digest(&self) -> String {
        key_digest(self)
    }
}

impl Entry {
    /// The Git object id of each keyed path at the worktree's `HEAD`.
    pub fn trees_at(&self, worktree: &Path) -> Result<BTreeMap<String, String>, Error> {
        let mut out = BTreeMap::new();
        for &tree in self.trees {
            let spec = format!("HEAD:{tree}");
            let id = build::git(worktree, &["rev-parse", &spec], None)?;
            out.insert(tree.to_owned(), id);
        }
        Ok(out)
    }

    /// Build the cache key from `trees` and `rom`'s SHA-256.
    pub fn key(&self, trees: BTreeMap<String, String>, rom: &Path) -> Result<EntryKey, Error> {
        let rom_sha256 = key_format::sha256_file(rom)?;
        Ok(EntryKey {
            format: KEY_FORMAT,
            input: self.name.to_owned(),
            rom_sha256,
            trees,
        })
    }
}

/// The 24-hex-character SHA-256 digest of `key`, matching Python byte-for-byte.
#[must_use]
pub fn key_digest(key: &EntryKey) -> String {
    let compact = key.to_compact_json();
    let full = key_format::sha256_bytes(compact.as_bytes());
    full[..24].to_owned()
}

/// Errors produced by `local_inputs` operations, preserving exit code semantics.
#[derive(Debug)]
pub enum Error {
    /// Nothing was linked (exit code 2).
    Refused(String),
    /// A build ran and nothing was cached (exit code 1).
    BuildFailed(String),
    /// The external build command exited non-zero (exit code 1).
    BuildExited { code: i32 },
    /// Underlying filesystem or process I/O error (exit code 1).
    Io(io::Error),
}

impl Error {
    /// CLI exit code.
    #[must_use]
    pub const fn exit_code(&self) -> u8 {
        match self {
            Self::Refused(_) => EXIT_REFUSED,
            Self::BuildFailed(_) | Self::BuildExited { .. } | Self::Io(_) => EXIT_FAILED,
        }
    }

    /// Single-line diagnostic for the CLI.
    #[must_use]
    pub fn cli_message(&self) -> String {
        match self {
            Self::Refused(msg) => format!("local inputs: refused: {msg}"),
            Self::BuildExited { code } => format!(
                "local inputs: the build exited {code}; its output is above, and nothing was cached"
            ),
            Self::BuildFailed(msg) => format!("local inputs: {msg}"),
            Self::Io(err) => format!("local inputs: {err}"),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(msg) | Self::BuildFailed(msg) => f.write_str(msg),
            Self::BuildExited { code } => write!(f, "build exited with status {code}"),
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Callback receiving informational progress lines (without the `local inputs: ` prefix).
pub type Reporter = Arc<dyn Fn(&str) + Send + Sync>;

/// Test/diagnostic hook invoked immediately before blocking lock acquisition.
pub type BeforeLockHook = Arc<dyn Fn(&Path, &str) + Send + Sync>;

/// Test/diagnostic hook invoked immediately before non-blocking lock acquisition.
pub type BeforeTryLockHook = Arc<dyn Fn(&Path) + Send + Sync>;

/// Configuration for [`build_with_lock_options`].
#[derive(Debug, Clone)]
pub struct BuildOptions {
    /// Path (relative to the snapshot `source`, or absolute) for `CARGO_TARGET_DIR`.
    pub cargo_target: PathBuf,
    /// Caller's working directory used to resolve a relative `PSIV_HEAVY_LOCK`
    /// override. Defaults to `std::env::current_dir()`.
    pub caller_cwd: Option<PathBuf>,
    /// Override for `PSIV_HEAVY_LOCK`:
    /// - `None`: read from the current process environment.
    /// - `Some(None)`: treat as unset.
    /// - `Some(Some(value))`: treat as set to `value`.
    pub heavy_lock_env: Option<Option<OsString>>,
    /// Extra environment overrides (`Some(v)` sets, `None` removes) applied to
    /// the build subprocesses.
    pub extra_env: Vec<(OsString, Option<OsString>)>,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            cargo_target: PathBuf::from(CARGO_TARGET),
            caller_cwd: None,
            heavy_lock_env: None,
            extra_env: Vec::new(),
        }
    }
}

/// Configuration for [`link_with`] and [`ensure_entry`].
#[derive(Clone)]
pub struct LinkOptions {
    /// Positive interval between cache contention notices.
    pub wait_report: Duration,
    pub prune_after: Duration,
    pub build_options: BuildOptions,
    pub reporter: Option<Reporter>,
    pub on_before_lock: Option<BeforeLockHook>,
    pub on_before_try_lock: Option<BeforeTryLockHook>,
}

impl Default for LinkOptions {
    fn default() -> Self {
        Self {
            wait_report: Duration::from_secs(WAIT_REPORT_S),
            prune_after: Duration::from_secs(PRUNE_AFTER_S),
            build_options: BuildOptions::default(),
            reporter: None,
            on_before_lock: None,
            on_before_try_lock: None,
        }
    }
}

impl fmt::Debug for LinkOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LinkOptions")
            .field("wait_report", &self.wait_report)
            .field("prune_after", &self.prune_after)
            .field("build_options", &self.build_options)
            .finish_non_exhaustive()
    }
}

/// Configuration for [`prune_with`] and [`prune_worktree`].
#[derive(Clone)]
pub struct PruneOptions {
    pub keep: Option<PathBuf>,
    pub now: Option<SystemTime>,
    pub prune_after: Duration,
    pub reporter: Option<Reporter>,
    pub on_before_try_lock: Option<BeforeTryLockHook>,
}

impl Default for PruneOptions {
    fn default() -> Self {
        Self {
            keep: None,
            now: None,
            prune_after: Duration::from_secs(PRUNE_AFTER_S),
            reporter: None,
            on_before_try_lock: None,
        }
    }
}

impl fmt::Debug for PruneOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PruneOptions")
            .field("keep", &self.keep)
            .field("now", &self.now)
            .field("prune_after", &self.prune_after)
            .finish_non_exhaustive()
    }
}

fn say(reporter: Option<&Reporter>, message: &str) {
    if let Some(report) = reporter {
        report(message);
    } else {
        let mut stdout = io::stdout().lock();
        let _ = writeln!(stdout, "local inputs: {message}");
        let _ = stdout.flush();
    }
}

struct StagingCleanup {
    path: PathBuf,
    armed: bool,
}

impl StagingCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagingCleanup {
    fn drop(&mut self) {
        if self.armed {
            let _ = crate::cleanup::remove_tree(&self.path);
        }
    }
}

fn validate_entry_name(name: &str) -> Result<(), Error> {
    if name.is_empty()
        || name.starts_with('.')
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.contains('.')
    {
        return Err(Error::BuildFailed(format!(
            "invalid cache entry name {name:?}"
        )));
    }
    Ok(())
}

struct BuildRequest<'a> {
    entry: &'a Entry,
    worktree: &'a Path,
    cache: &'a Path,
    rom: &'a Path,
    key: &'a EntryKey,
    directory: &'a Path,
}

fn build_entry<F>(req: &BuildRequest<'_>, options: &LinkOptions, build: &F) -> Result<(), Error>
where
    F: Fn(&Entry, &Path, &Path, &Path) -> Result<(), Error>,
{
    let &BuildRequest {
        entry,
        worktree,
        cache,
        rom,
        key,
        directory,
    } = req;
    if directory.parent() != Some(cache) {
        return Err(Error::BuildFailed(format!(
            "refusing to stage outside cache directory: {}",
            directory.display()
        )));
    }
    let dir_name = directory
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::other(format!("invalid cache path {}", directory.display())))?;
    let staging = cache.join(format!(".{dir_name}.build-{}", std::process::id()));
    if staging.parent() != Some(cache) {
        return Err(Error::BuildFailed(format!(
            "refusing to stage outside cache directory: {}",
            staging.display()
        )));
    }
    match fs::symlink_metadata(&staging) {
        Ok(meta) => {
            let euid = nix::unistd::geteuid().as_raw();
            fs_ops::check_owner_uid(&staging, meta.uid(), euid).map_err(|err| {
                Error::BuildFailed(format!(
                    "refusing to replace staging path {}: {err}",
                    staging.display()
                ))
            })?;
            crate::cleanup::remove_tree(&staging)?;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(Error::Io(err)),
    }
    fs_ops::create_private_dir(&staging)?;
    let mut cleanup = StagingCleanup::new(staging.clone());

    let started = Instant::now();
    say(
        options.reporter.as_ref(),
        &format!("{}: building {dir_name} for this commit", entry.name),
    );

    let source = staging.join("source");
    let copy_ids = snapshot_trees(entry, worktree, &key.trees)?;
    snapshot(worktree, &copy_ids, rom, &source)?;
    if entry.key(key.trees.clone(), &source.join(ROM_NAME))? != *key {
        return Err(Error::BuildFailed(format!(
            "{}: its inputs changed while they were copied, so nothing was cached; run this again",
            entry.name
        )));
    }
    build(entry, worktree, &source, &staging.join(entry.name))?;
    // Remove the snapshot (including the copied private ROM) before writing
    // `key.json`, freezing, and publishing the cache entry.
    crate::cleanup::remove_tree(&source)?;
    crate::supervise::check_stop()?;
    fs_ops::freeze_new_payload(&staging, entry.name).map_err(|err| {
        Error::BuildFailed(format!("{}: invalid build output: {err}", entry.name))
    })?;
    fs_ops::write_frozen_key(
        &staging.join(KEY_FILE),
        format!("{}\n", key.to_pretty_json()).as_bytes(),
    )?;
    fs_ops::enforce_private_dir_mode(&staging)?;
    crate::supervise::check_stop()?;
    fs::rename(&staging, directory)?;
    cleanup.disarm();

    say(
        options.reporter.as_ref(),
        &format!(
            "{}: built {dir_name} in {}",
            entry.name,
            fs_ops::format_duration(started.elapsed())
        ),
    );
    Ok(())
}

/// Ensure the cache entry for `entry` at `worktree`'s `HEAD` exists and record
/// its use under the per-entry flock.
pub fn ensure_entry<F>(
    entry: &Entry,
    worktree: &Path,
    cache: &Path,
    rom: &Path,
    options: &LinkOptions,
    build: F,
) -> Result<PathBuf, Error>
where
    F: Fn(&Entry, &Path, &Path, &Path) -> Result<(), Error>,
{
    validate_entry_name(entry.name)?;
    fs_ops::ensure_private_dir(cache).map_err(|err| {
        Error::BuildFailed(format!(
            "cannot prepare cache directory {}: {err}",
            cache.display()
        ))
    })?;
    let reporter_fn = |msg: &str| say(options.reporter.as_ref(), msg);

    for _ in 0..ATTEMPTS {
        let trees = entry.trees_at(worktree)?;
        let key = entry.key(trees, rom)?;
        let label = format!("{}-{}", entry.name, key_digest(&key));
        let directory = cache.join(&label);
        let lock_path = cache.join(format!(".{label}.lock"));

        if let Some(hook) = &options.on_before_lock {
            hook(&lock_path, &label);
        }
        let _lock = fs_ops::lock_file(&lock_path, &label, options.wait_report, &reporter_fn)?;

        // Re-validate while holding the entry lock: the worktree may have
        // changed while we waited.
        build::refuse_dirty(worktree, entry.trees)?;
        let current_trees = entry.trees_at(worktree)?;
        if entry.key(current_trees, rom)? != key {
            say(
                options.reporter.as_ref(),
                &format!(
                    "{}: its inputs changed while waiting for {label}; looking again",
                    entry.name
                ),
            );
            continue;
        }

        match fs::symlink_metadata(&directory) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(Error::BuildFailed(format!(
                        "{}: refusing to reuse symlinked cache entry {}",
                        entry.name,
                        directory.display()
                    )));
                }
                if !meta.is_dir() {
                    return Err(Error::BuildFailed(format!(
                        "{}: refusing to reuse non-directory cache entry {}",
                        entry.name,
                        directory.display()
                    )));
                }
                fs_ops::validate_existing_cache_entry(
                    &directory,
                    entry.name,
                    &format!("{}\n", key.to_pretty_json()),
                )
                .map_err(|err| {
                    Error::BuildFailed(format!(
                        "{}: refusing to reuse invalid cache entry {}: {err}",
                        entry.name,
                        directory.display()
                    ))
                })?;
                say(
                    options.reporter.as_ref(),
                    &format!("{}: reusing {label}", entry.name),
                );
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                build_entry(
                    &BuildRequest {
                        entry,
                        worktree,
                        cache,
                        rom,
                        key: &key,
                        directory: &directory,
                    },
                    options,
                    &build,
                )?;
                let prune_opts = PruneOptions {
                    keep: Some(directory.clone()),
                    now: None,
                    prune_after: options.prune_after,
                    reporter: options.reporter.clone(),
                    on_before_try_lock: options.on_before_try_lock.clone(),
                };
                let _ = prune_with(cache, &prune_opts)?;
            }
            Err(err) => return Err(Error::Io(err)),
        }
        crate::supervise::check_stop()?;
        fs_ops::touch_file(&directory.join(USED_FILE))?;
        return Ok(directory);
    }

    Err(Error::BuildFailed(format!(
        "{}: its inputs changed {ATTEMPTS} times while waiting; nothing was linked",
        entry.name
    )))
}

fn last_use(entry: &Path) -> Option<SystemTime> {
    let used = entry.join(USED_FILE);
    if let Ok(meta) = fs::symlink_metadata(&used)
        && !meta.file_type().is_symlink()
        && meta.file_type().is_file()
        && let Ok(modified) = meta.modified()
    {
        return Some(modified);
    }
    if let Ok(meta) = fs::symlink_metadata(entry)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
        && let Ok(modified) = meta.modified()
    {
        return Some(modified);
    }
    None
}

/// Remove entries unused for `PRUNE_AFTER_S` and abandoned staging directories,
/// returning their directory names.
pub fn prune(
    cache: &Path,
    keep: Option<&Path>,
    now: Option<SystemTime>,
) -> Result<Vec<String>, Error> {
    let options = PruneOptions {
        keep: keep.map(Path::to_path_buf),
        now,
        ..PruneOptions::default()
    };
    prune_with(cache, &options)
}

/// Same as [`prune`], with explicit [`PruneOptions`].
pub fn prune_with(cache: &Path, options: &PruneOptions) -> Result<Vec<String>, Error> {
    let clean_cache: PathBuf = cache.components().collect();
    let euid = nix::unistd::geteuid().as_raw();
    match fs::symlink_metadata(&clean_cache) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(Error::BuildFailed(format!(
                    "refusing to prune symlinked cache directory {}",
                    cache.display()
                )));
            }
            if !meta.is_dir() {
                return Err(Error::BuildFailed(format!(
                    "refusing to prune non-directory cache path {}",
                    cache.display()
                )));
            }
            fs_ops::check_owner_uid(&clean_cache, meta.uid(), euid).map_err(|err| {
                Error::BuildFailed(format!(
                    "refusing to prune cache directory {}: {err}",
                    cache.display()
                ))
            })?;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(Error::Io(err)),
    }

    let entries = match fs::read_dir(&clean_cache) {
        Ok(read) => read,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(Error::Io(err)),
    };

    let now = options.now.unwrap_or_else(SystemTime::now);
    let mut paths: Vec<PathBuf> = Vec::new();
    for entry in entries {
        crate::supervise::check_stop()?;
        paths.push(entry?.path());
    }
    paths.sort();

    let keep_resolved = options
        .keep
        .as_deref()
        .and_then(|k| fs_ops::resolve_path(k).ok());
    let mut removed = Vec::new();
    for path in paths {
        crate::supervise::check_stop()?;
        if options.keep.as_deref() == Some(path.as_path()) {
            continue;
        }
        if let Some(keep_res) = keep_resolved.as_deref()
            && fs_ops::resolve_path(&path).ok().as_deref() == Some(keep_res)
        {
            continue;
        }
        let is_owned_dir = fs::symlink_metadata(&path).is_ok_and(|meta| {
            !meta.file_type().is_symlink() && meta.is_dir() && meta.uid() == euid
        });
        if !is_owned_dir {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        let label = if name.starts_with('.') {
            let Some(owned_label) = fs_ops::owned_dot_dir_label(&name) else {
                continue;
            };
            owned_label
        } else {
            let Some(owned_label) = fs_ops::owned_cache_dir_label(&name) else {
                continue;
            };
            if !fs_ops::is_owned_cache_entry(&path, KEY_FILE, euid) {
                continue;
            }
            owned_label
        };
        let lock_path = clean_cache.join(format!(".{label}.lock"));
        if let Some(hook) = &options.on_before_try_lock {
            hook(&lock_path);
        }
        crate::supervise::check_stop()?;
        let Some(_lock) = fs_ops::try_lock_file(&lock_path) else {
            continue;
        };

        crate::supervise::check_stop()?;
        let result: io::Result<bool> = (|| {
            // Re-verify under the entry lock that `path` is still an owned real
            // directory (never follow or delete a symlink target or unowned dir).
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() != euid {
                return Ok(false);
            }
            let doomed = if name.starts_with('.') {
                path.clone()
            } else {
                if !fs_ops::is_owned_cache_entry(&path, KEY_FILE, euid) {
                    return Ok(false);
                }
                let Some(last) = last_use(&path) else {
                    return Ok(false);
                };
                let age = now.duration_since(last).unwrap_or(Duration::ZERO);
                if age < options.prune_after {
                    return Ok(false);
                }
                let target = clean_cache.join(format!(".{label}.removing-{}", std::process::id()));
                if fs_ops::lexists(&target) {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        format!("removal target {} already exists", target.display()),
                    ));
                }
                fs::rename(&path, &target)?;
                target
            };
            crate::cleanup::remove_tree(&doomed)?;
            Ok(true)
        })();

        match result {
            Ok(true) => removed.push(name),
            Ok(false) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                say(
                    options.reporter.as_ref(),
                    &format!("could not remove {name} ({err}); the next prune tries again"),
                );
            }
        }
    }

    crate::supervise::check_stop()?;
    let days = options.prune_after.as_secs() / 86_400;
    for name in &removed {
        say(
            options.reporter.as_ref(),
            &format!("removed {name}, unused for {days} days or abandoned"),
        );
    }
    Ok(removed)
}

/// Prune the shared cache (`<main>/build/inputs`) for the repository containing
/// `worktree` (may be called from either a linked worktree or the main checkout).
pub fn prune_worktree(worktree: &Path, options: &PruneOptions) -> Result<Vec<String>, Error> {
    let main = main_checkout(worktree)?;
    let cache = main.join(CACHE_DIR);
    fs_ops::verify_existing_dir_chain(&main, Path::new(CACHE_DIR)).map_err(|err| {
        Error::BuildFailed(format!("invalid cache path {}: {err}", cache.display()))
    })?;
    prune_with(&cache, options)
}

/// Link the main checkout's local inputs into `worktree`, building missing
/// cached entries with [`build_with_lock`].
pub fn link(worktree: &Path) -> Result<(), Error> {
    let options = LinkOptions::default();
    link_with(worktree, &options, |entry, wt, source, output| {
        build_with_lock_options(entry, wt, source, output, &options.build_options)
    })
}

/// Link the main checkout's local inputs into `worktree` with explicit options
/// and an injectable build callback.
pub fn link_with<F>(worktree: &Path, options: &LinkOptions, build: F) -> Result<(), Error>
where
    F: Fn(&Entry, &Path, &Path, &Path) -> Result<(), Error>,
{
    let toplevel = build::git(worktree, &["rev-parse", "--show-toplevel"], None)?;
    let worktree = fs_ops::resolve_path(Path::new(&toplevel))?;
    let main = main_checkout(&worktree)?;
    if fs_ops::resolve_path(&main)? == worktree {
        return Err(Error::Refused(
            "this is the main checkout, which keeps its own local inputs; run this from a worktree"
                .to_owned(),
        ));
    }

    let rom = main.join(ROM_NAME);
    if !rom.is_file() {
        return Err(Error::Refused(format!(
            "the main checkout has no ROM ({ROM_NAME}); runtime-pack cannot be built"
        )));
    }

    let all_trees: Vec<&str> = ENTRIES
        .iter()
        .flat_map(|entry| entry.trees.iter().copied())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    build::refuse_dirty(&worktree, &all_trees)?;

    let cache = main.join(CACHE_DIR);
    fs_ops::verify_existing_dir_chain(&main, Path::new(CACHE_DIR)).map_err(|err| {
        Error::BuildFailed(format!("invalid cache path {}: {err}", cache.display()))
    })?;

    let cached: BTreeSet<&str> = ENTRIES.iter().map(|entry| entry.name).collect();
    let mut direct_links: Vec<(&str, PathBuf)> = Vec::new();
    for &relative in LINKED_INPUTS {
        let source = main.join(relative);
        if cached.contains(relative) || !fs_ops::lexists(&source) {
            continue;
        }
        fs_ops::verify_link_parent_dirs(&worktree, Path::new(relative))
            .map_err(|err| Error::Refused(err.to_string()))?;
        direct_links.push((relative, source));
    }

    let mut glob_groups: Vec<(&str, Vec<(PathBuf, PathBuf)>)> = Vec::new();
    for &pattern in LINKED_INPUT_GLOBS {
        let sources = fs_ops::glob_paths(&main, pattern)?;
        let mut pairs = Vec::with_capacity(sources.len());
        for source in sources {
            let rel = source
                .strip_prefix(&main)
                .map_err(io::Error::other)?
                .to_path_buf();
            fs_ops::verify_link_parent_dirs(&worktree, &rel)
                .map_err(|err| Error::Refused(err.to_string()))?;
            pairs.push((rel, source));
        }
        glob_groups.push((pattern, pairs));
    }

    for entry in ENTRIES {
        fs_ops::verify_link_parent_dirs(&worktree, Path::new(entry.name))
            .map_err(|err| Error::Refused(err.to_string()))?;
    }

    for (relative, source) in direct_links {
        crate::supervise::check_stop()?;
        if fs_ops::symlink_entry(&worktree, Path::new(relative), &source, false)? {
            say(
                options.reporter.as_ref(),
                &format!("{relative}: linked from the main checkout"),
            );
        } else {
            say(
                options.reporter.as_ref(),
                &format!("{relative}: kept this worktree's own"),
            );
        }
    }

    for (pattern, pairs) in glob_groups {
        let mut own = 0usize;
        for (rel, source) in &pairs {
            crate::supervise::check_stop()?;
            if !fs_ops::symlink_entry(&worktree, rel, source, false)? {
                own += 1;
            }
        }
        if !pairs.is_empty() {
            let linked = pairs.len() - own;
            let kept_suffix = if own > 0 {
                format!(", {own} kept")
            } else {
                String::new()
            };
            say(
                options.reporter.as_ref(),
                &format!("{pattern}: {linked} linked from the main checkout{kept_suffix}"),
            );
        }
    }

    for entry in ENTRIES {
        crate::supervise::check_stop()?;
        let directory = ensure_entry(entry, &worktree, &cache, &rom, options, &build)?;
        crate::supervise::check_stop()?;
        let target = directory.join(entry.name);
        if !fs_ops::symlink_entry(&worktree, Path::new(entry.name), &target, true)? {
            say(
                options.reporter.as_ref(),
                &format!(
                    "{}: kept this worktree's own (a directory, not a link); \
                     remove it to use the shared one",
                    entry.name
                ),
            );
        }
    }
    Ok(())
}
