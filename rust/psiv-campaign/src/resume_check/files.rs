//! The check's file writes, its JSON layout and its clock.
//!
//! Every file a run writes is new: its directory began empty, and a write
//! that finds something there fails instead of replacing it. An evaluation
//! replaces only its own two files, by renaming a new file over the name, so
//! a link at that name is replaced and never written through.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Number;
use serde_json::ser::{PrettyFormatter, Serializer};

use super::Refused;

/// A file at `path` that did not exist before.
pub(super) fn create_new(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().write(true).create_new(true).open(path)
}

/// Writes `bytes` to a new file at `path`.
pub(super) fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    create_new(path)?.write_all(bytes)
}

/// Copies the contents of `from` into a new file at `to`; `from` is only read.
pub(super) fn copy_new(from: &Path, to: &Path) -> std::io::Result<()> {
    std::io::copy(&mut File::open(from)?, &mut create_new(to)?).map(|_| ())
}

/// Puts `bytes` at `path`: a new file beside it, renamed over the name.
pub(super) fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| std::io::Error::other("no file name"))?;
    let mut temporary = name.to_os_string();
    temporary.push(format!(".{}.new", std::process::id()));
    let temporary = path.with_file_name(temporary);
    let mut file = create_new(&temporary)?;
    // The temporary is this call's own from here on, so a failure removes it.
    file.write_all(bytes)
        .and_then(|()| std::fs::rename(&temporary, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&temporary);
        })
}

/// `value` as JSON, one space of indent per level, and a final newline.
pub(super) fn pretty_json(value: &impl Serialize) -> Result<Vec<u8>, Refused> {
    let mut out = Vec::new();
    let mut serializer = Serializer::with_formatter(&mut out, PrettyFormatter::with_indent(b" "));
    value
        .serialize(&mut serializer)
        .map_err(|e| Refused(format!("cannot write JSON: {e}")))?;
    out.push(b'\n');
    Ok(out)
}

/// `elapsed` in seconds to the nearest tenth, as a JSON number (`12.3`).
pub(super) fn tenths(elapsed: Duration) -> Number {
    let tenths = elapsed.as_millis().saturating_add(50) / 100;
    format!("{}.{}", tenths / 10, tenths % 10)
        .parse()
        .expect("digits, a point and a digit are a JSON number")
}

/// `[year, month, day, hour, minute, second]` of `time` in UTC.
fn civil(time: SystemTime) -> [u64; 6] {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let (days, of_day) = (seconds / 86_400, seconds % 86_400);
    // Howard Hinnant's civil_from_days, for days since 1970-01-01.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    [
        year,
        month,
        day,
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60,
    ]
}

/// `YYYYMMDDTHHMMSSZ`: a check directory's default name.
pub(super) fn utc_stamp(time: SystemTime) -> String {
    let [year, month, day, hour, minute, second] = civil(time);
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

/// `YYYY-MM-DDTHH:MM:SS+00:00`: when a check started and ended.
pub(super) fn utc_iso(time: SystemTime) -> String {
    let [year, month, day, hour, minute, second] = civil(time);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}+00:00")
}
