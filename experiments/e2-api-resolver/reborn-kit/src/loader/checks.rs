//! Checks that run once, after every pack has applied: typed decode of each
//! merged record, cross-references, and aggregate budgets. Errors land on
//! the exact token that wrote the offending value (merged nodes keep their
//! origins), so a later pack breaking an earlier pack's reference is blamed
//! on the token that now holds the bad value.

use crate::error::{BudgetContributor, ErrorKind, KitError, Location};
use crate::json::{DecodeError, FileId, JsonPointer, Node, NodeKind};
use crate::schema::ContentSchema;
use crate::spec::{KeyKind, KeyPart, RecordKey};
use std::collections::BTreeMap;

type Records = BTreeMap<&'static str, BTreeMap<RecordKey, Node>>;

fn record_ptr(table: &str, key: &RecordKey) -> JsonPointer {
    JsonPointer::root().child(table).child(key.to_string())
}

pub(super) fn decode_errors(
    table: &'static str,
    errors: Vec<(RecordKey, DecodeError)>,
) -> Vec<KitError> {
    errors
        .into_iter()
        .map(|(key, mut e)| {
            e.pointer = record_ptr(table, &key).join(&e.pointer);
            KitError::decode(FileId::SYNTHETIC, e)
        })
        .collect()
}

/// Nodes matching `pattern` under `node` (`*` matches every element/member).
fn expand<'n>(
    node: &'n Node,
    pattern: &[String],
    here: JsonPointer,
    out: &mut Vec<(JsonPointer, &'n Node)>,
) {
    let Some((head, rest)) = pattern.split_first() else {
        out.push((here, node));
        return;
    };
    match (&node.kind, head.as_str()) {
        (NodeKind::Array(items), "*") => {
            for (i, item) in items.iter().enumerate() {
                expand(item, rest, here.child(i.to_string()), out);
            }
        }
        (NodeKind::Object(members), "*") => {
            for m in members {
                expand(&m.value, rest, here.child(m.key.clone()), out);
            }
        }
        _ => {
            if let Some(child) = node.pointer(&JsonPointer::from_tokens([head.clone()])) {
                expand(child, rest, here.child(head.clone()), out);
            }
        }
    }
}

fn part_of(node: &Node, kind: KeyKind) -> Option<KeyPart> {
    match (&node.kind, kind) {
        (NodeKind::Number(n), KeyKind::Int) => n.as_i64().map(KeyPart::Int),
        (NodeKind::String(s), KeyKind::Str) => Some(KeyPart::Str(s.clone())),
        _ => None,
    }
}

pub(super) fn cross_refs(schema: &ContentSchema, records: &Records) -> Vec<KitError> {
    let mut errors = Vec::new();
    for spec in schema.tables.iter().map(|t| t.spec) {
        for r in spec.refs {
            let Some(target) = schema.spec(r.target) else {
                continue;
            };
            let kinds = target.key_kinds();
            let targets = &records[r.target];
            for (key, node) in &records[spec.name] {
                let mut found: Vec<(JsonPointer, &Node, Option<RecordKey>)> = Vec::new();
                if let [field] = r.fields {
                    let pattern = JsonPointer::parse(field).unwrap_or_default();
                    let mut hits = Vec::new();
                    expand(node, pattern.tokens(), JsonPointer::root(), &mut hits);
                    for (ptr, n) in hits {
                        if matches!(n.kind, NodeKind::Null) {
                            continue;
                        }
                        let k = match (&n.kind, kinds.as_slice()) {
                            (NodeKind::String(s), many) if many.len() > 1 => {
                                RecordKey::parse(s, many).ok()
                            }
                            (_, [kind]) => part_of(n, *kind).map(|p| RecordKey(vec![p])),
                            _ => None,
                        };
                        found.push((ptr, n, k));
                    }
                } else {
                    let nodes: Vec<(JsonPointer, &Node)> = r
                        .fields
                        .iter()
                        .filter_map(|f| {
                            let p = JsonPointer::parse(f)?;
                            node.pointer(&p).map(|n| (p, n))
                        })
                        .collect();
                    if nodes.len() != r.fields.len()
                        || nodes.iter().any(|(_, n)| matches!(n.kind, NodeKind::Null))
                    {
                        continue;
                    }
                    let k = nodes
                        .iter()
                        .zip(&kinds)
                        .map(|((_, n), kind)| part_of(n, *kind))
                        .collect::<Option<Vec<_>>>()
                        .map(RecordKey);
                    let (ptr, first) = nodes[nodes.len() - 1].clone();
                    found.push((ptr, first, k));
                }
                for (ptr, n, k) in found {
                    if k.as_ref().is_some_and(|k| targets.contains_key(k)) {
                        continue;
                    }
                    let value = k.map_or_else(|| n.to_value().to_string(), |k| k.to_string());
                    errors.push(KitError::new(
                        ErrorKind::DanglingReference {
                            table: spec.name,
                            key: key.clone(),
                            target: r.target,
                            value,
                        },
                        Some(Location {
                            file: n.origin.file,
                            span: n.origin.span,
                            pointer: record_ptr(spec.name, key).join(&ptr),
                        }),
                    ));
                }
            }
        }
    }
    errors
}

pub(super) fn budgets(
    schema: &ContentSchema,
    records: &Records,
    is_root_file: &dyn Fn(FileId) -> bool,
) -> Vec<KitError> {
    let mut errors = Vec::new();
    for spec in schema.tables.iter().map(|t| t.spec) {
        for b in spec.budgets {
            let field = JsonPointer::parse(b.field).unwrap_or_default();
            let mut total = 0usize;
            let mut contributors = Vec::new();
            for (key, node) in &records[spec.name] {
                let Some(n) = node.pointer(&field) else {
                    continue;
                };
                let Some(text) = n.as_str() else { continue };
                let cost = (b.measure)(text);
                total += cost;
                if !is_root_file(n.origin.file) {
                    contributors.push(BudgetContributor {
                        key: key.clone(),
                        cost,
                        at: Location {
                            file: n.origin.file,
                            span: n.origin.span,
                            pointer: record_ptr(spec.name, key).join(&field),
                        },
                    });
                }
            }
            if total > b.limit {
                contributors.sort_by(|a, z| z.cost.cmp(&a.cost).then_with(|| a.key.cmp(&z.key)));
                let at = contributors.first().map(|c| c.at.clone());
                errors.push(KitError::new(
                    ErrorKind::BudgetExceeded {
                        budget: b.name,
                        table: spec.name,
                        limit: b.limit,
                        total,
                        contributors,
                    },
                    at,
                ));
            }
        }
    }
    errors
}
