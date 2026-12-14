//! SHA-256 helpers (`sha2`) and Python-compatible JSON key formatting (`serde_json`).
//!
//! The v3 digest covers the exact bytes of the original JSON format.
//! `hashlib.sha256(json.dumps(key, sort_keys=True).encode("utf-8")).hexdigest()[:24]`.
//! Python's `json.dumps` uses `(", ", ": ")` separators, `ensure_ascii=True`,
//! and sorted keys; `key.json` uses `indent=2` with `(",", ": ")` and a
//! trailing newline.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use serde::Serialize;
use serde_json::ser::{Formatter, PrettyFormatter, Serializer};
use sha2::{Digest as _, Sha256};

fn hex_digest(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

pub(crate) fn sha256_bytes(bytes: &[u8]) -> String {
    hex_digest(&Sha256::digest(bytes))
}

pub(crate) fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_digest(&hasher.finalize()))
}

/// Write a `serde_json` string fragment with Python's `ensure_ascii=True`.
///
/// `serde_json` already escapes `0x00..=0x1f`, `"`, and `\` via
/// `write_char_escape` using the same sequences as Python; this handles `0x7f`
/// (DEL -> `\u007f`) and non-ASCII Unicode scalars (BMP -> `\uxxxx`, astral ->
/// UTF-16 surrogate pair `\ud8xx\udcxx`).
fn write_ensure_ascii_fragment<W: ?Sized + io::Write>(
    writer: &mut W,
    fragment: &str,
) -> io::Result<()> {
    let mut start = 0;
    for (idx, ch) in fragment.char_indices() {
        if (ch as u32) < 0x7f {
            continue;
        }
        if idx > start {
            writer.write_all(&fragment.as_bytes()[start..idx])?;
        }
        let mut units = [0u16; 2];
        for unit in ch.encode_utf16(&mut units) {
            write!(writer, "\\u{unit:04x}")?;
        }
        start = idx + ch.len_utf8();
    }
    if start < fragment.len() {
        writer.write_all(&fragment.as_bytes()[start..])?;
    }
    Ok(())
}

/// `serde_json` formatter matching Python's `json.dumps(obj, sort_keys=True)`:
/// `(", ", ": ")` separators and `ensure_ascii=True`.
struct PythonCompactFormatter;

impl Formatter for PythonCompactFormatter {
    fn write_string_fragment<W>(&mut self, writer: &mut W, fragment: &str) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        write_ensure_ascii_fragment(writer, fragment)
    }

    fn begin_array_value<W>(&mut self, writer: &mut W, first: bool) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_key<W>(&mut self, writer: &mut W, first: bool) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_value<W>(&mut self, writer: &mut W) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        writer.write_all(b": ")
    }
}

/// `serde_json` formatter matching Python's `json.dumps(obj, indent=2, sort_keys=True)`:
/// 2-space indentation, `(",", ": ")` separators, and `ensure_ascii=True`.
struct PythonPrettyFormatter<'a> {
    inner: PrettyFormatter<'a>,
}

impl PythonPrettyFormatter<'_> {
    fn new() -> Self {
        Self {
            inner: PrettyFormatter::new(),
        }
    }
}

impl Formatter for PythonPrettyFormatter<'_> {
    fn write_string_fragment<W>(&mut self, writer: &mut W, fragment: &str) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        write_ensure_ascii_fragment(writer, fragment)
    }

    fn begin_array<W>(&mut self, writer: &mut W) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.inner.begin_array(writer)
    }

    fn end_array<W>(&mut self, writer: &mut W) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.inner.end_array(writer)
    }

    fn begin_array_value<W>(&mut self, writer: &mut W, first: bool) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.inner.begin_array_value(writer, first)
    }

    fn end_array_value<W>(&mut self, writer: &mut W) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.inner.end_array_value(writer)
    }

    fn begin_object<W>(&mut self, writer: &mut W) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.inner.begin_object(writer)
    }

    fn end_object<W>(&mut self, writer: &mut W) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.inner.end_object(writer)
    }

    fn begin_object_key<W>(&mut self, writer: &mut W, first: bool) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.inner.begin_object_key(writer, first)
    }

    fn end_object_key<W>(&mut self, writer: &mut W) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.inner.end_object_key(writer)
    }

    fn begin_object_value<W>(&mut self, writer: &mut W) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.inner.begin_object_value(writer)
    }

    fn end_object_value<W>(&mut self, writer: &mut W) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        self.inner.end_object_value(writer)
    }
}

/// Serialize `value` identically to Python's `json.dumps(obj, sort_keys=True)`.
///
/// Callers must pass a value whose fields/map keys serialize in sorted order
/// (such as `EntryKey` with `BTreeMap` trees).
pub(crate) fn format_python_compact<T: Serialize>(value: &T) -> String {
    let mut buf = Vec::new();
    let mut serializer = Serializer::with_formatter(&mut buf, PythonCompactFormatter);
    value
        .serialize(&mut serializer)
        .expect("canonical JSON serialization to Vec<u8> cannot fail");
    String::from_utf8(buf).expect("Python ensure_ascii JSON is valid UTF-8")
}

/// Serialize `value` identically to Python's `json.dumps(obj, indent=2, sort_keys=True)`.
///
/// Callers must pass a value whose fields/map keys serialize in sorted order
/// (such as `EntryKey` with `BTreeMap` trees).
pub(crate) fn format_python_pretty<T: Serialize>(value: &T) -> String {
    let mut buf = Vec::new();
    let mut serializer = Serializer::with_formatter(&mut buf, PythonPrettyFormatter::new());
    value
        .serialize(&mut serializer)
        .expect("canonical JSON serialization to Vec<u8> cannot fail");
    String::from_utf8(buf).expect("Python ensure_ascii JSON is valid UTF-8")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::local_inputs::{EntryKey, KEY_FORMAT};

    #[test]
    fn fips_180_4_vectors() {
        assert_eq!(
            sha256_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            sha256_bytes(
                b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
            ),
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
        );
    }

    #[test]
    fn python_json_and_digest_match_byte_for_byte() {
        let mut trees = BTreeMap::new();
        trees.insert("b".to_owned(), "2".to_owned());
        trees.insert("a".to_owned(), "1".to_owned());
        let key = EntryKey {
            format: KEY_FORMAT,
            input: "runtime-pack".to_owned(),
            rom_sha256: "0".repeat(64),
            trees,
        };
        let compact = key.to_compact_json();
        assert_eq!(
            compact,
            "{\"format\": 3, \"input\": \"runtime-pack\", \"rom_sha256\": \"0000000000000000000000000000000000000000000000000000000000000000\", \"trees\": {\"a\": \"1\", \"b\": \"2\"}}"
        );
        assert_eq!(key.digest(), "0d1f05fc2d9a1468110db05e");
        let pretty = key.to_pretty_json();
        assert_eq!(
            pretty,
            "{\n  \"format\": 3,\n  \"input\": \"runtime-pack\",\n  \"rom_sha256\": \"0000000000000000000000000000000000000000000000000000000000000000\",\n  \"trees\": {\n    \"a\": \"1\",\n    \"b\": \"2\"\n  }\n}"
        );
    }

    #[test]
    fn python_json_handles_empty_trees() {
        let key = EntryKey {
            format: KEY_FORMAT,
            input: "runtime-pack".to_owned(),
            rom_sha256: "0".repeat(64),
            trees: BTreeMap::new(),
        };
        assert_eq!(
            key.to_compact_json(),
            "{\"format\": 3, \"input\": \"runtime-pack\", \"rom_sha256\": \"0000000000000000000000000000000000000000000000000000000000000000\", \"trees\": {}}"
        );
        assert_eq!(key.digest(), "f28640bd25cde967b4272f1a");
        assert_eq!(
            key.to_pretty_json(),
            "{\n  \"format\": 3,\n  \"input\": \"runtime-pack\",\n  \"rom_sha256\": \"0000000000000000000000000000000000000000000000000000000000000000\",\n  \"trees\": {}\n}"
        );
    }

    #[test]
    fn python_json_escapes_control_del_non_ascii_and_surrogates() {
        let mut trees = BTreeMap::new();
        trees.insert(
            "z/\"path\"\\\n\t\x08\x0c\r\x00\x1f".to_owned(),
            "v1".to_owned(),
        );
        trees.insert("a/\x7f/\u{00e9}/\u{1f600}".to_owned(), "v2".to_owned());
        let key = EntryKey {
            format: KEY_FORMAT,
            input: "pack\x7f\u{00e9}\u{1f600}".to_owned(),
            rom_sha256: "a".repeat(64),
            trees,
        };
        assert_eq!(
            key.to_compact_json(),
            "{\"format\": 3, \"input\": \"pack\\u007f\\u00e9\\ud83d\\ude00\", \"rom_sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\", \"trees\": {\"a/\\u007f/\\u00e9/\\ud83d\\ude00\": \"v2\", \"z/\\\"path\\\"\\\\\\n\\t\\b\\f\\r\\u0000\\u001f\": \"v1\"}}"
        );
        assert_eq!(key.digest(), "ed8d2e2cd8ae8b5609a4e4a8");
        assert_eq!(
            key.to_pretty_json(),
            "{\n  \"format\": 3,\n  \"input\": \"pack\\u007f\\u00e9\\ud83d\\ude00\",\n  \"rom_sha256\": \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\n  \"trees\": {\n    \"a/\\u007f/\\u00e9/\\ud83d\\ude00\": \"v2\",\n    \"z/\\\"path\\\"\\\\\\n\\t\\b\\f\\r\\u0000\\u001f\": \"v1\"\n  }\n}"
        );
    }
}
