//! Removal of disposable trees held exclusively by the caller.

use std::{fs, io, path::Path};

/// Frozen directories can survive an interrupted checkout or cache build.
/// Keep the ordinary path to one traversal. Never chmod files (which may
/// have other hard links), or descend into a symlink.
pub(crate) fn remove_tree(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return fs::remove_file(path);
    }
    match fs::remove_dir_all(path) {
        #[cfg(unix)]
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            thaw_directories(path)?;
            fs::remove_dir_all(path)
        }
        result => result,
    }
}

#[cfg(unix)]
fn thaw_directories(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() {
        return Ok(());
    }
    let mut permissions = meta.permissions();
    if permissions.mode() & 0o700 != 0o700 {
        permissions.set_mode(permissions.mode() | 0o700);
        fs::set_permissions(path, permissions)?;
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            thaw_directories(&entry.path())?;
        }
    }
    Ok(())
}
