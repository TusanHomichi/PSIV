//! Writing a small JSON file so that a crash never leaves it half-written,
//! and listing directories with errors that name their owner.

use crate::error::ModError;
use serde::Serialize;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes `value` as pretty JSON, newline-terminated, to `dir/file_name`
/// through a uniquely named sibling temp file that is synced and then renamed
/// over the target, so a reader sees the old file or the new one and never a
/// mix. Failures name `owner` and `file_name`.
pub fn atomic_write_json<T: Serialize + ?Sized>(
    dir: &Path,
    file_name: &str,
    value: &T,
    owner: &str,
) -> Result<(), ModError> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let fail = |detail: String| ModError::new(owner, file_name, detail);
    let mut json = serde_json::to_string_pretty(value)
        .map_err(|error| fail(format!("encode failed: {error}")))?;
    json.push('\n');

    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{file_name}.tmp.{}.{seq}", std::process::id()));
    let written = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp);
        return Err(fail(format!("write failed: {error}")));
    }
    if let Err(error) = fs::rename(&tmp, dir.join(file_name)) {
        let _ = fs::remove_file(&tmp);
        return Err(fail(format!("rename failed: {error}")));
    }
    Ok(())
}

/// Lists `dir`'s entries; failures name `owner`, `file` and `context`.
pub fn read_dir_entries(
    dir: &Path,
    owner: &str,
    file: &str,
    context: &str,
) -> Result<Vec<fs::DirEntry>, ModError> {
    let entries = fs::read_dir(dir).map_err(|error| {
        ModError::new(owner, file, format!("could not read {context}: {error}"))
    })?;
    entries
        .map(|entry| {
            entry.map_err(|error| {
                ModError::new(
                    owner,
                    file,
                    format!("could not read directory entry: {error}"),
                )
            })
        })
        .collect()
}

/// Every file under `root` (following directories) whose `/`-separated
/// relative path satisfies `predicate`, sorted; empty when `root` is no
/// directory.
pub fn walk_files_rel(
    root: &Path,
    owner: &str,
    context: &str,
    predicate: impl Fn(&str) -> bool,
) -> Result<Vec<String>, ModError> {
    fn visit(
        root: &Path,
        current: &Path,
        owner: &str,
        context: &str,
        predicate: &dyn Fn(&str) -> bool,
        out: &mut Vec<String>,
    ) -> Result<(), ModError> {
        for entry in read_dir_entries(current, owner, &current.display().to_string(), context)? {
            let path = entry.path();
            if path.is_dir() {
                visit(root, &path, owner, context, predicate, out)?;
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                if predicate(&rel) {
                    out.push(rel);
                }
            }
        }
        Ok(())
    }

    let mut out = Vec::new();
    if !root.is_dir() {
        return Ok(out);
    }
    visit(root, root, owner, context, &predicate, &mut out)?;
    out.sort();
    Ok(out)
}
