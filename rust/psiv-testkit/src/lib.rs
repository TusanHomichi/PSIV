//! Scratch directories for the workspace's tests, the campaign runner's
//! replay save store, [`EvidenceDir`] (a run's directory at a fixed path,
//! kept as evidence unless the run passes), [`editable_copy`] (a test's own
//! copy of a pack to edit), and (on Unix) `mirror_files`, which keeps a build
//! tree equal to the repository's files by content.
//!
//! The tests in one binary run on parallel threads, and several `cargo test`
//! processes (other checkouts' suites) share the system temp directory. So a
//! directory there is never named by hand: [`scratch_dir`] creates a fresh,
//! empty one, named by a label, the process id and a process-wide counter, and
//! its [`TempDir`] guard removes it on drop. `rust/clippy.toml` bans
//! `std::env::temp_dir` everywhere else, so a hand-named path fails Clippy
//! instead of colliding at run time.

#![forbid(unsafe_code)]

use std::io::ErrorKind;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

mod evidence;
#[cfg(unix)]
mod mirror;
#[cfg(test)]
mod tests;

pub use evidence::EvidenceDir;
#[cfg(unix)]
pub use mirror::mirror_files;

/// The longest label a directory name keeps, in bytes (all ASCII).
const LABEL_LIMIT: usize = 48;

/// The process-wide counter that makes each call's name its own.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// An empty directory of the caller's own, removed (with everything in it)
/// when the guard drops.
///
/// It derefs to its [`Path`], so `dir.join("file")` and `&dir` work where a
/// path is wanted. Keep the guard for as long as anything uses the directory.
#[derive(Debug)]
#[must_use = "the directory is removed as soon as its guard drops"]
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// The directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The directory, kept after the guard is gone: for a run that prints
    /// its path for someone to inspect afterwards.
    #[must_use]
    pub fn keep(mut self) -> PathBuf {
        let path = std::mem::take(&mut self.path);
        // The guard now holds an empty path, and forgetting it skips the
        // removal; an empty `PathBuf` owns no allocation, so nothing leaks.
        std::mem::forget(self);
        path
    }
}

impl Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

/// As `&Path` does, so a constructor taking `impl Into<PathBuf>` takes `&dir`.
impl From<&TempDir> for PathBuf {
    fn from(dir: &TempDir) -> PathBuf {
        dir.path.clone()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Best effort: a leftover directory is harmless, since no later call
        // can be handed the same name, and a test that already failed should
        // report its own failure, not a cleanup one.
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A fresh, empty directory under the system temp directory, named
/// `psiv-{label}-{pid}-{n}`.
///
/// `label` says which test it is for; anything outside ASCII letters, digits,
/// `-` and `_` becomes `_`, so the directory is always a direct child of the
/// temp directory. The name is created exclusively: one that already exists
/// (a crashed run's leftover under a reused process id) is skipped for the
/// next counter value, never removed, so no two guards share a directory.
///
/// # Panics
///
/// If the temp directory cannot be created or written to.
pub fn scratch_dir(label: &str) -> TempDir {
    #[expect(
        clippy::disallowed_methods,
        reason = "the one sanctioned temp_dir() call; every other goes through here"
    )]
    let root = std::env::temp_dir();
    create_unique(&root, label, &NEXT)
}

/// The first `psiv-{label}-{pid}-{n}` under `root` that `create_dir` makes,
/// taking each `n` from `counter`.
fn create_unique(root: &Path, label: &str, counter: &AtomicU64) -> TempDir {
    let label = sanitize(label);
    let pid = std::process::id();
    std::fs::create_dir_all(root)
        .unwrap_or_else(|error| panic!("cannot create {}: {error}", root.display()));
    loop {
        let n = counter.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!("psiv-{label}-{pid}-{n}"));
        match std::fs::create_dir(&path) {
            Ok(()) => return TempDir { path },
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => panic!("cannot create {}: {error}", path.display()),
        }
    }
}

/// `label` as one path component: ASCII letters, digits, `-` and `_` kept,
/// everything else `_`, at most [`LABEL_LIMIT`] bytes, never empty.
fn sanitize(label: &str) -> String {
    let kept: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(LABEL_LIMIT)
        .collect();
    if kept.is_empty() {
        "scratch".to_owned()
    } else {
        kept
    }
}

/// Copies the tree at `from` into `to` by content alone: each file is new,
/// with the process's default permissions. The input may be read-only (the
/// gate freezes the shared pack cache) and `std::fs::copy` would carry that
/// into the copy a test means to edit; the input itself is never touched.
///
/// # Panics
///
/// If `from` cannot be read, or a file under `to` cannot be created or
/// already exists.
pub fn editable_copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to)
        .unwrap_or_else(|error| panic!("cannot create {}: {error}", to.display()));
    let entries = std::fs::read_dir(from)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", from.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|error| panic!("cannot read {}: {error}", from.display()));
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        let kind = entry
            .file_type()
            .unwrap_or_else(|error| panic!("cannot stat {}: {error}", source.display()));
        if kind.is_dir() {
            editable_copy(&source, &target);
            continue;
        }
        let mut input = std::fs::File::open(&source)
            .unwrap_or_else(|error| panic!("cannot open {}: {error}", source.display()));
        let mut output = std::fs::File::create_new(&target)
            .unwrap_or_else(|error| panic!("cannot create {}: {error}", target.display()));
        std::io::copy(&mut input, &mut output)
            .unwrap_or_else(|error| panic!("cannot copy {}: {error}", source.display()));
    }
}

/// The checkout of the package being tested. Cargo supplies its manifest
/// directory at run time, even if a cached testkit was built elsewhere.
/// Direct invocations outside Cargo use the original build directory.
#[must_use]
pub fn repo_root() -> PathBuf {
    let package = std::env::var_os("CARGO_MANIFEST_DIR")
        .map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")), PathBuf::from);
    package
        .parent()
        .and_then(Path::parent)
        .expect("workspace packages live under <repo>/rust/<package>")
        .to_path_buf()
}

/// The runtime pack directory: `PSIV_RUNTIME_PACK` when set and non-empty,
/// else `<repo>/runtime-pack`.
#[must_use]
pub fn runtime_pack_dir() -> PathBuf {
    std::env::var_os("PSIV_RUNTIME_PACK")
        .filter(|value| !value.is_empty())
        .map_or_else(|| repo_root().join("runtime-pack"), PathBuf::from)
}

/// Returns the runtime pack directory when `marker` exists inside it, or logs
/// a skip message and returns `None`.
#[must_use]
pub fn runtime_pack(marker: &str) -> Option<PathBuf> {
    let dir = runtime_pack_dir();
    if dir.join(marker).exists() {
        Some(dir)
    } else {
        eprintln!("runtime pack not present ({marker}); skipping");
        None
    }
}

/// The committed MIT starter pack directory (`<repo>/packs/sandbox`).
#[must_use]
pub fn sandbox_pack() -> PathBuf {
    repo_root().join("packs/sandbox")
}

/// Reads a decoded layout where local oracle inputs are available.
/// A present file must be readable so a damaged receipt cannot look absent.
#[must_use]
pub fn oracle_layout(name: &str) -> Option<String> {
    let path = repo_root().join("oracle/layouts").join(name);
    match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == ErrorKind::NotFound && !path.is_symlink() => None,
        Err(error) => panic!("cannot read {}: {error}", path.display()),
    }
}
