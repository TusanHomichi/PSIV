//! Reading the oracle's two CSVs, at the widths `oracle/ram_map.json` gives.
//!
//! Direct port of `oracle/fixture/logs.py`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

use super::errors::FixtureError;
use crate::checks::{Row, load_with_headers};

/// Metadata entry for one column in `oracle/ram_map.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RamMapField {
    pub name: String,
    pub hex: bool,
}

/// Column map keyed by field name.
pub type RamMap = HashMap<String, RamMapField>;

/// Extract the file's own basename, stripping both `/` and `\` directory
/// prefixes identically on Linux, macOS, and Windows.
#[must_use]
pub fn portable_basename(raw: &str) -> &str {
    raw.rsplit(['/', '\\']).next().unwrap_or(raw)
}

/// A CSV from the oracle as row maps, minus its `#` provenance comments.
pub fn load_rows(path: &Path) -> Result<Vec<Row>, FixtureError> {
    load_with_headers(path)
        .map(|log| log.rows)
        .map_err(FixtureError)
}

/// The `#` provenance lines an oracle CSV opens with, verbatim: read up to
/// the first line that is not one, never the rows after it.
pub fn header_lines(path: &Path) -> Result<Vec<String>, FixtureError> {
    let file = File::open(path)
        .map_err(|err| FixtureError(format!("reading {}: {err}", path.display())))?;
    let reader = BufReader::new(file);
    let mut lines = Vec::new();
    for line in reader.lines() {
        let line =
            line.map_err(|err| FixtureError(format!("reading {}: {err}", path.display())))?;
        if !line.starts_with('#') {
            break;
        }
        lines.push(line);
    }
    Ok(lines)
}

/// Split a `PATH_FIELDS` header value into `(path, tail)` matching the exact
/// shapes `oracle/host/psiv_oracle.c` writes.
fn split_path_tail<'a>(field: &str, rest: &'a str) -> Option<(&'a str, &'a str)> {
    match field {
        "rng-trace" => Some((rest, "")),
        "rom" => {
            if let Some((path, digits)) = strip_trailing_kv(rest, "size=")
                && digits.bytes().all(|b| b.is_ascii_digit())
                && !digits.is_empty()
            {
                return Some((path, &rest[path.len()..]));
            }
            Some((rest, ""))
        }
        "tape" => {
            if let Some((before_frames, frames_digits)) = strip_trailing_kv(rest, "frames=")
                && !frames_digits.is_empty()
                && frames_digits.bytes().all(|b| b.is_ascii_digit())
                && let Some((path, steps_digits)) = strip_trailing_kv(before_frames, "steps=")
                && !steps_digits.is_empty()
                && steps_digits.bytes().all(|b| b.is_ascii_digit())
            {
                return Some((path, &rest[path.len()..]));
            }
            Some((rest, ""))
        }
        _ => None,
    }
}

/// Match `<prefix><ws><key><value>` from the end of `input`.
fn strip_trailing_kv<'a>(input: &'a str, key: &str) -> Option<(&'a str, &'a str)> {
    let key_start = input.rfind(key)?;
    let before_key = &input[..key_start];
    let prefix = before_key.trim_end();
    if prefix.len() == before_key.len() {
        return None;
    }
    let value = &input[key_start + key.len()..];
    Some((prefix, value))
}

/// A log's `#` lines, with every input named by its file and not its path.
///
/// `# rom=/somewhere/Phantasy Star IV (USA).md size=3145728` becomes
/// `# rom=Phantasy Star IV (USA).md size=3145728`, and likewise for `tape`
/// and `rng-trace`. Handles both `/` and `\` separators on every OS.
pub fn provenance_lines(path: &Path) -> Result<Vec<String>, FixtureError> {
    let mut out = Vec::new();
    for line in header_lines(path)? {
        let stripped = line.trim_start_matches(['#', ' ']);
        let Some((field, rest)) = stripped.split_once('=') else {
            out.push(line);
            continue;
        };
        let Some((raw_path, tail)) = split_path_tail(field, rest) else {
            out.push(line);
            continue;
        };
        let named = portable_basename(raw_path);
        out.push(format!("# {field}={named}{tail}"));
    }
    Ok(out)
}

/// Compute lowercase hex SHA-256 of a file using streaming 1 MiB reads.
pub fn sha256(path: &Path) -> Result<String, FixtureError> {
    let mut file = File::open(path)
        .map_err(|err| FixtureError(format!("reading {}: {err}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|err| FixtureError(format!("reading {}: {err}", path.display())))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

/// `{name: field}` from `oracle/ram_map.json`.
pub fn load_ram_map(path: &Path) -> Result<RamMap, FixtureError> {
    let text = fs::read_to_string(path)
        .map_err(|err| FixtureError(format!("reading {}: {err}", path.display())))?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|err| FixtureError(format!("parsing {}: {err}", path.display())))?;
    let fields = value
        .get("fields")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| FixtureError(format!("{}: missing 'fields' array", path.display())))?;
    let mut map = RamMap::with_capacity(fields.len());
    for entry in fields {
        let name = entry
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| FixtureError(format!("{}: field missing 'name'", path.display())))?;
        let hex = entry
            .get("hex")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        map.insert(
            name.to_owned(),
            RamMapField {
                name: name.to_owned(),
                hex,
            },
        );
    }
    Ok(map)
}

/// The RAM log, with each column read at the width the map gives it.
#[derive(Clone, Debug)]
pub struct Log {
    pub rows: Vec<Row>,
    pub map: RamMap,
    pub by_frame: HashMap<i64, usize>,
    columns: HashSet<String>,
}

impl Log {
    /// Index parsed CSV rows by their decimal `frame` column.
    pub fn new(rows: Vec<Row>, map: RamMap) -> Result<Self, FixtureError> {
        let mut by_frame = HashMap::with_capacity(rows.len());
        let mut columns = HashSet::new();
        for (idx, row) in rows.iter().enumerate() {
            let raw_frame = row
                .get("frame")
                .ok_or_else(|| FixtureError("CSV row missing 'frame' column".to_owned()))?;
            let frame = raw_frame
                .trim()
                .parse::<i64>()
                .map_err(|_| FixtureError(format!("invalid frame number {raw_frame:?}")))?;
            by_frame.insert(frame, idx);
            for key in row.keys() {
                columns.insert(key.clone());
            }
        }
        Ok(Self {
            rows,
            map,
            by_frame,
            columns,
        })
    }

    /// Whether the log carries the column at all (its group was on).
    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.map.contains_key(name) && self.columns.contains(name)
    }

    /// Whether `frame` is present in the log.
    #[must_use]
    pub fn contains_frame(&self, frame: i64) -> bool {
        self.by_frame.contains_key(&frame)
    }

    /// The column's text, as the host wrote it.
    pub fn raw(&self, frame: i64, name: &str) -> Result<&str, FixtureError> {
        let Some(&idx) = self.by_frame.get(&frame) else {
            return Err(FixtureError(format!("the log has no frame {frame}")));
        };
        self.rows[idx].get(name).map(String::as_str).ok_or_else(|| {
            FixtureError(format!(
                "the log has no column {name:?}; rerun the oracle with the group that carries it"
            ))
        })
    }

    /// The column as an integer, honouring its hex/dec rendering.
    pub fn num(&self, frame: i64, name: &str) -> Result<i64, FixtureError> {
        let text = self.raw(frame, name)?.trim();
        let is_hex = self.map.get(name).is_some_and(|field| field.hex);
        if is_hex {
            let digits = text
                .strip_prefix("0x")
                .or_else(|| text.strip_prefix("0X"))
                .unwrap_or(text);
            i64::from_str_radix(digits, 16).map_err(|_| {
                FixtureError(format!("invalid hex value {text:?} for {name} at f{frame}"))
            })
        } else {
            text.parse::<i64>().map_err(|_| {
                FixtureError(format!(
                    "invalid decimal value {text:?} for {name} at f{frame}"
                ))
            })
        }
    }

    /// A column the cartridge stores as a signed word (HP goes below 0).
    pub fn signed(&self, frame: i64, name: &str) -> Result<i64, FixtureError> {
        let value = self.num(frame, name)?;
        Ok(if value > 0x7FFF {
            value - 0x1_0000
        } else {
            value
        })
    }

    /// Whether the column differs from the previous frame in the log.
    ///
    /// A missing previous frame is not a change: `require_complete` is what
    /// keeps that from hiding a real move.
    #[must_use]
    pub fn changed(&self, frame: i64, name: &str) -> bool {
        let Some(&prev_idx) = self.by_frame.get(&(frame - 1)) else {
            return false;
        };
        let Some(&curr_idx) = self.by_frame.get(&frame) else {
            return false;
        };
        self.rows[prev_idx].get(name) != self.rows[curr_idx].get(name)
    }

    /// Insist every frame between `first` and `last` has a row.
    pub fn require_complete(&self, first: i64, last: i64) -> Result<(), FixtureError> {
        let mut missing_count = 0usize;
        let mut first_missing = None;
        for frame in first..=last {
            if !self.by_frame.contains_key(&frame) {
                missing_count += 1;
                if first_missing.is_none() {
                    first_missing = Some(frame);
                }
            }
        }
        if let Some(first_gap) = first_missing {
            return Err(FixtureError(format!(
                "the log is missing {missing_count} frame(s) between {first} and {last} \
                 (first: {first_gap}); a fixture needs a row for every frame, because a change \
                 is read against the frame before it"
            )));
        }
        Ok(())
    }
}
