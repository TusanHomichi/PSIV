//! A change may not carry a copy of the cartridge's tables or tiles (issue
//! #149).
//!
//! The ROM-derived tables live in the local runtime pack and never in the
//! tree (README, "License and third-party code"). Names and single numbers in
//! documents and tests are allowed; a table is not, and neither is art or a
//! committed ROM byte signature. Four checks read every text file of the
//! change, whatever its suffix:
//!
//! - **Removed copies.** A file whose content is a version of a table copy
//!   this repository once tracked fails, by its Git blob id
//!   (`REMOVED_BLOBS`). This needs no local input, so a revert of #149's
//!   removal fails on any clone.
//! - **Enemy records.** With the runtime pack present (`runtime-pack/`, or
//!   `PSIV_RUNTIME_PACK`, or `--pack`), an enemy's name - its symbol or
//!   display name, case and separators ignored - followed within
//!   `RECORD_WINDOW` characters by its HP and at least `RECORD_STATS` of its
//!   seven battle stats is one copied record. A file holding `TABLE_RECORDS`
//!   or more distinct records is a table and fails. The hand-transcribed
//!   records some tests seat stay well below that; the removed replay pack
//!   held 112. Without a pack this check says it was skipped.
//! - **Pixel-string tiles.** Eight consecutive string literals of exactly
//!   eight characters each (no space, at most sixteen distinct characters),
//!   separated only by commas, brackets and whitespace, are an 8x8 tile
//!   written as pixels, which is how cartridge art was once transcribed into
//!   source. Art loads from the pack; a test that wants a picture of a decoded
//!   tile compares its digest. Every eight contiguous rows are one tile. A
//!   synthetic picture - an ASCII test map - is listed by the digest of its
//!   rows (`SYNTHETIC_TILES`), so it is read in review once, and any other
//!   tile beside it still fails. No comment or other text in a file can
//!   exempt a tile. This needs no local input.
//! - **Committed ROM byte signatures (#461).** Under `rust/psiv-pack/src/`
//!   (the PNG magic header's file excepted), raw byte/hex `SIGNATURE`
//!   constants, `find_exactly(` opcode searches, and non-digest hex
//!   byte-sequence literals of five or more bytes fail; pin retail regions by
//!   `(offset, length, SHA-256)` instead. In `.rs` sources, constants and calls
//!   are read from Rust code tokens (a `.rs` source that does not lex fails
//!   unread); in any other file under the guarded tree, they are read by a
//!   whole-text typed scanner, the same way hex literals are. This needs no
//!   local input.
//!
//! Only paths and counts are printed; the pack's names and values never leave
//! the process.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use ra_ap_rustc_lexer::{LiteralKind, TokenKind};
use serde_json::Value;
use sha1::{Digest, Sha1};
use sha2::Sha256;

use crate::lex::{self, rust};
use crate::parallel;
use crate::text::{decode_lossy, is_space, pathlib};

/// The runtime pack, relative to the repository root.
const PACK: &str = "runtime-pack";
/// The enemy table, relative to the pack.
const ENEMIES: &str = "battle/enemies.json";

/// Every version of the copies #149 removed: the replay fixtures' pack (enemy,
/// skill, formation, equipment and technique records) and the Motavia sweep's
/// formation list (formation ids by encounter group).
pub const REMOVED_BLOBS: [&str; 11] = [
    "0dd5e7f1cfab372a18225323524562dee0921c50",
    "1161d5f29c0ecccd6d1c7c77bef6300084b60819",
    "2496a733d877dae73f7f7b3478d0177120beedc4",
    "314cdeb569e728557f7c21c6e10d992574f89021",
    "6b4354ed843a169b97cdc4fc6aaa17cab9922fbf",
    "96d1410095cf4cf36d507cb3bd4c9547e475c6cd",
    "9e5ca5e5ce2c8f7986a9e066b25638208669e24b",
    "bb5ec5bb036377d19e81a28d31d2faca0b661ac7",
    "bd3f90a6437385b4432c2986f20b6aa8f06dfde4",
    "d51fc428f1119b535ff9a17dbb7b5df2dd8d95f3",
    "daa1f27a905e2137824dd32017cd1b0b455063ea",
];

/// How far after a name, in characters, its values are looked for.
pub const RECORD_WINDOW: usize = 300;
/// The battle stats an enemy record is matched on, besides its HP.
pub const STATS: [&str; 7] = [
    "strength",
    "mental",
    "agility",
    "dexterity",
    "attack",
    "defense",
    "magic_defense",
];
/// How many of `STATS` must follow the name with the HP for one record.
pub const RECORD_STATS: usize = 4;
/// Distinct records that make a file a table.
pub const TABLE_RECORDS: usize = 16;
/// A name is matched across at most this many words (`DESRT LEACH`).
const NAME_WORDS: usize = 3;

/// The synthetic pictures the tree may hold, by `tile_digest`: test maps of
/// walls and floor drawn by hand, with no cartridge content. Add one only
/// after reading it.
pub const SYNTHETIC_TILES: [&str; 6] = [
    "803c0b3ee2762eb85c668d8afcc88721340cb8b424bfa81f5854ca3ab47bedf0", // rust/psiv-core/tests/determinism.rs
    "8f1b5495421b4c544ca84a45b0a41cf17e44c1a5aa9241c784bfe8478dbe79b5", // rust/psiv-core/tests/party.rs
    "bd495137a8e5e6f5e6e59baa7f8f63c1e2dda165bd29ec4e6c3a197dbb1086f6", // rust/psiv-core/tests/party.rs
    "48b4104d901183f4a154e9ffcd97b9f569c648315ccc090f5687d0e5d4e20fb5", // rust/psiv-core/tests/wrapping.rs
    "a71eb20503fa0e13a3e0d7d3e31a163c658e3cf2f811c6fdf065c7042f0f8c27", // packs/sandbox/battle/art/command_ui.json (all-0 synthetic blank)
    "89119b217462a2ecd6e2d0a7118062968da6f7b3fffe212938dd6f600396cbc8", // packs/sandbox/battle/art/damage_digits.json (all-e synthetic blank)
];

/// Extractor trees guarded against committed ROM byte signatures (#461).
const SIGNATURE_GUARD_PREFIXES: [&str; 1] = ["rust/psiv-pack/src/"];
/// Format-magic files exempt from the ROM-signature guard (PNG header).
const SIGNATURE_GUARD_EXEMPT: [&str; 1] = ["rust/psiv-pack/src/png.rs"];

/// A tile's row, `"xxxxxxxx"` or `'xxxxxxxx'`: exactly eight characters
/// other than its quote, a backslash or a line break, in matching quotes.
/// Every such literal in `text`, left to right, as `(start, end, row)`.
fn quoted_rows(text: &str) -> Vec<(usize, usize, &str)> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(quote) = text[at..].chars().next() {
        if matches!(quote, '"' | '\'') {
            let body = at + 1;
            let mut end = body;
            let mut count = 0;
            for c in text[body..].chars() {
                if count == 8 || c == quote || c == '\\' || c == '\n' {
                    break;
                }
                count += 1;
                end += c.len_utf8();
            }
            if count == 8 && text[end..].starts_with(quote) {
                found.push((at, end + 1, &text[body..end]));
                at = end + 1;
                continue;
            }
        }
        at += quote.len_utf8();
    }
    found
}

/// Whether `row` is a hexadecimal number of six digits, `0x` first.
fn is_hex_number(row: &str) -> bool {
    row.strip_prefix("0x")
        .is_some_and(|digits| digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The letters of a numbered name, `Frame` of `Frame001`: ASCII letters,
/// then ASCII digits to the end.
fn numbered_name(row: &str) -> Option<&str> {
    let letters = row.bytes().take_while(u8::is_ascii_alphabetic).count();
    let digits = &row[letters..];
    (letters > 0 && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| &row[..letters])
}

/// Every run of ASCII digits in `text`.
fn numbers(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_digit())
        .filter(|run| !run.is_empty())
}

/// A quoted run of five or more hex bytes, optionally one space apart,
/// starting at a quote at byte `at`: the run.
fn hex_bytes_at(text: &str, at: usize) -> Option<&str> {
    let body = text.get(at + 1..)?;
    let bytes = body.as_bytes();
    let mut end = 0;
    let mut count = 0;
    loop {
        let pair = bytes.get(end..end + 2)?;
        if !pair.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        end += 2;
        count += 1;
        let spaced = bytes.get(end) == Some(&b' ')
            && bytes
                .get(end + 1..end + 3)
                .is_some_and(|next| next.iter().all(u8::is_ascii_hexdigit));
        if spaced {
            end += 1;
        } else if !bytes
            .get(end..end + 2)
            .is_some_and(|next| next.iter().all(u8::is_ascii_hexdigit))
        {
            break;
        }
    }
    (count >= 5 && matches!(bytes.get(end), Some(b'"' | b'\''))).then(|| &body[..end])
}

/// `(offset, run)` of every quoted hex byte run in `text`, comments and
/// strings alike: a quote, the bytes, a quote.
fn hex_byte_literals(text: &str) -> Vec<(usize, &str)> {
    let mut found = Vec::new();
    let mut at = 0;
    while at < text.len() {
        if matches!(text.as_bytes()[at], b'"' | b'\'')
            && let Some(run) = hex_bytes_at(text, at)
        {
            found.push((at, run));
            at += run.len() + 2;
            continue;
        }
        at += text[at..].chars().next().map_or(1, char::len_utf8);
    }
    found
}

/// Whether `name` names a signature constant: `[A-Z0-9_]*SIGNATURE`.
fn is_signature_name(name: &str) -> bool {
    name.strip_suffix("SIGNATURE").is_some_and(|head| {
        head.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    })
}

/// Whether the code tokens from `value` open a raw-bytes value: a list or
/// tuple, a slice, a byte string, a quoted hex string, or Python's
/// `bytes.fromhex`, `bytes(` and `bytearray(`.
fn raw_bytes_value(code: &[rust::Token], value: usize, python: bool) -> bool {
    let text = |at: usize| code.get(at).map_or("", |token| token.text);
    let hex_string = code
        .get(value)
        .and_then(rust::string_content)
        .is_some_and(|content| {
            !content.is_empty() && content.bytes().all(|b| b.is_ascii_hexdigit() || b == b' ')
        });
    let open = match (code.get(value).map(|token| token.kind), text(value)) {
        (_, "[") => true,
        (_, "&") => !python && text(value + 1) == "[",
        (_, "(") => python,
        (_, "bytes") if python => {
            text(value + 1) == "(" || (text(value + 1) == "." && text(value + 2) == "fromhex")
        }
        (_, "bytearray") if python => text(value + 1) == "(",
        (
            Some(TokenKind::Literal {
                kind: LiteralKind::ByteStr { .. } | LiteralKind::RawByteStr { .. },
                ..
            }),
            _,
        ) => true,
        (_, literal) => python && literal.starts_with("b'"),
    };
    open || hex_string
}

/// `(offset)` of every raw-bytes signature constant among `code`, the
/// code tokens of `source`: `const NAME ... = value` (after an optional
/// `pub` or `pub(...)`) or `NAME (: type) = value` opening a line, the
/// value raw bytes; the second form is Python's, so its values are too.
fn signature_constants(source: &str, code: &[rust::Token]) -> Vec<usize> {
    let mut found = Vec::new();
    for (at, token) in code.iter().enumerate() {
        if !(token.kind == TokenKind::Ident && is_signature_name(token.text)) {
            continue;
        }
        let constant = at > 0 && code[at - 1].text == "const" && {
            let mut first = at - 1;
            if first > 0 && code[first - 1].text == ")" {
                while first > 0 && code[first - 1].text != "(" {
                    first -= 1;
                }
                first = first.saturating_sub(1);
            }
            if first > 0 && code[first - 1].text == "pub" {
                first -= 1;
            }
            lex::opens_line(source, code[first].offset)
        };
        let bare = !constant
            && lex::opens_line(source, token.offset)
            && matches!(code.get(at + 1).map(|next| next.text), Some("=" | ":"));
        if !constant && !bare {
            continue;
        }
        let equals = code[at + 1..]
            .iter()
            .take_while(|next| next.line == token.line)
            .position(|next| next.text == "=");
        if let Some(equals) = equals
            && raw_bytes_value(code, at + 1 + equals + 1, bare)
        {
            found.push(if constant {
                code[at - 1].offset
            } else {
                token.offset
            });
        }
    }
    found
}

/// `(offset)` of every `find_exactly(` call among `code`.
fn find_exactly_calls(code: &[rust::Token]) -> Vec<usize> {
    code.windows(2)
        .filter(|pair| pair[0].text == "find_exactly" && pair[1].text == "(")
        .map(|pair| pair[0].offset)
        .collect()
}

/// A name with case and separators dropped: `Desrt Leach` is `DESRTLEACH`.
fn normal(name: &str) -> String {
    name.to_uppercase()
        .chars()
        .filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        .collect()
}

/// The pack's enemies, keyed by normalized name.
struct Records {
    by_name: HashMap<String, BTreeSet<i64>>,
    values: HashMap<i64, (i64, [i64; 7])>,
    prefixes: HashSet<String>,
}

impl Records {
    fn new(enemies: &[Value]) -> Result<Self, String> {
        let mut by_name: HashMap<String, BTreeSet<i64>> = HashMap::new();
        let mut values = HashMap::new();
        let integer = |value: &Value, what: &str| {
            value
                .as_i64()
                .ok_or_else(|| format!("an enemy's {what} is not an integer"))
        };
        for enemy in enemies {
            let id = integer(&enemy["id"], "id")?;
            for field in ["symbol", "display_name"] {
                let key = normal(enemy.get(field).and_then(Value::as_str).unwrap_or_default());
                // A short name ("ZIO") is a word of ordinary prose too often.
                if key.len() >= 4 {
                    by_name.entry(key).or_default().insert(id);
                }
            }
            let mut stats = [0; 7];
            for (slot, stat) in stats.iter_mut().zip(STATS) {
                *slot = integer(&enemy["stats"][stat], stat)?;
            }
            values.insert(id, (integer(&enemy["hp"], "hp")?, stats));
        }
        let prefixes = by_name
            .keys()
            .flat_map(|key| (1..key.len()).map(|end| key[..end].to_owned()))
            .collect();
        Ok(Records {
            by_name,
            values,
            prefixes,
        })
    }

    fn load(pack: &Path) -> Result<Self, String> {
        let path = pack.join(ENEMIES);
        let text = fs::read_to_string(&path)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        let data: Value =
            serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
        let enemies = data["enemies"]
            .as_array()
            .ok_or_else(|| format!("{}: no enemies list", path.display()))?;
        Records::new(enemies)
    }

    /// Whether `after`, the text following the name, holds the record.
    fn matches(&self, enemy: i64, after: &str) -> bool {
        let (hp, stats) = self.values[&enemy];
        let mut counts: HashMap<i64, usize> = HashMap::new();
        for found in numbers(after) {
            // A number too long for a stat matches none.
            *counts.entry(found.parse().unwrap_or(-1)).or_default() += 1;
        }
        let mut take = |value: i64| match counts.get_mut(&value) {
            Some(count) if *count > 0 => {
                *count -= 1;
                true
            }
            _ => false,
        };
        if !take(hp) {
            return false;
        }
        stats.into_iter().filter(|value| take(*value)).count() >= RECORD_STATS
    }

    /// The distinct enemies whose record `text` carries.
    fn in_text(&self, text: &str) -> BTreeSet<i64> {
        let bytes = text.as_bytes();
        let mut words = Vec::new(); // (upper-case word, end offset)
        let mut index = 0;
        while index < bytes.len() {
            if !bytes[index].is_ascii_alphabetic() {
                index += 1;
                continue;
            }
            let start = index;
            while index < bytes.len() && bytes[index].is_ascii_alphanumeric() {
                index += 1;
            }
            words.push((text[start..index].to_ascii_uppercase(), index));
        }
        let mut found = BTreeSet::new();
        for first in 0..words.len() {
            let mut key = words[first].0.clone();
            let mut last = first;
            loop {
                for &enemy in self.by_name.get(&key).into_iter().flatten() {
                    let end = words[last].1;
                    let window = text[end..]
                        .char_indices()
                        .nth(RECORD_WINDOW)
                        .map_or(text.len(), |(at, _)| end + at);
                    if !found.contains(&enemy) && self.matches(enemy, &text[end..window]) {
                        found.insert(enemy);
                    }
                }
                if !self.prefixes.contains(&key)
                    || last - first + 1 >= NAME_WORDS
                    || last + 1 >= words.len()
                {
                    break;
                }
                last += 1;
                key.push_str(&words[last].0);
            }
        }
        found
    }
}

/// Whether `rows` count through one name (`Name1`, `Name2`, ...) or are all
/// hexadecimal numbers: a list the width of a tile's rows, not a picture.
fn numbered_names(rows: &[&str]) -> bool {
    if rows.iter().all(|row| is_hex_number(row)) {
        return true;
    }
    let mut names = HashSet::new();
    for row in rows {
        let Some(name) = numbered_name(row) else {
            return false;
        };
        names.insert(name);
    }
    names.len() == 1 && rows.iter().collect::<HashSet<_>>().len() == rows.len()
}

/// What `SYNTHETIC_TILES` pins: exactly these eight rows, in order.
pub fn tile_digest(rows: &[&str]) -> String {
    hex(&Sha256::digest(rows.join("\n").as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether `between`, the text between two rows, holds only what may sit
/// between two rows of one tile: whitespace, commas and brackets.
fn tile_separator(between: &str) -> bool {
    between
        .chars()
        .all(|c| is_space(c) || ",[](){}".contains(c))
}

/// The first line of every pixel-string tile `text` holds, those `allowed`
/// excluded. Every eight contiguous rows are a tile of their own: an exempt
/// one says nothing about the next.
pub fn tiles_in(text: &str, allowed: &[&str]) -> Vec<usize> {
    let mut found = Vec::new();
    let mut start = 0;
    let mut previous: Option<usize> = None;
    let mut rows: Vec<&str> = Vec::new();
    for (whole_start, whole_end, row) in quoted_rows(text) {
        if row.contains(' ') || row.chars().collect::<HashSet<_>>().len() > 16 {
            rows.clear();
            previous = None;
            continue;
        }
        if previous.is_none_or(|end| !tile_separator(&text[end..whole_start])) {
            rows.clear();
        }
        if rows.is_empty() {
            start = whole_start;
        }
        rows.push(row);
        previous = Some(whole_end);
        if rows.len() < 8 {
            continue;
        }
        if !numbered_names(&rows) && !allowed.contains(&tile_digest(&rows).as_str()) {
            found.push(text[..start].matches('\n').count() + 1);
        }
        rows.clear();
    }
    found
}

fn is_quoted_hex_bytes(rhs: &str, quote: char) -> bool {
    let Some(rest) = rhs.strip_prefix(quote) else {
        return false;
    };
    let Some(end) = rest.find(quote) else {
        return false;
    };
    let inner = &rest[..end];
    !inner.is_empty()
        && inner.bytes().any(|b| b.is_ascii_hexdigit())
        && inner.bytes().all(|b| b.is_ascii_hexdigit() || b == b' ')
}

fn is_raw_byte_string_prefix(rhs: &str, python: bool) -> bool {
    let br_hash_quote = rhs
        .strip_prefix("br")
        .is_some_and(|rest| rest.trim_start_matches('#').starts_with('"'));
    if rhs.starts_with("b\"") || br_hash_quote {
        return true;
    }
    python
        && (rhs.starts_with("b'")
            || rhs.starts_with("br'")
            || rhs.starts_with("rb\"")
            || rhs.starts_with("rb'"))
}

fn is_line_space(c: char) -> bool {
    c.is_whitespace() && c != '\n'
}

fn text_raw_bytes_rhs(rhs: &str, python: bool) -> bool {
    if is_quoted_hex_bytes(rhs, '"') || (python && is_quoted_hex_bytes(rhs, '\'')) {
        return true;
    }
    if rhs.starts_with('[') || is_raw_byte_string_prefix(rhs, python) {
        return true;
    }
    if !python {
        return rhs.starts_with("&[");
    }
    if rhs.starts_with('(') {
        return true;
    }
    if let Some(after) = rhs.strip_prefix("bytes.fromhex")
        && after
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_')
    {
        return true;
    }
    ["bytes", "bytearray"].into_iter().any(|prefix| {
        rhs.strip_prefix(prefix)
            .is_some_and(|after| after.trim_start().starts_with('('))
    })
}

fn strip_rust_const_prefix(slice: &str) -> Option<&str> {
    let mut rest = slice;
    if let Some(after_pub) = rest.strip_prefix("pub") {
        let after_vis = if let Some(after_paren) = after_pub.strip_prefix('(') {
            let close = after_paren.find(')')?;
            &after_paren[close + 1..]
        } else {
            after_pub
        };
        if !after_vis.starts_with(char::is_whitespace) {
            return None;
        }
        rest = after_vis.trim_start();
    }
    let after_const = rest.strip_prefix("const")?;
    after_const
        .starts_with(char::is_whitespace)
        .then(|| after_const.trim_start())
}

/// Whole-text scanner for `SIGNATURE` constants in guarded non-`.rs` files.
fn text_signature_constants(text: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let mut line_offset = 0;
    let mut claimed_until = 0;
    for raw_line in text.split_inclusive('\n') {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim_start_matches(is_line_space);
        let leading = line.len() - trimmed.len();
        let line_abs = line_offset + leading;
        if line_abs < claimed_until {
            line_offset += raw_line.len();
            continue;
        }
        let tail = &text[line_abs..];
        let matched = if let Some(after_const) = strip_rust_const_prefix(tail) {
            let after_const_abs = line_abs + (tail.len() - after_const.len());
            let ident_len = after_const
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            let ident = &after_const[..ident_len];
            let boundary = after_const[ident_len..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric() && c != '_');
            let ident_line_tail = after_const[ident_len..].split('\n').next().unwrap_or("");
            let is_const = is_signature_name(ident)
                && boundary
                && ident_line_tail.find('=').is_some_and(|eq| {
                    let eq_abs = after_const_abs + ident_len + eq;
                    let rhs = &text[eq_abs + 1..];
                    !rhs.starts_with('=') && text_raw_bytes_rhs(rhs.trim_start(), false)
                });
            if is_const {
                claimed_until = after_const_abs + ident_len;
            }
            is_const
        } else {
            let ident_len = trimmed
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                .count();
            let ident = &trimmed[..ident_len];
            let boundary = trimmed[ident_len..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric() && c != '_');
            let rest = trimmed[ident_len..].trim_start_matches(is_line_space);
            let rest_abs = line_abs + (trimmed.len() - rest.len());
            let eq_abs = if rest.starts_with('=') {
                Some(rest_abs)
            } else if let Some(after_colon) = rest.strip_prefix(':') {
                after_colon.find('=').and_then(|eq| {
                    let annotation = after_colon[..eq].trim_matches(is_line_space);
                    (!annotation.is_empty()).then_some(rest_abs + 1 + eq)
                })
            } else {
                None
            };
            is_signature_name(ident)
                && boundary
                && eq_abs.is_some_and(|at| {
                    let rhs = &text[at + 1..];
                    !rhs.starts_with('=') && text_raw_bytes_rhs(rhs.trim_start(), true)
                })
        };
        if matched {
            found.push(line_abs);
        }
        line_offset += raw_line.len();
    }
    found
}

/// Whole-text scanner for `find_exactly(` calls in guarded non-`.rs` files.
fn text_find_exactly_calls(text: &str) -> Vec<usize> {
    const NAME: &str = "find_exactly";
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(relative) = text[at..].find(NAME) {
        let start = at + relative;
        let after = start + NAME.len();
        let word_start = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_');
        if word_start && text[after..].trim_start().starts_with('(') {
            found.push(start);
        }
        at = after;
    }
    found
}

/// `(line, reason)` for committed ROM byte signatures in extractor source (#461).
pub fn rom_signatures_in(name: &str, text: &str) -> BTreeSet<(usize, String)> {
    let mut found = BTreeSet::new();
    if !SIGNATURE_GUARD_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
        || SIGNATURE_GUARD_EXEMPT.contains(&name)
    {
        return found;
    }
    let line = |at: usize| text[..at].matches('\n').count() + 1;
    let (sig_offsets, call_offsets) = if name.ends_with(".rs") {
        let tokens = rust::tokens(text);
        if let Some(error) = tokens.iter().find_map(rust::error) {
            found.insert((
                1,
                format!("does not lex, so its signatures are unread: {error}"),
            ));
            return found;
        }
        let code = rust::code_tokens(&tokens);
        (signature_constants(text, &code), find_exactly_calls(&code))
    } else {
        (
            text_signature_constants(text),
            text_find_exactly_calls(text),
        )
    };
    for at in sig_offsets {
        let reason = "raw byte/hex SIGNATURE constant (pin by offset, length and SHA-256, #461)";
        found.insert((line(at), reason.to_owned()));
    }
    for at in call_offsets {
        let reason = "find_exactly opcode search (use a fixed-offset SHA-256 pin, #461)";
        found.insert((line(at), reason.to_owned()));
    }
    for (at, raw) in hex_byte_literals(text) {
        let digits = raw.replace(' ', "");
        if !raw.contains(' ') && matches!(digits.len(), 40 | 64) {
            continue; // Git SHA-1 or SHA-256 digest, not ROM bytes
        }
        if digits.chars().all(|c| matches!(c, '0' | '1')) {
            continue; // synthetic bit string (e.g. bitstream unit tests)
        }
        let reason = format!(
            "committed {}-byte hex literal (pin by offset, length and SHA-256, #461)",
            digits.len() / 2
        );
        found.insert((line(at), reason));
    }
    found
}

/// Git's id for a file with this content.
pub fn blob_id(data: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(format!("blob {}\0", data.len()).as_bytes());
    hasher.update(data);
    hex(&hasher.finalize())
}

/// The pack to read: `pack` when given, else `PSIV_RUNTIME_PACK`, else
/// `runtime-pack/` under `root`; with how to name it in the summary.
fn pack_dir(root: &Path, pack: Option<&Path>) -> (PathBuf, String) {
    let given = pack.map(Path::to_path_buf).or_else(|| {
        env::var_os("PSIV_RUNTIME_PACK")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    });
    match given {
        Some(pack) => {
            let shown = pathlib(&format!(
                "{}/{ENEMIES}",
                pack.to_string_lossy().replace('\\', "/")
            ));
            (pack, shown)
        }
        None => (root.join(PACK), format!("{PACK}/{ENEMIES}")),
    }
}

/// One file's problems, and whether its records were read.
fn check_file(
    root: &Path,
    name: &str,
    records: Option<&Records>,
    removed: &[&str],
) -> (Vec<String>, bool) {
    let path = root.join(name);
    let mut problems = Vec::new();
    if !path.is_file() {
        return (problems, false);
    }
    let Ok(data) = fs::read(&path) else {
        return (problems, false);
    };
    if removed.contains(&blob_id(&data).as_str()) {
        problems.push(format!(
            "{name}:1: a copy of the battle tables #149 removed from the tree"
        ));
        return (problems, false);
    }
    if data.contains(&0) {
        return (problems, false);
    }
    let text = decode_lossy(&data);
    for line in tiles_in(&text, &SYNTHETIC_TILES) {
        problems.push(format!(
            "{name}:{line}: an 8x8 tile written as pixel strings (load art from the pack, or compare a digest; a synthetic picture goes in SYNTHETIC_TILES; #149)"
        ));
    }
    for (line, reason) in rom_signatures_in(name, &text) {
        problems.push(format!("{name}:{line}: {reason}"));
    }
    let Some(records) = records else {
        return (problems, false);
    };
    let count = records.in_text(&text).len();
    if count >= TABLE_RECORDS {
        problems.push(format!(
            "{name}:1: {count} enemy records of the runtime pack's battle tables (a table copied from the cartridge; keep it in the local pack, #149)"
        ));
    }
    (problems, true)
}

/// `(problem lines, summary)` for `files` at `root`; Err when the pack's
/// enemy table is present but cannot be read.
pub fn run(
    root: &Path,
    pack: Option<&Path>,
    files: &[String],
) -> Result<(Vec<String>, String), String> {
    let (pack, shown) = pack_dir(root, pack);
    let records = if pack.join(ENEMIES).is_file() {
        Some(Records::load(&pack)?)
    } else {
        None
    };
    let results = parallel::map(files, |name| {
        check_file(root, name, records.as_ref(), &REMOVED_BLOBS)
    });
    let scanned = results.iter().filter(|(_, read)| *read).count();
    let problems: Vec<String> = results
        .into_iter()
        .flat_map(|(problems, _)| problems)
        .collect();
    let summary = if records.is_some() {
        format!(
            "rom tables: {scanned} file(s) scanned, {} problem(s)",
            problems.len()
        )
    } else {
        format!("rom tables: removed copies and tiles checked; records skipped (no {shown})")
    };
    Ok((problems, summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Eight rows of a tile, quoted and comma-separated, built at run time so
    /// this file holds no tile of its own.
    fn tile(rows: &str) -> String {
        rows.split(' ')
            .map(|row| format!("\"{row}\""))
            .collect::<Vec<_>>()
            .join(",\n")
    }

    #[test]
    fn tiles_are_found_unless_numbered_or_allowed() {
        let picture = "..1111.. .1....1. 1......1 1.1..1.1 1......1 1.1111.1 .1....1. ..1111..";
        let text = format!("x\n[{}]\n", tile(picture));
        assert_eq!(tiles_in(&text, &[]), [2]);
        let rows: Vec<&str> = picture.split(' ').collect();
        assert!(tiles_in(&text, &[tile_digest(&rows).as_str()]).is_empty());
        let names = "Frame001 Frame002 Frame003 Frame004 Frame005 Frame006 Frame007 Frame008";
        assert!(tiles_in(&tile(names), &[]).is_empty());
        let broken = format!(
            "{}; {}",
            tile("..1111.. .1....1. 1......1 1.1..1.1"),
            tile("1......1 1.1111.1 .1....1. ..1111..")
        );
        assert!(tiles_in(&broken, &[]).is_empty());
    }

    #[test]
    fn a_removed_copy_fails_without_a_pack() {
        // A name with spaces, as a checkout's can have.
        let scratch = psiv_testkit::scratch_dir("check-removed");
        let root = scratch.join("psiv-check removed");
        fs::create_dir_all(&root).unwrap_or_default();
        let content = b"a removed copy\n";
        fs::write(root.join("file.txt"), content).unwrap_or_default();
        let removed = [blob_id(content)];
        let removed = [removed[0].as_str()];
        let (problems, _) = check_file(&root, "file.txt", None, &removed);
        assert_eq!(
            problems,
            ["file.txt:1: a copy of the battle tables #149 removed from the tree"]
        );
        fs::write(root.join("file.txt"), b"a removed copy\n ").unwrap_or_default();
        assert!(check_file(&root, "file.txt", None, &removed).0.is_empty());
    }

    #[test]
    fn blob_ids_match_git() {
        assert_eq!(blob_id(b""), "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391");
        assert_eq!(
            blob_id(b"hello\n"),
            "ce013625030ba8dba906f756967f9e9ca394464a"
        );
    }

    #[test]
    fn signatures_are_guarded_in_extractor_trees_only() {
        let text = "const PNG_SIGNATURE: [u8; 4] = [0x89, 0x50, 0x4e, 0x47];\nfind_exactly(rom, x);\nlet a = \"0011223344\";\nlet b = \"0101010101\";\n";
        let found: Vec<usize> = rom_signatures_in("rust/psiv-pack/src/x.rs", text)
            .into_iter()
            .map(|(line, _)| line)
            .collect();
        assert_eq!(found, [1, 2, 3]);
        assert!(rom_signatures_in("rust/psiv-core/src/x.rs", text).is_empty());
        assert!(rom_signatures_in("rust/psiv-pack/src/png.rs", text).is_empty());
    }

    #[test]
    fn records_need_hp_and_four_stats_after_the_name() {
        let enemies: Vec<Value> = serde_json::from_str(
            r#"[{"id": 1, "symbol": "DESRT_LEACH", "display_name": "Desrt Leach", "hp": 120,
                 "stats": {"strength": 31, "mental": 7, "agility": 12, "dexterity": 9, "attack": 44, "defense": 18, "magic_defense": 3}}]"#,
        )
        .unwrap_or_default();
        let records = Records::new(&enemies).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(records.in_text("Desrt Leach: 120 hp, 31 7 12 9").len(), 1);
        assert!(records.in_text("Desrt Leach: 120 hp, 31 7 12").is_empty());
        assert!(records.in_text("DESRT LEACH 31 7 12 9 44").is_empty());
    }
}
