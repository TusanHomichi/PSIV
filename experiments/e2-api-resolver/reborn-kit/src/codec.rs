//! Round-trippable authoring shorthands for record patches.
//!
//! A [`ShorthandCodec`] owns a few patch keys (`"replace"`, `"lines"`) and
//! the stored fields they rewrite. `expand` turns the shorthand into the
//! stored record when a pack loads; `encode` is its inverse for diff/export
//! and may decline. The law, checked by [`round_trip`]:
//! `expand(base, encode(base, edited)) == edited` whenever `encode` answers.
//!
//! Codecs see the asset layering ([`CodecCx::assets`]) because some
//! shorthands depend on which pack replaced which file (a live-palette
//! redirect is only valid if its index image is at least as new as the art).

use crate::source::RelPath;
use crate::spec::RecordKey;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::error::Error;

/// Boxed consumer error returned by a codec (downcast to the codec's type).
pub type CodecError = Box<dyn Error + Send + Sync>;

/// What a codec may know about the record it is expanding.
#[derive(Debug, Clone, Copy)]
pub struct CodecCx<'a> {
    /// Table name.
    pub table: &'static str,
    /// Record key.
    pub key: &'a RecordKey,
    /// Layer of the pack applying the patch (0 is the root).
    pub layer: usize,
    /// Every asset supplied so far and the newest layer that supplied it.
    pub assets: &'a BTreeMap<RelPath, usize>,
}

/// An authoring shorthand inside record patches of one table.
pub trait ShorthandCodec: Sync {
    /// Codec name for diagnostics.
    fn name(&self) -> &'static str;

    /// Patch keys this codec consumes.
    fn keys(&self) -> &'static [&'static str];

    /// Stored fields the codec rewrites; a plain edit of one of them in the
    /// same patch is a [`crate::ErrorKind::ShorthandConflict`].
    fn writes(&self) -> &'static [&'static str];

    /// Applies `shorthand` (only this codec's keys) to `base`, returning the
    /// whole stored record.
    fn expand(
        &self,
        cx: &CodecCx<'_>,
        base: &Value,
        shorthand: &Map<String, Value>,
    ) -> Result<Value, CodecError>;

    /// The shorthand that turns `base` into `edited`, or `None` when the
    /// change is not expressible (or touches fields outside [`Self::writes`]).
    fn encode(&self, cx: &CodecCx<'_>, base: &Value, edited: &Value) -> Option<Map<String, Value>>;
}

/// Outcome of checking the round-trip law on one `(base, edited)` pair.
#[derive(Debug, Clone, PartialEq)]
pub enum RoundTrip {
    /// `encode` declined; nothing to check.
    Declined,
    /// `expand(base, encode(base, edited)) == edited`; the shorthand used.
    Exact(Map<String, Value>),
    /// The law failed: the shorthand and what it expanded to.
    Mismatch {
        /// Shorthand produced by `encode`.
        shorthand: Map<String, Value>,
        /// What `expand` returned instead of `edited` (or its error text).
        expanded: Result<Value, String>,
    },
}

/// Checks the round-trip law for `codec` on one pair.
pub fn round_trip(
    codec: &dyn ShorthandCodec,
    cx: &CodecCx<'_>,
    base: &Value,
    edited: &Value,
) -> RoundTrip {
    let Some(shorthand) = codec.encode(cx, base, edited) else {
        return RoundTrip::Declined;
    };
    match codec.expand(cx, base, &shorthand) {
        Ok(expanded) if expanded == *edited => RoundTrip::Exact(shorthand),
        Ok(expanded) => RoundTrip::Mismatch {
            shorthand,
            expanded: Ok(expanded),
        },
        Err(e) => RoundTrip::Mismatch {
            shorthand,
            expanded: Err(e.to_string()),
        },
    }
}
