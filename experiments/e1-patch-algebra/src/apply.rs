//! Applying a parsed patch to a decoded value: everything that depends on
//! the base, including the two-tier delete rules and variant safety.

use crate::error::{Error, ErrorKind, Result, Seg, SegRef, owned_path};
use crate::key::{Atom, Key};
use crate::node::Node;
use crate::patch::{Patch, TablePatch};
use crate::provenance::{Conflict, ConflictKind, Op, Recorder};
use crate::ty::{TableTy, Ty};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

type TableKey = (Vec<Seg>, Key);
type ElemKey = (Vec<Seg>, Atom);

/// Semantic history kept whatever the provenance setting: which keys and
/// set elements were deleted, and by whom, so a later delete can tell a typo
/// from a redundant delete. Entries exist only for deleted or added keys.
#[derive(Debug, Clone, Default)]
pub struct History {
    deleted: BTreeMap<TableKey, u32>,
    added: BTreeMap<TableKey, u32>,
    removed: BTreeMap<ElemKey, u32>,
    added_elems: BTreeMap<ElemKey, u32>,
}

impl History {
    /// The mod that deleted `key` from the table at `table`, if it is still deleted.
    #[must_use]
    pub fn deleted_by(&self, table: &[Seg], key: &Key) -> Option<u32> {
        self.deleted.get(&(table.to_vec(), key.clone())).copied()
    }

    /// Number of entries (for overhead measurements).
    #[must_use]
    pub fn len(&self) -> usize {
        self.deleted.len() + self.added.len() + self.removed.len() + self.added_elems.len()
    }

    /// Whether nothing was recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Apply context for one mod.
pub struct ApplyCx<'p, 'c, R: Recorder> {
    /// Load position of the mod.
    pub mod_ix: u32,
    /// Capabilities the mod holds.
    pub caps: &'c BTreeSet<String>,
    /// Merged-directory file new records go to.
    pub home: Option<&'p str>,
    /// Semantic history.
    pub history: &'c mut History,
    /// Provenance recorder.
    pub rec: &'c mut R,
    /// Conflicts found by the semantic history.
    pub conflicts: &'c mut Vec<Conflict>,
    /// Current path (borrowed from the patch; never allocates per step).
    pub path: Vec<SegRef<'p>>,
}

impl<R: Recorder> ApplyCx<'_, '_, R> {
    fn record(&mut self, op: Op, value: Option<&Node>) {
        if R::ENABLED {
            self.rec.write(self.mod_ix, &self.path, op, value);
        }
    }

    fn conflict(&mut self, kind: ConflictKind, earlier: Option<u32>) {
        self.conflicts.push(Conflict {
            kind,
            path: owned_path(&self.path),
            earlier,
            later: self.mod_ix,
        });
    }
}

fn strip(ty: &Ty) -> &Ty {
    match ty {
        Ty::Nullable(inner) => inner,
        other => other,
    }
}

/// Carries fields the patch may not write from `old` into `new`, then checks
/// that required ones are present.
fn carry(ty: &Ty, old: Option<&Node>, new: &mut Node, caps: &BTreeSet<String>) -> Result<()> {
    let (Ty::Struct(st), Node::Struct(fields)) = (strip(ty), new) else {
        return Ok(());
    };
    let old = match old {
        Some(Node::Struct(m)) => Some(m),
        _ => None,
    };
    for (name, f) in &st.fields {
        if f.writable(caps) {
            continue;
        }
        match old.and_then(|m| m.get(name)) {
            Some(v) => {
                fields.insert(name.clone(), v.clone());
            }
            None => {
                fields.remove(name);
            }
        }
        if f.required && !fields.contains_key(name) {
            return Err(ErrorKind::MissingField(name.clone()).into());
        }
    }
    Ok(())
}

/// Applies `p` to `node` of type `ty`.
///
/// # Errors
///
/// The first base-dependent violation, at its path. A failed apply may leave
/// `node` partly patched; composition works on a copy.
pub fn apply<'p, R: Recorder>(
    ty: &Ty,
    node: &mut Node,
    p: &'p Patch,
    cx: &mut ApplyCx<'p, '_, R>,
) -> Result<()> {
    match p {
        Patch::Set(n) => {
            *node = n.clone();
            cx.record(Op::Set, Some(n));
            Ok(())
        }
        Patch::Replace(n) => {
            let mut new = n.clone();
            carry(ty, Some(node), &mut new, cx.caps)?;
            *node = new;
            if R::ENABLED {
                cx.record(Op::Replace, Some(&*node));
            }
            Ok(())
        }
        Patch::Unset => Err(ErrorKind::BadDirectiveValue("$unset").into()),
        Patch::Fields(m) => apply_fields(strip(ty), node, m, cx),
        Patch::SetOps { add, remove } => apply_set(node, add, remove, cx),
        Patch::Cells(cells) => apply_cells(node, cells, cx),
        Patch::Table(tp) => match strip(ty) {
            Ty::Table(t) => apply_table(t, node, tp, cx),
            _ => Err(ErrorKind::SparseOnAbsent.into()),
        },
    }
}

fn apply_fields<'p, R: Recorder>(
    ty: &Ty,
    node: &mut Node,
    m: &'p BTreeMap<String, Patch>,
    cx: &mut ApplyCx<'p, '_, R>,
) -> Result<()> {
    let Node::Struct(map) = node else {
        return Err(ErrorKind::SparseOnAbsent.into());
    };
    let variant = match ty {
        Ty::Struct(st) => st,
        Ty::Union(u) => {
            let tag = match map.get(&u.tag) {
                Some(Node::Prim(Value::String(s))) => s,
                _ => return Err(ErrorKind::MissingField(u.tag.clone()).into()),
            };
            u.variants
                .get(tag)
                .ok_or_else(|| ErrorKind::UnknownVariant(tag.clone()))?
        }
        _ => return Err(ErrorKind::SparseOnAbsent.into()),
    };
    for (k, sub) in m {
        let Some(f) = variant.fields.get(k) else {
            return Err(match ty {
                Ty::Union(_) => ErrorKind::FieldNotInVariant(k.clone()),
                _ => ErrorKind::UnknownField(k.clone()),
            }
            .into());
        };
        cx.path.push(SegRef::Field(k));
        let res = if matches!(sub, Patch::Unset) {
            map.remove(k);
            cx.record(Op::Unset, None);
            Ok(())
        } else if let Some(child) = map.get_mut(k) {
            apply(&f.ty, child, sub, cx)
        } else {
            match sub {
                Patch::Set(n) => {
                    map.insert(k.clone(), n.clone());
                    cx.record(Op::Set, Some(n));
                    Ok(())
                }
                Patch::Replace(n) => {
                    let mut new = n.clone();
                    let res = carry(&f.ty, None, &mut new, cx.caps);
                    if res.is_ok() {
                        if R::ENABLED {
                            cx.record(Op::Replace, Some(&new));
                        }
                        map.insert(k.clone(), new);
                    }
                    res
                }
                _ => Err(ErrorKind::SparseOnAbsent.into()),
            }
        };
        cx.path.pop();
        res.map_err(|e| e.at(Seg::Field(k.clone())))?;
    }
    Ok(())
}

fn apply_set<'p, R: Recorder>(
    node: &mut Node,
    add: &'p BTreeSet<Atom>,
    remove: &'p BTreeSet<Atom>,
    cx: &mut ApplyCx<'p, '_, R>,
) -> Result<()> {
    let Node::Set(set) = node else {
        return Err(ErrorKind::SparseOnAbsent.into());
    };
    let here = owned_path(&cx.path);
    for atom in remove {
        let k = (here.clone(), atom.clone());
        cx.path.push(SegRef::Elem(atom));
        if set.remove(atom) {
            cx.history.added_elems.remove(&k);
            cx.history.removed.insert(k, cx.mod_ix);
            cx.record(Op::ElemRemove, None);
        } else if let Some(&by) = cx.history.removed.get(&k) {
            cx.conflict(ConflictKind::RedundantDelete, Some(by));
        } else {
            cx.path.pop();
            return Err(Error::new(ErrorKind::UnknownSetElement).at(Seg::Elem(atom.clone())));
        }
        cx.path.pop();
    }
    for atom in add {
        let k = (here.clone(), atom.clone());
        cx.path.push(SegRef::Elem(atom));
        if set.insert(atom.clone()) {
            cx.history.removed.remove(&k);
            cx.history.added_elems.insert(k, cx.mod_ix);
            cx.record(Op::ElemAdd, None);
        } else {
            let by = cx.history.added_elems.get(&k).copied();
            cx.conflict(ConflictKind::RedundantIdenticalWrite, by);
        }
        cx.path.pop();
    }
    Ok(())
}

fn apply_cells<R: Recorder>(
    node: &mut Node,
    cells: &BTreeMap<(u32, u32), Value>,
    cx: &mut ApplyCx<'_, '_, R>,
) -> Result<()> {
    let Node::Grid(rows) = node else {
        return Err(ErrorKind::SparseOnAbsent.into());
    };
    for &(r, c) in cells.keys() {
        if rows
            .get(r as usize)
            .is_none_or(|row| row.len() <= c as usize)
        {
            return Err(Error::new(ErrorKind::CellOutOfBounds).at(Seg::Cell(r, c)));
        }
    }
    for (&(r, c), v) in cells {
        rows[r as usize][c as usize] = v.clone();
        if R::ENABLED {
            cx.path.push(SegRef::Cell(r, c));
            cx.record(Op::Cell, Some(&Node::Prim(v.clone())));
            cx.path.pop();
        }
    }
    Ok(())
}

/// Applies a table patch: edits, then deletes, then additions.
///
/// # Errors
///
/// Unknown keys, deleted-record edits, typo deletes, existing adds, and
/// dense-order violations.
pub fn apply_table<'p, R: Recorder>(
    t: &TableTy,
    node: &mut Node,
    tp: &'p TablePatch,
    cx: &mut ApplyCx<'p, '_, R>,
) -> Result<()> {
    let Node::Table(table) = node else {
        return Err(ErrorKind::SparseOnAbsent.into());
    };
    // A merged-directory home belongs to the directory's own table, never to
    // tables nested in its records.
    let home = cx.home.take();
    for (key, p) in &tp.edits {
        let at = |e: Error| e.at(Seg::Key(key.clone()));
        let Some(row) = table.rows.get_mut(key) else {
            let here = owned_path(&cx.path);
            let kind = match cx.history.deleted.get(&(here, key.clone())) {
                Some(&by) => ErrorKind::EditOfDeletedRecord { deleted_by: by },
                None => ErrorKind::UnknownKey,
            };
            return Err(at(kind.into()));
        };
        let row_ty = t
            .row_ty(key)
            .ok_or_else(|| at(ErrorKind::NoSuchSlot.into()))?;
        cx.path.push(SegRef::Key(key));
        let res = apply(row_ty, row, p, cx);
        cx.path.pop();
        res.map_err(at)?;
    }
    if !tp.delete.is_empty() {
        let here = owned_path(&cx.path);
        if t.dense() {
            let present: Vec<i64> = tp
                .delete
                .iter()
                .filter(|k| table.rows.contains_key(*k))
                .filter_map(Key::as_int)
                .collect();
            let len = i64::try_from(table.rows.len()).unwrap_or(i64::MAX);
            let tail = len - i64::try_from(present.len()).unwrap_or(0);
            if !present.iter().copied().eq(tail..len) {
                return Err(Error::new(ErrorKind::DenseTail).at(Seg::Directive("$delete")));
            }
        }
        for key in &tp.delete {
            let k = (here.clone(), key.clone());
            cx.path.push(SegRef::Key(key));
            if table.remove(key).is_some() {
                cx.history.added.remove(&k);
                cx.history.deleted.insert(k, cx.mod_ix);
                cx.record(Op::Delete, None);
            } else if let Some(&by) = cx.history.deleted.get(&k) {
                cx.conflict(ConflictKind::RedundantDelete, Some(by));
            } else {
                cx.path.pop();
                return Err(Error::new(ErrorKind::UnknownDeleteKey).at(Seg::Key(key.clone())));
            }
            cx.path.pop();
        }
    }
    if !tp.add.is_empty() {
        let here = owned_path(&cx.path);
        if t.dense() {
            let first = i64::try_from(table.rows.len()).unwrap_or(i64::MAX);
            for (next, key) in (first..).zip(tp.add.keys()) {
                if key.as_int() != Some(next) {
                    return Err(Error::new(ErrorKind::DenseGap).at(Seg::Key(key.clone())));
                }
            }
        }
        for (key, n) in &tp.add {
            let k = (here.clone(), key.clone());
            let at = |e: Error| e.at(Seg::Key(key.clone()));
            if table.rows.contains_key(key) {
                let added_by = cx.history.added.get(&k).copied();
                return Err(at(ErrorKind::AddExisting { added_by }.into()));
            }
            let row_ty = t
                .row_ty(key)
                .ok_or_else(|| at(ErrorKind::NoSuchSlot.into()))?;
            let mut new = n.clone();
            carry(row_ty, None, &mut new, cx.caps).map_err(at)?;
            cx.path.push(SegRef::Key(key));
            if R::ENABLED {
                cx.record(Op::Add, Some(&new));
            }
            cx.path.pop();
            table.insert_added(key.clone(), new, home);
            cx.history.deleted.remove(&k);
            cx.history.added.insert(k, cx.mod_ix);
        }
    }
    Ok(())
}
