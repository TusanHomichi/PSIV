//! A run's own directory at a path the caller names, kept as evidence unless
//! the run passes.

use std::io::ErrorKind;
use std::ops::Deref;
use std::path::{Path, PathBuf};

/// A run's own directory at a fixed path (the input audit's
/// `build/pack-inputs-<pid>`), kept with everything in it unless the run
/// reaches [`EvidenceDir::passed`].
///
/// [`crate::TempDir`] is the opposite: it removes its directory on drop. This
/// guard removes nothing on drop, so a failed assertion, an early error or a
/// panic leaves what the run wrote for someone to inspect, and the drop says
/// where. Its path is the resolved one, with no symbolic link in it, so it
/// names the physical directory even when a parent (a gate worktree's
/// `build/`) is a link. It derefs to that [`Path`].
#[derive(Debug)]
#[must_use = "call `passed` once the run passes, or its directory is kept"]
pub struct EvidenceDir {
    path: PathBuf,
}

impl EvidenceDir {
    /// Creates the directory at `path`, and any parents it lacks.
    ///
    /// # Panics
    ///
    /// If `path` already exists: an earlier run's evidence (under a reused
    /// process id, say) is neither reused nor ever removed by this run. Also
    /// if the directory cannot be created or resolved.
    pub fn create(path: &Path) -> Self {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .unwrap_or_else(|error| panic!("cannot create {}: {error}", parent.display()));
        }
        match std::fs::create_dir(path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => panic!(
                "{} already exists: an earlier run's evidence is kept, not reused",
                path.display()
            ),
            Err(error) => panic!("cannot create {}: {error}", path.display()),
        }
        let path = path
            .canonicalize()
            .unwrap_or_else(|error| panic!("cannot resolve {}: {error}", path.display()));
        Self { path }
    }

    /// The directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The run passed: removes the directory and everything in it. A
    /// symbolic link inside is removed itself, never followed, so nothing
    /// outside the directory is touched.
    ///
    /// # Panics
    ///
    /// If anything in it cannot be removed: a passing run leaves nothing
    /// behind, so a leftover is a failure, not a quiet skip.
    pub fn passed(mut self) {
        let path = std::mem::take(&mut self.path);
        // The guard now holds an empty path, and forgetting it skips the
        // drop's message; an empty `PathBuf` owns no allocation.
        std::mem::forget(self);
        // `remove_dir_all` unlinks symbolic links without following them, on
        // every platform the workspace builds for.
        std::fs::remove_dir_all(&path)
            .unwrap_or_else(|error| panic!("cannot remove {}: {error}", path.display()));
    }
}

impl Deref for EvidenceDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for EvidenceDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for EvidenceDir {
    fn drop(&mut self) {
        eprintln!("evidence kept in {}", self.path.display());
    }
}
