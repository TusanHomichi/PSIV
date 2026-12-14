//! `godot/.godot/extension_list.cfg` preparation, symlink-safe and idempotent.

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{EXTENSION_ENTRY, EXTENSION_INDEX, RunRootError};

static INDEX_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn cannot_write(index: &Path, reason: impl fmt::Display) -> RunRootError {
    RunRootError(format!("cannot write {}: {reason}", index.display()))
}

fn has_extension_entry(text: &str) -> bool {
    text.lines().any(|line| line.trim() == EXTENSION_ENTRY)
}

/// True when `project`'s extension index is a regular file under a real
/// `.godot` directory and lists [`EXTENSION_ENTRY`].
#[must_use]
pub fn prepared(project: &Path) -> bool {
    let Ok(project_meta) = fs::symlink_metadata(project) else {
        return false;
    };
    if project_meta.file_type().is_symlink() || !project_meta.is_dir() {
        return false;
    }
    let dot_godot = project.join(".godot");
    let Ok(dir_meta) = fs::symlink_metadata(&dot_godot) else {
        return false;
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
        return false;
    }
    let index = project.join(EXTENSION_INDEX);
    let Ok(file_meta) = fs::symlink_metadata(&index) else {
        return false;
    };
    if file_meta.file_type().is_symlink() || !file_meta.is_file() {
        return false;
    }
    fs::read_to_string(&index).is_ok_and(|text| has_extension_entry(&text))
}

/// Ensure `project` lists [`EXTENSION_ENTRY`] in its extension index.
///
/// Returns `Ok(true)` when it wrote the index and `Ok(false)` when the
/// extension was already listed. Existing non-empty extension entries are
/// preserved. Refuses symbolic links at `project`, `.godot`, or the index.
pub fn prepare(project: &Path) -> Result<bool, RunRootError> {
    let index = project.join(EXTENSION_INDEX);
    let project_meta =
        fs::symlink_metadata(project).map_err(|error| cannot_write(&index, error))?;
    if project_meta.file_type().is_symlink() || !project_meta.is_dir() {
        return Err(cannot_write(
            &index,
            "project path must be a real directory",
        ));
    }

    let dot_godot = project.join(".godot");
    let mut dot_godot_exists = false;
    match fs::symlink_metadata(&dot_godot) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(cannot_write(&index, "'.godot' is a symbolic link"));
        }
        Ok(meta) if !meta.is_dir() => {
            return Err(cannot_write(&index, "'.godot' is not a directory"));
        }
        Ok(_) => {
            dot_godot_exists = true;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(cannot_write(&index, error)),
    }

    let kept = if dot_godot_exists {
        match fs::symlink_metadata(&index) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(cannot_write(&index, "extension index is a symbolic link"));
            }
            Ok(meta) if !meta.is_file() => {
                return Err(cannot_write(
                    &index,
                    "extension index is not a regular file",
                ));
            }
            Ok(_) => {
                let text =
                    fs::read_to_string(&index).map_err(|error| cannot_write(&index, error))?;
                if has_extension_entry(&text) {
                    return Ok(false);
                }
                text.lines()
                    .filter(|line| !line.trim().is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(cannot_write(&index, error)),
        }
    } else {
        Vec::new()
    };

    if !dot_godot_exists {
        fs::create_dir(&dot_godot).map_err(|error| cannot_write(&index, error))?;
    }

    let mut content = String::new();
    for line in kept {
        content.push_str(&line);
        content.push('\n');
    }
    content.push_str(EXTENSION_ENTRY);
    content.push('\n');

    let pid = std::process::id();
    let (tmp_path, mut tmp_file) = loop {
        let seq = INDEX_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = dot_godot.join(format!(".extension_list.cfg.tmp-{pid}-{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => break (candidate, file),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(cannot_write(&index, error)),
        }
    };

    if let Err(error) = tmp_file.write_all(content.as_bytes()) {
        drop(tmp_file);
        let _ = fs::remove_file(&tmp_path);
        return Err(cannot_write(&index, error));
    }
    drop(tmp_file);

    match fs::symlink_metadata(&index) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let _ = fs::remove_file(&tmp_path);
            return Err(cannot_write(&index, "extension index is a symbolic link"));
        }
        Ok(meta) if !meta.is_file() => {
            let _ = fs::remove_file(&tmp_path);
            return Err(cannot_write(
                &index,
                "extension index is not a regular file",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(cannot_write(&index, error));
        }
    }

    if let Err(error) = fs::rename(&tmp_path, &index) {
        let _ = fs::remove_file(&tmp_path);
        return Err(cannot_write(&index, error));
    }
    Ok(true)
}
