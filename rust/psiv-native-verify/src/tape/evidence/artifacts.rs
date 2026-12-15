//! Cross-check the driver's successful report against the files on disk and
//! the boundaries requested by the caller. A report alone cannot certify I/O.

use std::{fs, path::Path};

use psiv_runtime::tape::{Tape, TapeError, TapeStart};
use serde_json::Value;

use crate::tape::TapeArgs;

/// Pin the length and start to the exact bytes hashed for the receipt.
/// Only the decoded metadata is needed after preflight.
pub(crate) struct ReplayInput {
    pub tape_sha256: String,
    pub source_sha256: Option<String>,
    pub(crate) frames: u64,
    pub(crate) start: TapeStart,
    pub(crate) source_bytes: Option<usize>,
}

impl ReplayInput {
    pub fn read(tape: &Path, source: Option<&Path>) -> Result<Self, String> {
        Self::read_with_runs(tape, source, crate::scan::Scan::Complete, |_, _| {})
    }

    pub(crate) fn read_with_runs(
        tape: &Path,
        source: Option<&Path>,
        scan: crate::scan::Scan<'_>,
        mut observe: impl FnMut(u8, usize),
    ) -> Result<Self, String> {
        let bytes = scan
            .read_input(tape, "tape")
            .map_err(|error| error.to_string())?;
        let text = std::str::from_utf8(&bytes).map_err(|error| format!("invalid tape: {error}"))?;
        let decoded = Tape::visit_runs(text, |pad, count| {
            scan.check().map_err(TapeError)?;
            observe(pad, count);
            Ok(())
        })
        .map_err(|error| error.to_string())?;
        let saved = source
            .map(|file| scan.read_input(file, "save"))
            .transpose()
            .map_err(|error| error.to_string())?;
        match (&decoded.start, saved.as_deref()) {
            (TapeStart::NewGame, None) => {}
            (TapeStart::Save { hash }, Some(slot)) if *hash == scan.save_hash(slot)? => {}
            (TapeStart::Save { .. }, Some(_)) => {
                return Err("tape and source save hash disagree".into());
            }
            _ => return Err("tape start and --from-save disagree".into()),
        }
        Ok(Self {
            tape_sha256: scan.sha256_bytes(&bytes)?,
            source_sha256: saved
                .as_deref()
                .map(|bytes| scan.sha256_bytes(bytes))
                .transpose()?,
            frames: decoded.frames as u64,
            start: decoded.start,
            source_bytes: saved.as_ref().map(Vec::len),
        })
    }

    fn matches(&self, report: &Value) -> bool {
        report["frames_declared"]
            .as_str()
            .and_then(|n| n.parse().ok())
            == Some(self.frames)
            && match self.start {
                TapeStart::NewGame => {
                    report["start_kind"] == "new-game" && report["source_fnv_hex"] == ""
                }
                TapeStart::Save { hash } => {
                    report["start_kind"] == "save"
                        && report["source_fnv_hex"] == format!("{hash:016x}")
                }
            }
    }
}

pub(crate) fn report_errors(
    input: &ReplayInput,
    args: &TapeArgs,
    report: Option<&Value>,
    snapshot: &Path,
    capture: &Path,
) -> Vec<String> {
    let Some(report) = report.filter(|r| r["result"] == "pass") else {
        return Vec::new();
    };
    let mut errors = Vec::new();
    if !snapshot_matches(snapshot, report) {
        errors.push("slot snapshot is absent, empty or differs from snapshot_bytes".to_owned());
    }
    if args.render_capture && !capture_matches(capture, report) {
        errors.push("selected capture is absent, misidentified or not a 1280x800 PNG".to_owned());
    }
    if !input.matches(report) {
        errors.push("native frame count or start disagrees with the tape".to_owned());
    }
    if !boundary_matches(input.frames, args, report) {
        errors.push("native replay did not stop on the requested frame or input".to_owned());
    }
    if args.rss_probe_save.is_some()
        && args.rss_bound_mb.is_none()
        && let Err(error) = crate::native_rss::validate_measurements(&report["rss_probes"])
    {
        errors.push(format!("incomplete RSS probes: {error}"));
    }
    if !endpoint_matches(args, &report["endpoint"]) {
        errors.push("native endpoint differs from the requested map or cell".to_owned());
    }
    errors
}

fn snapshot_matches(path: &Path, report: &Value) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| {
        meta.is_file() && meta.len() != 0 && Some(meta.len()) == report["snapshot_bytes"].as_u64()
    })
}

fn capture_matches(path: &Path, report: &Value) -> bool {
    path.to_str()
        .is_some_and(|expected| report["capture"].as_str() == Some(expected))
        && crate::viewport_png(path).is_ok()
}

fn boundary_matches(count: u64, args: &TapeArgs, report: &Value) -> bool {
    let requested = match args.stop_at {
        Some(limit) => {
            if report["frames_limit"].as_i64() != Some(limit) {
                return false;
            }
            let Ok(limit) = u64::try_from(limit) else {
                return false;
            };
            limit
        }
        None if report.get("frames_limit").is_none() => count,
        None => return false,
    };
    requested <= count
        && report["frames_consumed"].as_u64() == Some(requested)
        && report["post_stop_session_frames"].as_u64() == Some(requested)
        && report["dropped_pad_at"].as_i64() == args.drop_pad_at
        && args
            .drop_pad_at
            .is_none_or(|index| u64::try_from(index).is_ok_and(|frame| frame < requested))
}

/// The driver samples after every complete period. A partial period at
/// the end does not contribute a sample. Check coverage independently of
/// the growth policy, which only sees the rows it was given.
pub(crate) fn sampling_complete(args: &TapeArgs, report: Option<&Value>) -> bool {
    let (Some(every), Some(report)) = (args.rss_every, report) else {
        return true;
    };
    if report["result"] != "pass" {
        return true;
    }
    let Some(period) = u64::try_from(every).ok().filter(|n| *n > 0) else {
        return false;
    };
    let Some(consumed) = report["frames_consumed"].as_u64() else {
        return false;
    };
    let expected = consumed / period;
    let Some(rows) = report.get("rss_samples") else {
        return expected == 0;
    };
    rows.as_array().is_some_and(|rows| {
        rows.len() as u64 == expected
            && rows.iter().enumerate().all(|(index, row)| {
                row["frame"].as_u64() == Some((index as u64 + 1) * period)
                    && row["rss_kb"].as_i64().is_some_and(|kb| kb > 0)
            })
    })
}

fn endpoint_matches(args: &TapeArgs, endpoint: &Value) -> bool {
    if args.expect_map.is_none() && args.expect_cell.is_none() {
        return true;
    }
    let Some((map, position)) = crate::position(endpoint) else {
        return false;
    };
    if args
        .expect_map
        .is_some_and(|expected| i64::from(map) != expected)
    {
        return false;
    }
    let Some(cell) = args.expect_cell.as_deref() else {
        return true;
    };
    let Some((x, y)) = cell.split_once(',') else {
        return false;
    };
    let (Ok(x), Ok(y)) = (x.parse::<u16>(), y.parse::<u16>()) else {
        return false;
    };
    position == [x, y]
}
