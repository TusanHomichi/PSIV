//! File and directory snapshot primitives: independent library copies,
//! streaming SHA-256, and staged hardlink/copy directory trees.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::cleanup::remove_owned_tree;
use super::{LibraryCopy, PackCopy, RunRootError};

static STAGE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Open without waiting for a FIFO writer. Callers must inspect the open
/// handle before reading so a file swap cannot bypass the regular-file check.
pub(crate) fn open_input(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    options.read(true).open(path)
}

/// Require an unaliased file before decoding or comparing an artifact.
pub(crate) fn require_regular_non_symlink_file(
    path: &Path,
    label: &str,
) -> Result<fs::Metadata, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|error| format!("missing or unreadable {label} {}: {error}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("refusing symlink {label}: {}", path.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(format!("{label} must have one link: {}", path.display()));
        }
    }
    if !meta.is_file() {
        return Err(format!("{label} is not a regular file: {}", path.display()));
    }
    Ok(meta)
}

/// Read an independent output from a producer, without following an alias.
pub(crate) fn read_artifact(path: &Path, label: &str) -> Result<Vec<u8>, String> {
    crate::scan::Scan::Complete.read_artifact(path, label)
}

impl crate::scan::Scan<'_> {
    fn open_artifact(self, path: &Path, label: &str) -> Result<File, String> {
        self.check()?;
        let expected = require_regular_non_symlink_file(path, label)?;
        let io_error = |error| format!("cannot read {label} {}: {error}", path.display());
        // The host can still have live descendants at the first validation.
        // Open nonblocking and check this handle before reading a single byte.
        let file = open_input(path).map_err(io_error)?;
        let opened = file.metadata().map_err(io_error)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if opened.nlink() != 1
                || (expected.dev(), expected.ino()) != (opened.dev(), opened.ino())
            {
                return Err(format!("{label} changed while opening {}", path.display()));
            }
        }
        if !opened.is_file() || opened.len() != expected.len() {
            return Err(format!("{label} changed while opening {}", path.display()));
        }
        Ok(file)
    }

    pub(crate) fn sha256_artifact(self, path: &Path, label: &str) -> Result<String, String> {
        let file = self.open_artifact(path, label)?;
        kit_oracle::sha256_reader(self.reader(file))
            .map_err(|error| format!("cannot hash {label} {}: {error}", path.display()))
    }

    pub(crate) fn read_artifact(self, path: &Path, label: &str) -> Result<Vec<u8>, String> {
        use std::io::Read;
        let file = self.open_artifact(path, label)?;
        let mut bytes = Vec::new();
        self.reader(file)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read {label} {}: {error}", path.display()))?;
        Ok(bytes)
    }
}

/// Read from the same regular handle we checked, including after an
/// external tool has been allowed to observe or change the file path.
pub(crate) fn read_regular_input(path: &Path) -> io::Result<Vec<u8>> {
    crate::scan::Scan::Complete.read_regular_input(path)
}

impl crate::scan::Scan<'_> {
    pub(crate) fn read_regular_input(self, path: &Path) -> io::Result<Vec<u8>> {
        use std::io::Read;
        self.check().map_err(io::Error::other)?;
        let file = open_input(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let mut bytes = Vec::new();
        self.reader(file).read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

/// Streaming SHA-256 hex digest of a regular file.
pub fn sha256_file(path: &Path) -> Result<String, RunRootError> {
    crate::scan::Scan::Complete.sha256_file(path)
}

impl crate::scan::Scan<'_> {
    pub(crate) fn sha256_file(self, path: &Path) -> Result<String, RunRootError> {
        self.check().map_err(RunRootError)?;
        let file = open_input(path)
            .map_err(|error| RunRootError(format!("cannot open {}: {error}", path.display())))?;
        let meta = file
            .metadata()
            .map_err(|error| RunRootError(format!("cannot stat {}: {error}", path.display())))?;
        if !meta.is_file() {
            return Err(RunRootError(format!(
                "{} is not a regular file",
                path.display()
            )));
        }
        kit_oracle::sha256_reader(self.reader(file))
            .map_err(|error| RunRootError(format!("cannot hash {}: {error}", path.display())))
    }
}

/// Copy `source` to the new file `target`: never a hard link, never overwrites
/// an existing file or follows a symlink at `target`.
pub fn snapshot_file(source: &Path, target: &Path) -> Result<LibraryCopy, RunRootError> {
    let mut reader = open_input(source)
        .map_err(|error| RunRootError(format!("cannot open {}: {error}", source.display())))?;
    let meta = reader
        .metadata()
        .map_err(|error| RunRootError(format!("cannot stat {}: {error}", source.display())))?;
    if !meta.is_file() {
        return Err(RunRootError(format!(
            "cannot snapshot {}: not a regular file",
            source.display()
        )));
    }
    let mut writer = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(|error| RunRootError(format!("cannot create {}: {error}", target.display())))?;

    // The destination is exclusively ours. A filesystem without copy-on-write
    // support still gets an independent file through the ordinary copy below.
    #[cfg(all(
        target_os = "linux",
        not(any(target_arch = "sparc", target_arch = "sparc64"))
    ))]
    if rustix::fs::ioctl_ficlone(&writer, &reader).is_ok() {
        return Ok(LibraryCopy::Reflink);
    }

    if let Err(error) = writer
        .set_len(0)
        .and_then(|()| io::copy(&mut reader, &mut writer).map(|_| ()))
    {
        drop(writer);
        let _ = fs::remove_file(target);
        return Err(RunRootError(format!(
            "cannot copy {} to {}: {error}",
            source.display(),
            target.display()
        )));
    }
    Ok(LibraryCopy::Copy)
}

/// Copy a non-symlink regular file to a brand-new `target`, preserving file
/// permissions. Never follows symlinks or overwrites an existing target.
pub(crate) fn copy_regular_file(source: &Path, target: &Path) -> Result<(), RunRootError> {
    let src_meta = fs::symlink_metadata(source)
        .map_err(|error| RunRootError(format!("cannot inspect {}: {error}", source.display())))?;
    if src_meta.file_type().is_symlink() {
        return Err(RunRootError(format!(
            "refusing symbolic link {}",
            source.display()
        )));
    }
    if !src_meta.is_file() {
        return Err(RunRootError(format!(
            "refusing non-regular file {}",
            source.display()
        )));
    }
    let mut reader = open_input(source)
        .map_err(|error| RunRootError(format!("cannot open {}: {error}", source.display())))?;
    let mut writer = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(|error| RunRootError(format!("cannot create {}: {error}", target.display())))?;
    if let Err(error) = io::copy(&mut reader, &mut writer) {
        drop(writer);
        let _ = fs::remove_file(target);
        return Err(RunRootError(format!(
            "cannot copy {} to {}: {error}",
            source.display(),
            target.display()
        )));
    }
    if let Err(error) = writer.set_permissions(src_meta.permissions()) {
        drop(writer);
        let _ = fs::remove_file(target);
        return Err(RunRootError(format!(
            "cannot set permissions on {}: {error}",
            target.display()
        )));
    }
    Ok(())
}

/// Snapshot directory tree `source` to brand-new `target` using staged
/// hardlinks with automatic fallback to a staged copy.
///
/// Never deletes or overwrites a pre-existing `target`, never follows symlinks
/// inside `source`, and refuses recursive or parent/child aliases between
/// `source` and `target`.
pub fn snapshot_tree(source: &Path, target: &Path) -> Result<PackCopy, RunRootError> {
    snapshot_tree_with_linker(source, target, |from, to| fs::hard_link(from, to))
}

/// Like [`snapshot_tree`], with an injectable file linker for deterministic
/// hardlink-fallback testing.
pub fn snapshot_tree_with_linker<F>(
    source: &Path,
    target: &Path,
    mut link_file: F,
) -> Result<PackCopy, RunRootError>
where
    F: FnMut(&Path, &Path) -> io::Result<()>,
{
    let src_meta = fs::symlink_metadata(source)
        .map_err(|error| RunRootError(format!("cannot inspect {}: {error}", source.display())))?;
    if src_meta.file_type().is_symlink() || !src_meta.is_dir() {
        return Err(RunRootError(format!(
            "pack snapshot source {} must be a real directory",
            source.display()
        )));
    }
    match fs::symlink_metadata(target) {
        Ok(_) => {
            return Err(RunRootError(format!(
                "snapshot target {} already exists",
                target.display()
            )));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(RunRootError(format!(
                "cannot inspect snapshot target {}: {error}",
                target.display()
            )));
        }
    }
    if !matches!(target.components().next_back(), Some(Component::Normal(_))) {
        return Err(RunRootError(format!(
            "snapshot target {} must end in a normal name",
            target.display()
        )));
    }
    if target
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(RunRootError(format!(
            "snapshot target {} must not contain parent-directory traversal",
            target.display()
        )));
    }

    let parent = match target.parent() {
        Some(path) if !path.as_os_str().is_empty() => path,
        Some(_) => Path::new("."),
        None => {
            return Err(RunRootError(format!(
                "snapshot target {} has no parent directory",
                target.display()
            )));
        }
    };
    let file_name = target.file_name().ok_or_else(|| {
        RunRootError(format!(
            "snapshot target {} has no file name",
            target.display()
        ))
    })?;
    let canon_parent = fs::canonicalize(parent).map_err(|error| {
        RunRootError(format!(
            "cannot resolve parent directory {}: {error}",
            parent.display()
        ))
    })?;
    let canon_source = fs::canonicalize(source).map_err(|error| {
        RunRootError(format!(
            "cannot resolve source directory {}: {error}",
            source.display()
        ))
    })?;
    let target_phys = canon_parent.join(file_name);
    if target_phys == canon_source
        || target_phys.starts_with(&canon_source)
        || canon_source.starts_with(&target_phys)
    {
        return Err(RunRootError(format!(
            "snapshot target {} aliases source tree {}",
            target.display(),
            source.display()
        )));
    }

    let mut stage = StageGuard::create(&canon_parent)?;
    let hardlink_result = populate_tree(&canon_source, stage.path(), &mut |src, dst| {
        link_file(src, dst).map_err(TreePassError::Fallback)
    });
    let link_error = match hardlink_result {
        Ok(()) => {
            finalize_stage(&mut stage, &target_phys)?;
            return Ok(PackCopy::Hardlink);
        }
        Err(TreePassError::Fatal(error)) => return Err(error),
        Err(TreePassError::Fallback(error)) => error,
    };
    // Never mix hard links with copies in the resulting tree.
    drop(stage);
    let mut copy_stage = StageGuard::create(&canon_parent)?;
    populate_tree(&canon_source, copy_stage.path(), &mut copy_regular_file)
        .and_then(|()| finalize_stage(&mut copy_stage, &target_phys))
        .map_err(|error| {
            RunRootError(format!(
                "hard link failed ({link_error}), copy failed: {error}"
            ))
        })?;
    Ok(PackCopy::Copy)
}

fn finalize_stage(stage: &mut StageGuard, target: &Path) -> Result<(), RunRootError> {
    match fs::symlink_metadata(target) {
        Ok(_) => {
            return Err(RunRootError(format!(
                "snapshot target {} already exists",
                target.display()
            )));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(RunRootError(format!(
                "cannot inspect snapshot target {}: {error}",
                target.display()
            )));
        }
    }
    // A racing creator must keep their directory, even if it is empty.
    #[cfg(target_os = "linux")]
    let rename = rustix::fs::renameat_with(
        rustix::fs::CWD,
        stage.path(),
        rustix::fs::CWD,
        target,
        rustix::fs::RenameFlags::NOREPLACE,
    );
    #[cfg(not(target_os = "linux"))]
    let rename = fs::rename(stage.path(), target);
    rename.map_err(|error| {
        RunRootError(format!(
            "cannot commit snapshot to {}: {error}",
            target.display()
        ))
    })?;
    stage.disarm();
    Ok(())
}

enum TreePassError {
    Fallback(io::Error),
    Fatal(RunRootError),
}

impl From<RunRootError> for TreePassError {
    fn from(error: RunRootError) -> Self {
        Self::Fatal(error)
    }
}

/// Apply identical directory and entry checks during both passes. Staging
/// directories stay writable even for a frozen source, so a failed attempt
/// can be removed without touching the permissions of any linked file.
fn populate_tree<E: From<RunRootError>>(
    src_dir: &Path,
    dst_dir: &Path,
    put: &mut impl FnMut(&Path, &Path) -> Result<(), E>,
) -> Result<(), E> {
    let entries = fs::read_dir(src_dir)
        .map_err(|error| RunRootError(format!("cannot list {}: {error}", src_dir.display())))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| RunRootError(format!("cannot read {}: {error}", src_dir.display())))?;
        let file_type = entry.file_type().map_err(|error| {
            RunRootError(format!(
                "cannot inspect {}: {error}",
                entry.path().display()
            ))
        })?;
        let src_child = entry.path();
        let dst_child = dst_dir.join(entry.file_name());
        if file_type.is_symlink() {
            return Err(RunRootError(format!(
                "refusing symbolic link inside pack tree: {}",
                src_child.display()
            ))
            .into());
        }
        if file_type.is_dir() {
            fs::create_dir(&dst_child).map_err(|error| {
                RunRootError(format!("cannot create {}: {error}", dst_child.display()))
            })?;
            populate_tree(&src_child, &dst_child, put)?;
        } else if file_type.is_file() {
            put(&src_child, &dst_child)?;
        } else {
            return Err(RunRootError(format!(
                "refusing non-regular entry inside pack tree: {}",
                src_child.display()
            ))
            .into());
        }
    }
    Ok(())
}

/// Exclusively created staging directory removed on drop unless disarmed.
struct StageGuard {
    path: Option<PathBuf>,
}

impl StageGuard {
    fn create(parent: &Path) -> Result<Self, RunRootError> {
        let pid = std::process::id();
        loop {
            let seq = STAGE_COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!(".run-root-stage-{pid}-{seq}"));
            match fs::create_dir(&candidate) {
                Ok(()) => {
                    return Ok(Self {
                        path: Some(candidate),
                    });
                }
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(RunRootError(format!(
                        "cannot create staging directory {}: {error}",
                        candidate.display()
                    )));
                }
            }
        }
    }

    fn path(&self) -> &Path {
        self.path.as_deref().expect("stage guard still armed")
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for StageGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = remove_owned_tree(&path);
        }
    }
}
