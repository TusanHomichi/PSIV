//! Shared helpers for reading oracle CSV logs and stepping the cartridge RNG.
//!
//! Ported from `oracle/checks.py` (kept on disk while `oracle/verify.sh` still
//! imports it).

use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// One parsed CSV log row keyed by column header name.
pub type Row = HashMap<String, String>;

/// Parsed CSV log preserving header order and rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsvLog {
    pub headers: Vec<String>,
    pub rows: Vec<Row>,
}

/// Load a CSV file as row maps, skipping leading/interleaved `#` comment lines.
pub fn load(path: &Path) -> Result<Vec<Row>, String> {
    load_with_headers(path).map(|log| log.rows)
}

/// Load a CSV file with both headers and row maps, skipping `#` comment lines.
pub fn load_with_headers(path: &Path) -> Result<CsvLog, String> {
    let text =
        fs::read_to_string(path).map_err(|err| format!("reading {}: {err}", path.display()))?;
    parse_csv_with_headers(&text)
}

/// Parse CSV text into header names and row maps, skipping `#` comment lines.
pub fn parse_csv_with_headers(text: &str) -> Result<CsvLog, String> {
    let mut lines = text.lines().filter(|line| !line.starts_with('#'));
    let Some(header_line) = lines.next() else {
        return Ok(CsvLog {
            headers: Vec::new(),
            rows: Vec::new(),
        });
    };
    let headers = parse_csv_line(header_line);
    let mut rows = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let values = parse_csv_line(line);
        let mut row = HashMap::with_capacity(headers.len());
        for (idx, header) in headers.iter().enumerate() {
            let value = values.get(idx).cloned().unwrap_or_default();
            row.insert(header.clone(), value);
        }
        rows.push(row);
    }
    Ok(CsvLog { headers, rows })
}

/// Parse one RFC-4180 style CSV line (supports quoted fields and `""` escapes).
fn parse_csv_line(line: &str) -> Vec<String> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars().peekable();
    let mut in_quotes = false;
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                current.push(ch);
            }
        } else if ch == ',' {
            fields.push(std::mem::take(&mut current));
        } else if ch == '"' && current.is_empty() {
            in_quotes = true;
        } else {
            current.push(ch);
        }
    }
    fields.push(current);
    fields
}

/// Index rows by their decimal `frame` column.
pub fn by_frame(rows: &[Row]) -> Result<HashMap<i64, &Row>, String> {
    let mut out = HashMap::with_capacity(rows.len());
    for row in rows {
        let raw = row
            .get("frame")
            .ok_or_else(|| "CSV row missing 'frame' column".to_owned())?;
        let frame = raw
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("invalid frame number {raw:?}"))?;
        out.insert(frame, row);
    }
    Ok(out)
}

/// `UpdateRNGSeed`, `ps4.asm:86066-86092`.
///
/// Substitutes `$2A6D365B` when the low word is zero, multiplies the longword
/// by 41 (wrapping 32-bit), then stores `(lo + hi) & $FFFF` in the high word
/// and `lo` in the low word.
#[must_use]
pub const fn update_rng_seed(seed: u32) -> u32 {
    let mut d1 = seed;
    if (d1 & 0xFFFF) == 0 {
        d1 = 0x2A6D_365B;
    }
    d1 = d1.wrapping_mul(41);
    let lo = d1 & 0xFFFF;
    let hi = (d1 >> 16) & 0xFFFF;
    ((lo.wrapping_add(hi) & 0xFFFF) << 16) | lo
}

/// How many `UpdateRNGSeed` applications turn seed `a` into seed `b`.
///
/// Zero is a valid answer when the VBlank handler did not run. Returns `None`
/// if `b` is not reached within `max_calls` steps.
#[must_use]
pub fn rng_calls(a: u32, b: u32, max_calls: usize) -> Option<usize> {
    if a == b {
        return Some(0);
    }
    let mut x = a;
    for i in 1..=max_calls {
        x = update_rng_seed(x);
        if x == b {
            return Some(i);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_rng_seed_matches_cartridge_vectors() {
        assert_eq!(update_rng_seed(0x0000_0000), 0x8010_B493);
        assert_eq!(update_rng_seed(0x0001_0000), 0x8010_B493);
        assert_eq!(update_rng_seed(0x1234_5678), 0xC399_D938);
        assert_eq!(update_rng_seed(0x6EA5_6A13), 0xB588_FD0B);
        assert_eq!(update_rng_seed(0xFFFF_FFFF), 0xFFD6_FFD7);
    }

    #[test]
    fn rng_calls_counts_steps_and_bounds_search() {
        let s0 = 0x1234_5678;
        let s1 = update_rng_seed(s0);
        let s3 = update_rng_seed(update_rng_seed(s1));
        assert_eq!(rng_calls(s0, s0, 32), Some(0));
        assert_eq!(rng_calls(s0, s1, 32), Some(1));
        assert_eq!(rng_calls(s0, s3, 32), Some(3));
        assert_eq!(rng_calls(s0, s3, 2), None);
    }

    #[test]
    fn parse_csv_skips_comments_and_indexes_by_frame() {
        let text = "# comment\nframe,mark,val\n10,.,\"a,b\"\n# mid\n11,go,42\n";
        let log = parse_csv_with_headers(text).unwrap();
        assert_eq!(log.headers, vec!["frame", "mark", "val"]);
        assert_eq!(log.rows.len(), 2);
        assert_eq!(log.rows[0]["val"], "a,b");
        let indexed = by_frame(&log.rows).unwrap();
        assert_eq!(indexed[&11]["mark"], "go");
    }
}
