//! Writing a small JSON file so that a crash never leaves it half-written.

use super::ModError;
use serde::Serialize;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Writes `value` as pretty JSON, newline-terminated, to `dir/file_name`
/// through a uniquely named sibling temp file that is synced and then renamed
/// over the target, so a reader sees the old file or the new one and never a
/// mix. Failures name `owner` and `file_name`.
pub(super) fn atomic_write_json<T: Serialize + ?Sized>(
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
