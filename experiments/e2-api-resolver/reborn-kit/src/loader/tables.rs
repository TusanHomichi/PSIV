//! Record extraction from root tables and patch application from overlays.

use crate::codec::CodecCx;
use crate::error::{ErrorKind, KitError, Location};
use crate::json::{FileId, JsonPointer, Member, Node, NodeKind};
use crate::source::RelPath;
use crate::spec::{KeyField, KeyKind, KeyPart, KeyProblem, RecordKey, TableLayout, TableSpec};
use serde_json::Map;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Operators a record patch may use.
pub const OP_ADD: &str = "$add";
/// Removes a record; the only accepted value is `true`.
pub const OP_DELETE: &str = "$delete";

pub(super) struct Slot {
    pub(super) node: Node,
    pub(super) created: Location,
}

#[derive(Default)]
pub(super) struct TableState {
    records: BTreeMap<RecordKey, Slot>,
}

pub(super) struct PatchCx<'a> {
    pub(super) spec: &'static TableSpec,
    pub(super) layer: usize,
    pub(super) file: FileId,
    pub(super) asset_layers: &'a BTreeMap<RelPath, usize>,
}

fn loc(file: FileId, node_origin: crate::json::Origin, pointer: JsonPointer) -> Location {
    let file = if node_origin.file.is_synthetic() {
        file
    } else {
        node_origin.file
    };
    Location {
        file,
        span: node_origin.span,
        pointer,
    }
}

fn err(kind: ErrorKind, at: Location) -> KitError {
    KitError::new(kind, Some(at))
}

fn key_part_of(node: &Node, kind: KeyKind) -> Result<KeyPart, KeyProblem> {
    match (&node.kind, kind) {
        (NodeKind::Number(n), KeyKind::Int) => {
            n.as_i64().map(KeyPart::Int).ok_or(KeyProblem::NotInteger)
        }
        (NodeKind::String(s), KeyKind::Str) if !s.is_empty() => Ok(KeyPart::Str(s.clone())),
        (NodeKind::String(_), KeyKind::Str) => Err(KeyProblem::Empty),
        _ => Err(KeyProblem::NotInteger),
    }
}

fn key_fields(spec: &TableSpec) -> Vec<KeyField> {
    match spec.layout {
        TableLayout::KeyedArray { keys, .. } => keys.to_vec(),
        TableLayout::FilePerRecord { key } => vec![key],
        TableLayout::KeyedObject { .. } | TableLayout::NestedObject { .. } => Vec::new(),
    }
}

impl TableState {
    pub(super) fn nodes(&self) -> BTreeMap<RecordKey, Node> {
        self.records
            .iter()
            .map(|(k, slot)| (k.clone(), slot.node.clone()))
            .collect()
    }

    fn insert(
        &mut self,
        spec: &TableSpec,
        key: RecordKey,
        node: Node,
        at: Location,
    ) -> Result<(), KitError> {
        if let Some(existing) = self.records.get(&key) {
            return Err(err(
                ErrorKind::DuplicateRecord {
                    table: spec.name,
                    key,
                    first: existing.created.clone(),
                },
                at,
            ));
        }
        if let Some(op) = node
            .as_object()
            .and_then(|m| m.iter().find(|m| m.key.starts_with('$')))
        {
            let at = loc(at.file, op.key_origin, at.pointer.child(op.key.clone()));
            return Err(err(ErrorKind::OperatorInRoot { op: op.key.clone() }, at));
        }
        self.records.insert(key, Slot { node, created: at });
        Ok(())
    }

    /// Extracts every record of one root table file.
    pub(super) fn add_root_file(
        &mut self,
        spec: &'static TableSpec,
        file: FileId,
        root: &Node,
    ) -> Vec<KitError> {
        let mut errors = Vec::new();
        let shape = |expected| {
            err(
                ErrorKind::TableShape {
                    table: spec.name,
                    expected,
                },
                loc(file, root.origin, JsonPointer::root()),
            )
        };
        match spec.layout {
            TableLayout::KeyedObject { key } => {
                let Some(members) = root.as_object() else {
                    return vec![shape("an object of records")];
                };
                for m in members {
                    let at = loc(file, m.key_origin, JsonPointer::root().child(m.key.clone()));
                    match RecordKey::parse(&m.key, &[key]) {
                        Ok(k) => errors.extend(self.insert(spec, k, m.value.clone(), at).err()),
                        Err(problem) => errors.push(invalid_key(spec, &m.key, problem, at)),
                    }
                }
            }
            TableLayout::NestedObject { levels } => {
                self.add_nested(
                    spec,
                    file,
                    root,
                    levels,
                    &mut Vec::new(),
                    &JsonPointer::root(),
                    &mut errors,
                );
            }
            TableLayout::KeyedArray { at, keys, dense } => {
                let base = JsonPointer::parse(at).unwrap_or_default();
                let Some(items) = root.pointer(&base).and_then(Node::as_array) else {
                    return vec![shape("an array of records at its declared pointer")];
                };
                for (index, item) in items.iter().enumerate() {
                    let pointer = base.child(index.to_string());
                    let at = loc(file, item.origin, pointer);
                    let key = match key_from_fields(item, keys) {
                        Ok(k) => k,
                        Err((raw, problem)) => {
                            errors.push(invalid_key(spec, &raw, problem, at));
                            continue;
                        }
                    };
                    let expected = i64::try_from(index).unwrap_or(i64::MAX);
                    if dense && key != RecordKey::int(expected) {
                        errors.push(err(
                            ErrorKind::DenseKeyGap {
                                table: spec.name,
                                expected,
                                found: key,
                            },
                            at,
                        ));
                        continue;
                    }
                    errors.extend(self.insert(spec, key, item.clone(), at).err());
                }
            }
            TableLayout::FilePerRecord { key } => {
                let at = loc(file, root.origin, JsonPointer::root());
                match key_from_fields(root, &[key]) {
                    Ok(k) => errors.extend(self.insert(spec, k, root.clone(), at).err()),
                    Err((raw, problem)) => errors.push(invalid_key(spec, &raw, problem, at)),
                }
            }
        }
        errors
    }

    #[allow(clippy::too_many_arguments)]
    fn add_nested(
        &mut self,
        spec: &'static TableSpec,
        file: FileId,
        node: &Node,
        levels: &[KeyKind],
        prefix: &mut Vec<KeyPart>,
        pointer: &JsonPointer,
        errors: &mut Vec<KitError>,
    ) {
        let Some(members) = node.as_object() else {
            errors.push(err(
                ErrorKind::TableShape {
                    table: spec.name,
                    expected: "nested objects of records",
                },
                loc(file, node.origin, pointer.clone()),
            ));
            return;
        };
        let depth = prefix.len();
        for m in members {
            let child = pointer.child(m.key.clone());
            let at = loc(file, m.key_origin, child.clone());
            match KeyPart::parse(&m.key, levels[depth]) {
                Err(problem) => errors.push(invalid_key(spec, &m.key, problem, at)),
                Ok(part) => {
                    prefix.push(part);
                    if prefix.len() == levels.len() {
                        let key = RecordKey(prefix.clone());
                        errors.extend(self.insert(spec, key, m.value.clone(), at).err());
                    } else {
                        self.add_nested(spec, file, &m.value, levels, prefix, &child, errors);
                    }
                    prefix.pop();
                }
            }
        }
    }

    /// Applies one overlay patch file: `{ "<key>": op, ... }`.
    pub(super) fn apply_patch_file(
        &mut self,
        cx: &PatchCx<'_>,
        root: &Node,
        touched: &mut BTreeMap<(&'static str, RecordKey), Location>,
    ) -> Vec<KitError> {
        let spec = cx.spec;
        let Some(members) = root.as_object() else {
            return vec![err(
                ErrorKind::TableShape {
                    table: spec.name,
                    expected: "an object of record patches",
                },
                loc(cx.file, root.origin, JsonPointer::root()),
            )];
        };
        let mut errors = Vec::new();
        let kinds = spec.key_kinds();
        for m in members {
            let pointer = JsonPointer::root().child(m.key.clone());
            let at = loc(cx.file, m.key_origin, pointer.clone());
            let key = match RecordKey::parse(&m.key, &kinds) {
                Ok(k) => k,
                Err(problem) => {
                    errors.push(invalid_key(spec, &m.key, problem, at));
                    continue;
                }
            };
            if let Some(first) = touched.get(&(spec.name, key.clone())) {
                errors.push(err(
                    ErrorKind::DuplicateRecord {
                        table: spec.name,
                        key,
                        first: first.clone(),
                    },
                    at,
                ));
                continue;
            }
            touched.insert((spec.name, key.clone()), at.clone());
            if let Err(e) = self.apply_op(cx, key, m, &pointer) {
                errors.push(e);
            }
        }
        errors
    }

    fn apply_op(
        &mut self,
        cx: &PatchCx<'_>,
        key: RecordKey,
        m: &Member,
        pointer: &JsonPointer,
    ) -> Result<(), KitError> {
        let spec = cx.spec;
        let at_value = |node: &Node, p: JsonPointer| loc(cx.file, node.origin, p);
        let Some(ops) = m.value.as_object() else {
            return Err(err(
                ErrorKind::PatchNotObject,
                at_value(&m.value, pointer.clone()),
            ));
        };
        let dense = matches!(spec.layout, TableLayout::KeyedArray { dense: true, .. });
        if let Some(op) = ops.iter().find(|o| o.key.starts_with('$')) {
            let op_ptr = pointer.child(op.key.clone());
            let op_at = loc(cx.file, op.key_origin, op_ptr.clone());
            let name = match op.key.as_str() {
                OP_ADD => OP_ADD,
                OP_DELETE => OP_DELETE,
                other => {
                    return Err(err(
                        ErrorKind::UnknownOperator {
                            op: other.to_owned(),
                        },
                        op_at,
                    ));
                }
            };
            if ops.len() > 1 {
                return Err(err(ErrorKind::MixedOperator { op: name }, op_at));
            }
            if name == OP_DELETE {
                if !matches!(op.value.kind, NodeKind::Bool(true)) {
                    return Err(err(
                        ErrorKind::DeleteMarkerNotTrue,
                        at_value(&op.value, op_ptr),
                    ));
                }
                if dense || !spec.allow_delete {
                    return Err(err(ErrorKind::DeleteNotAllowed { table: spec.name }, op_at));
                }
                return match self.records.remove(&key) {
                    Some(_) => Ok(()),
                    None => Err(err(
                        ErrorKind::UnknownRecord {
                            table: spec.name,
                            key,
                        },
                        op_at,
                    )),
                };
            }
            return self.add(cx, key, &op.value, op_at, dense);
        }
        self.merge(cx, key, ops, pointer)
    }

    fn add(
        &mut self,
        cx: &PatchCx<'_>,
        key: RecordKey,
        record: &Node,
        at: Location,
        dense: bool,
    ) -> Result<(), KitError> {
        let spec = cx.spec;
        if !spec.allow_add {
            return Err(err(ErrorKind::AddNotAllowed { table: spec.name }, at));
        }
        if let Some(existing) = self.records.get(&key) {
            return Err(err(
                ErrorKind::AddExisting {
                    table: spec.name,
                    key,
                    existing: existing.created.clone(),
                },
                at,
            ));
        }
        if dense {
            let expected = i64::try_from(self.records.len()).unwrap_or(i64::MAX);
            if key != RecordKey::int(expected) {
                return Err(err(
                    ErrorKind::DenseKeyGap {
                        table: spec.name,
                        expected,
                        found: key,
                    },
                    at,
                ));
            }
        }
        let Some(fields) = record.as_object() else {
            return Err(err(
                ErrorKind::PatchNotObject,
                loc(cx.file, record.origin, at.pointer.clone()),
            ));
        };
        for ro in spec.read_only {
            let field = JsonPointer::parse(ro.field).unwrap_or_default();
            if let Some(node) = record.pointer(&field) {
                return Err(err(
                    ErrorKind::ReadOnlyField {
                        table: spec.name,
                        field,
                        capability: ro.capability,
                    },
                    loc(
                        cx.file,
                        node.origin,
                        at.pointer
                            .join(&JsonPointer::parse(ro.field).unwrap_or_default()),
                    ),
                ));
            }
        }
        let mut members = fields.to_vec();
        for (field, part) in key_fields(spec).iter().zip(&key.0) {
            let expected = match part {
                KeyPart::Int(n) => NodeKind::Number((*n).into()),
                KeyPart::Str(s) => NodeKind::String(s.clone()),
            };
            match members.iter().find(|mm| mm.key == field.name) {
                Some(mm) if mm.value.kind == expected => {}
                Some(mm) => {
                    return Err(invalid_key(
                        spec,
                        &mm.value.to_value().to_string(),
                        KeyProblem::Mismatch,
                        loc(cx.file, mm.value.origin, at.pointer.child(field.name)),
                    ));
                }
                None => members.push(Member {
                    key: field.name.to_owned(),
                    key_origin: record.origin,
                    value: Node::new(record.origin, expected),
                }),
            }
        }
        let node = Node::new(record.origin, NodeKind::Object(members));
        self.records.insert(key, Slot { node, created: at });
        Ok(())
    }

    fn merge(
        &mut self,
        cx: &PatchCx<'_>,
        key: RecordKey,
        ops: &[Member],
        pointer: &JsonPointer,
    ) -> Result<(), KitError> {
        let spec = cx.spec;
        let Some(slot) = self.records.get_mut(&key) else {
            let at = loc(
                cx.file,
                ops.first()
                    .map_or(crate::json::Origin::SYNTHETIC, |m| m.key_origin),
                pointer.clone(),
            );
            return Err(err(
                ErrorKind::UnknownRecord {
                    table: spec.name,
                    key,
                },
                at,
            ));
        };
        let member_at = |m: &Member| loc(cx.file, m.key_origin, pointer.child(m.key.clone()));
        let fields = key_fields(spec);
        if let Some((field, kf)) = fields
            .iter()
            .find_map(|f| ops.iter().find(|m| m.key == f.name).map(|m| (f.name, m)))
        {
            return Err(err(
                ErrorKind::KeyFieldPatched {
                    table: spec.name,
                    field,
                },
                member_at(kf),
            ));
        }
        let codec_keys: Vec<&str> = spec
            .codecs
            .iter()
            .flat_map(|c| c.keys().iter().copied())
            .collect();
        let plain: Vec<&Member> = ops
            .iter()
            .filter(|m| !codec_keys.contains(&m.key.as_str()))
            .collect();
        apply_codecs(cx, &key, &mut slot.node, ops, &plain, pointer)?;
        for m in &plain {
            check_read_only(
                spec,
                cx.file,
                &JsonPointer::root().child(m.key.clone()),
                &m.value,
                pointer,
            )?;
        }
        let NodeKind::Object(target) = &mut slot.node.kind else {
            return Err(err(
                ErrorKind::TableShape {
                    table: spec.name,
                    expected: "object records to patch",
                },
                loc(cx.file, slot.node.origin, pointer.clone()),
            ));
        };
        merge_members(target, plain.into_iter());
        Ok(())
    }
}

/// Expands every codec shorthand in `ops` onto `node`, refusing a plain
/// edit of a field the same codec writes.
fn apply_codecs(
    cx: &PatchCx<'_>,
    key: &RecordKey,
    node: &mut Node,
    ops: &[Member],
    plain: &[&Member],
    pointer: &JsonPointer,
) -> Result<(), KitError> {
    let spec = cx.spec;
    let member_at = |m: &Member| loc(cx.file, m.key_origin, pointer.child(m.key.clone()));
    for codec in spec.codecs {
        let shorthand: Vec<&Member> = ops
            .iter()
            .filter(|m| codec.keys().contains(&m.key.as_str()))
            .collect();
        let Some(first) = shorthand.first() else {
            continue;
        };
        if let Some((field, m)) = codec
            .writes()
            .iter()
            .find_map(|w| plain.iter().find(|m| m.key == *w).map(|m| (*w, m)))
        {
            let name = codec
                .keys()
                .iter()
                .copied()
                .find(|k| *k == first.key)
                .unwrap_or("");
            return Err(err(
                ErrorKind::ShorthandConflict {
                    shorthand: name,
                    field,
                },
                member_at(m),
            ));
        }
        let map: Map<String, serde_json::Value> = shorthand
            .iter()
            .map(|m| (m.key.clone(), m.value.to_value()))
            .collect();
        let codec_cx = CodecCx {
            table: spec.name,
            key,
            layer: cx.layer,
            assets: cx.asset_layers,
        };
        match codec.expand(&codec_cx, &node.to_value(), &map) {
            Ok(value) => *node = node.rebase(&value, first.value.origin),
            Err(e) => return Err(err(ErrorKind::Shorthand(Arc::from(e)), member_at(first))),
        }
    }
    Ok(())
}

fn check_read_only(
    spec: &TableSpec,
    file: FileId,
    rel: &JsonPointer,
    value: &Node,
    record_ptr: &JsonPointer,
) -> Result<(), KitError> {
    for ro in spec.read_only {
        let field = JsonPointer::parse(ro.field).unwrap_or_default();
        let hit = if rel.starts_with(&field) {
            true
        } else if field.starts_with(rel) {
            match value.as_object() {
                Some(members) => {
                    for m in members {
                        check_read_only(
                            spec,
                            file,
                            &rel.child(m.key.clone()),
                            &m.value,
                            record_ptr,
                        )?;
                    }
                    false
                }
                None => true,
            }
        } else {
            false
        };
        if hit {
            return Err(err(
                ErrorKind::ReadOnlyField {
                    table: spec.name,
                    field,
                    capability: ro.capability,
                },
                loc(file, value.origin, record_ptr.join(rel)),
            ));
        }
    }
    Ok(())
}

fn merge_members<'a>(target: &mut Vec<Member>, patch: impl Iterator<Item = &'a Member>) {
    for m in patch {
        match target.iter_mut().find(|t| t.key == m.key) {
            Some(t) => {
                if let (NodeKind::Object(inner), Some(patch_members)) =
                    (&mut t.value.kind, m.value.as_object())
                {
                    merge_members(inner, patch_members.iter());
                } else {
                    t.value = m.value.clone();
                    t.key_origin = m.key_origin;
                }
            }
            None => target.push(m.clone()),
        }
    }
}

fn key_from_fields(record: &Node, keys: &[KeyField]) -> Result<RecordKey, (String, KeyProblem)> {
    let mut parts = Vec::with_capacity(keys.len());
    for field in keys {
        let Some(node) = record.get(field.name) else {
            return Err((field.name.to_owned(), KeyProblem::Arity));
        };
        parts.push(key_part_of(node, field.kind).map_err(|p| (node.to_value().to_string(), p))?);
    }
    Ok(RecordKey(parts))
}

fn invalid_key(spec: &TableSpec, raw: &str, problem: KeyProblem, at: Location) -> KitError {
    err(
        ErrorKind::InvalidRecordKey {
            table: spec.name,
            raw: raw.to_owned(),
            problem,
        },
        at,
    )
}
