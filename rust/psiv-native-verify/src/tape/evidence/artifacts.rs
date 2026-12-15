//! Cross-check the driver's successful report against the files on disk and
//! the boundaries requested by the caller. A report alone cannot certify I/O.

use std::{fs, path::Path};

use serde_json::Value;

use crate::tape::TapeArgs;

pub(crate) fn report_errors(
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
    if !boundary_matches(args, report) {
        errors.push("native replay did not stop on the requested frame or input".to_owned());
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

fn boundary_matches(args: &TapeArgs, report: &Value) -> bool {
    let Some(count) = report["frames_declared"]
        .as_str()
        .and_then(|n| n.parse::<u64>().ok())
    else {
        return false;
    };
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
        None => count,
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
            && rows
                .iter()
                .enumerate()
                .all(|(index, row)| row["frame"].as_u64() == Some((index as u64 + 1) * period))
    })
}

fn coordinate(value: &Value) -> Option<u16> {
    u16::try_from(crate::native_rss::json_int_or_whole_float(value)?).ok()
}

fn endpoint_matches(args: &TapeArgs, endpoint: &Value) -> bool {
    if let Some(map) = args.expect_map
        && coordinate(&endpoint["map"]).map(i64::from) != Some(map)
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
    matches!(endpoint["cell"].as_array().map(Vec::as_slice),
        Some([a,b]) if coordinate(a) == Some(x) && coordinate(b) == Some(y))
}
