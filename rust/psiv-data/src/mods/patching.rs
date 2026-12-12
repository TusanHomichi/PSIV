//! One document's sparse patch, both ways: the patch that turns a base
//! document into an edited one, and a patch applied to a base document.
//!
//! Both are the kit's own diff and apply against PSIV's type model
//! ([`super::spec`]), so a patch made here is exactly what the loader
//! accepts, and `apply(base, diff(base, x)) == x`.

use super::ModError;
use super::derived::reconcile_counts;
use super::spec::content_spec;
use kit_pack::RelPath;
use kit_pack::apply::{ApplyCx, History};
use kit_pack::compose::{DocWire, apply_doc, decode_doc, encode_doc, parse_doc_patch};
use kit_pack::error::SegRef;
use kit_pack::provenance::Off;
use kit_pack::ty::DocSpec;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The spec document of the pack file `target`.
fn doc_of(target: &str) -> Result<(&'static str, &'static DocSpec), ModError> {
    let unknown = || {
        ModError::new(
            "patch",
            target,
            format!("`{target}` is not a pack document a patch can change"),
        )
    };
    let path = RelPath::parse(target).map_err(|_| unknown())?;
    let owner = content_spec().owner(&path).ok_or_else(unknown)?;
    let spec = content_spec().pack();
    let (name, doc) = spec.docs.get_key_value(owner.spec).ok_or_else(unknown)?;
    Ok((name.as_str(), doc))
}

fn decoded(target: &str, doc: &DocSpec, value: &Value) -> Result<kit_pack::node::Node, ModError> {
    decode_doc(doc, &DocWire::File(value.clone()))
        .map_err(|e| ModError::new("patch", target, e.to_string()))
}

/// The sparse patch that turns `base` into `edited` (`None` when equal),
/// written with the dialogue and palette shorthands where they say the
/// edit ([`super::spec::codecs`]). `layer` is the patch's overlay layer and
/// `assets` the newest layer supplying each asset path, as a load sees them
/// (a live palette needs an index image as new as its art).
///
/// # Errors
///
/// `target` is no pack document, or either value does not fit its type.
pub fn diff_doc_json(
    target: &str,
    base: &Value,
    edited: &Value,
    layer: usize,
    assets: &BTreeMap<RelPath, usize>,
) -> Result<Option<Value>, ModError> {
    let (_, doc) = doc_of(target)?;
    let mut edited = edited.clone();
    super::derived::underive_counts(target, base, &mut edited);
    let base = decoded(target, doc, base)?;
    let edited = decoded(target, doc, &edited)?;
    let wire = content_spec()
        .diff_doc(target, &base, &edited, &BTreeSet::new(), layer, assets)
        .map_err(|e| ModError::new("patch", target, e.to_string()))?;
    wire.map(|wire| match wire {
        DocWire::File(value) => Ok(value),
        DocWire::Dir(_) => Err(ModError::new("patch", target, "not a one-file document")),
    })
    .transpose()
}

/// The file a new family member (a new map) is exported as: what a mod may
/// write of it. The builder's read-only fields at their defaults
/// (`format_version`) are left out.
///
/// # Errors
///
/// `target` is no family member, the value does not fit its type, or it
/// carries something a mod cannot write: a read-only field with a value of
/// its own, or a field the builder records about the cartridge (`id_hex`,
/// `record_offset`), which a new map leaves out.
pub fn added_doc_json(target: &str, value: &Value) -> Result<Value, ModError> {
    let (_, doc) = doc_of(target)?;
    let node = decoded(target, doc, value)?;
    content_spec()
        .added_doc(target, &node, &BTreeSet::new())
        .map_err(|e| ModError::new("patch", target, e.to_string()))
}

/// `base` with `patch` applied, the counts the builder derives kept in step.
///
/// # Errors
///
/// `target` is no pack document, or the patch does not fit its type or
/// its base.
pub fn apply_doc_json(target: &str, base: &Value, patch: &Value) -> Result<Value, ModError> {
    let (name, doc) = doc_of(target)?;
    let fail = |e: kit_pack::error::PatchError| ModError::new("patch", target, e.to_string());
    let mut node = decoded(target, doc, base)?;
    let caps = BTreeSet::new();
    let parsed = parse_doc_patch(doc, &DocWire::File(patch.clone()), &caps).map_err(fail)?;
    let mut history = History::default();
    let mut conflicts = Vec::new();
    let mut rec = Off;
    let mut cx = ApplyCx {
        mod_ix: 0,
        caps: &caps,
        home: None,
        history: &mut history,
        rec: &mut rec,
        conflicts: &mut conflicts,
        path: vec![SegRef::Doc(name)],
    };
    apply_doc(doc, &mut node, &parsed, &mut cx).map_err(fail)?;
    let DocWire::File(mut value) = encode_doc(doc, &node) else {
        return Err(ModError::new("patch", target, "not a one-file document"));
    };
    reconcile_counts(target, &mut value);
    Ok(value)
}
