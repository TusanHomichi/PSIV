//! Fuzz-ready entrypoints: raw bytes in, typed result out, never a panic.
//!
//! A `cargo fuzz` target calls these directly; the `fuzz_nopanic` tests drive
//! them with `proptest` on stable.

use crate::compose::{DocPatch, DocWire, decode_doc, parse_doc_patch};
use crate::error::{ErrorKind, Result};
use crate::node::Node;
use crate::ty::{DocSpec, Layout};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Parses JSON bytes, reporting syntax errors by position.
///
/// # Errors
///
/// [`ErrorKind::NotJson`].
pub fn json(data: &[u8]) -> Result<Value> {
    serde_json::from_slice(data).map_err(|e| {
        ErrorKind::NotJson {
            line: e.line(),
            column: e.column(),
        }
        .into()
    })
}

fn wire(doc: &DocSpec, v: Value) -> DocWire {
    match doc.layout {
        Layout::File => DocWire::File(v),
        Layout::Dir => DocWire::Dir(BTreeMap::from([("fuzz.json".to_owned(), v)])),
    }
}

/// Parses patch bytes for `doc` (one patch file of a merged directory).
///
/// # Errors
///
/// Syntax or shape errors.
pub fn patch_bytes(doc: &DocSpec, caps: &BTreeSet<String>, data: &[u8]) -> Result<DocPatch> {
    parse_doc_patch(doc, &wire(doc, json(data)?), caps)
}

/// Decodes base bytes for `doc` (one file of a merged directory).
///
/// # Errors
///
/// Syntax or decode errors.
pub fn doc_bytes(doc: &DocSpec, data: &[u8]) -> Result<Node> {
    decode_doc(doc, &wire(doc, json(data)?))
}
