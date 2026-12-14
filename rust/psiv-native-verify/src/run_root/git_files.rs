//! Selective Git project file listing (`godot/*`) with no Python commands.

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path};
use std::process::Command;

use super::RunRootError;

fn git_command(source: &Path) -> Command {
    let mut command = Command::new("git");
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_COMMON_DIR",
    ] {
        command.env_remove(name);
    }
    command.current_dir(source);
    command
}

/// Sorted repository-relative paths under `godot/` belonging to the change at
/// `source`: tracked plus unignored working-tree files (`git ls-files -z
/// --cached --others --exclude-standard -- godot/*`), dropping tracked files
/// deleted from disk and refusing symlinks or non-regular entries.
pub fn repo_godot_files(source: &Path) -> Result<Vec<String>, RunRootError> {
    let source_meta = fs::metadata(source).map_err(|error| {
        RunRootError(format!(
            "cannot list the project's files: {}: {error}",
            source.display()
        ))
    })?;
    if !source_meta.is_dir() {
        return Err(RunRootError(format!(
            "cannot list the project's files: {} is not a directory",
            source.display()
        )));
    }

    let top_output = git_command(source)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|error| {
            RunRootError(format!(
                "cannot list the project's files: cannot run git in {}: {error}",
                source.display()
            ))
        })?;
    if !top_output.status.success() {
        return Err(RunRootError(format!(
            "cannot list the project's files: {}",
            String::from_utf8_lossy(&top_output.stderr).trim()
        )));
    }
    let toplevel = std::str::from_utf8(&top_output.stdout)
        .map_err(|error| {
            RunRootError(format!(
                "cannot list the project's files: non-UTF-8 git toplevel: {error}"
            ))
        })?
        .trim();
    let canon_source = fs::canonicalize(source).map_err(|error| {
        RunRootError(format!(
            "cannot list the project's files: {}: {error}",
            source.display()
        ))
    })?;
    let canon_top = fs::canonicalize(toplevel).map_err(|error| {
        RunRootError(format!(
            "cannot list the project's files: {toplevel}: {error}"
        ))
    })?;
    if canon_source != canon_top {
        return Err(RunRootError(format!(
            "cannot list the project's files: {} is not a Git worktree root (toplevel is {toplevel})",
            source.display()
        )));
    }

    let godot_dir = source.join("godot");
    match fs::symlink_metadata(&godot_dir) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err(RunRootError(format!(
                "{} must be a real directory, not a symbolic link",
                godot_dir.display()
            )));
        }
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(RunRootError(format!(
                "{} holds no project.godot",
                godot_dir.display()
            )));
        }
        Err(error) => {
            return Err(RunRootError(format!(
                "cannot inspect {}: {error}",
                godot_dir.display()
            )));
        }
    }

    let output = git_command(source)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            "godot/*",
        ])
        .output()
        .map_err(|error| {
            RunRootError(format!(
                "cannot list the project's files: cannot run git in {}: {error}",
                source.display()
            ))
        })?;
    if !output.status.success() {
        return Err(RunRootError(format!(
            "cannot list the project's files: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }

    let mut listed = BTreeSet::new();
    for record in output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|slice| !slice.is_empty())
    {
        let text = std::str::from_utf8(record).map_err(|error| {
            RunRootError(format!(
                "cannot list the project's files: non-UTF-8 path from git: {error}"
            ))
        })?;
        listed.insert(text.to_owned());
    }

    let mut validated = Vec::with_capacity(listed.len());
    for entry in listed {
        let Some(rel) = entry.strip_prefix("godot/") else {
            return Err(RunRootError(format!(
                "unexpected non-project path from git: {entry:?}"
            )));
        };
        let rel_path = Path::new(rel);
        if rel.is_empty()
            || !rel_path
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
        {
            return Err(RunRootError(format!(
                "unsafe project path from git: {entry:?}"
            )));
        }
        let full = source.join(&entry);
        let meta = match fs::symlink_metadata(&full) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(RunRootError(format!(
                    "cannot inspect {}: {error}",
                    full.display()
                )));
            }
        };
        // Reject symbolic links on any intermediate directory under `godot/`.
        let mut cursor = godot_dir.clone();
        if let Some(parent) = rel_path.parent() {
            for component in parent.components() {
                if let Component::Normal(segment) = component {
                    cursor.push(segment);
                    let dir_meta = fs::symlink_metadata(&cursor).map_err(|error| {
                        RunRootError(format!("cannot inspect {}: {error}", cursor.display()))
                    })?;
                    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() {
                        return Err(RunRootError(format!(
                            "refusing symbolic link directory in project tree: {}",
                            cursor.display()
                        )));
                    }
                }
            }
        }
        if meta.file_type().is_symlink() {
            return Err(RunRootError(format!(
                "refusing symbolic link in project tree: {entry}"
            )));
        }
        if !meta.is_file() {
            return Err(RunRootError(format!(
                "refusing non-regular file in project tree: {entry}"
            )));
        }
        validated.push(entry);
    }
    Ok(validated)
}
