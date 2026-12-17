//! Keep directory identity through replay and later evidence checks.
//! Retained saves and captures are private on both hosts.

use same_file::Handle;
use std::{fs, path::PathBuf};

pub(crate) struct Directory {
    pub(crate) path: PathBuf,
    pub(crate) owner: Handle,
}

impl Directory {
    pub(crate) fn create_private(path: &std::path::Path) -> std::io::Result<()> {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        // Never silently adopt an existing output, even an empty directory.
        builder.create(path)
    }

    pub(crate) fn create(path: PathBuf) -> Result<Self, String> {
        let io = |error| format!("cannot create private {}: {error}", path.display());
        Self::create_private(&path).map_err(io)?;
        let owner = Handle::from_path(&path).map_err(io)?;
        Ok(Self { path, owner })
    }

    pub(crate) fn open_existing(path: PathBuf) -> Result<Self, String> {
        // Remove a trailing slash or "/." before probing the final component.
        // On Unix either suffix otherwise follows a directory symlink.
        let path: PathBuf = path.components().collect();
        if !path
            .symlink_metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?
            .is_dir()
        {
            return Err(format!(
                "expected a real replay directory: {}",
                path.display()
            ));
        }
        let owner = Handle::from_path(&path).map_err(|e| e.to_string())?;
        let directory = Self { path, owner };
        directory.check()?;
        Ok(directory)
    }

    /// Restore access through the pinned handle, never through a path
    /// that a child might have redirected to another directory.
    pub(crate) fn restore_mode(&self) -> Result<bool, String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = self.owner.as_file();
            let permissions = file.metadata().map_err(|e| e.to_string())?.permissions();
            if permissions.mode() & 0o7777 != 0o700 {
                file.set_permissions(fs::Permissions::from_mode(0o700))
                    .map_err(|e| format!("cannot restore private receipt directory: {e}"))?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn check_identity(&self) -> Result<(), String> {
        let io = |error| format!("cannot inspect {}: {error}", self.path.display());
        let meta = fs::symlink_metadata(&self.path).map_err(io)?;
        if !meta.is_dir() || Handle::from_path(&self.path).map_err(io)? != self.owner {
            return Err(format!(
                "replay directory replaced: {}",
                self.path.display()
            ));
        }
        Ok(())
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        self.check_identity()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = self.owner.as_file().metadata().map_err(|e| e.to_string())?;
            if meta.permissions().mode() & 0o7777 != 0o700 {
                return Err(format!(
                    "replay directory must have mode 0700: {}",
                    self.path.display()
                ));
            }
        }
        Ok(())
    }
}
