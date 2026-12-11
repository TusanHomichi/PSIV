//! Wire codec: JSON to [`Node`] and back, for base data and for complete
//! values inside patches (`$replace`, `$add`, tagged union switches).

use crate::error::{Error, ErrorKind, Expected, Result, Seg};
use crate::key::{Atom, AtomTy, Key};
use crate::node::{Node, Table};
use crate::num::{NumberPolicy, SAFE_INT, float_value, read_float, read_int};
use crate::ty::{Access, Encoding, StructTy, TableTy, Ty};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

/// Whether a value is base data or a complete value written by a patch.
#[derive(Debug, Clone, Copy)]
pub enum Mode<'a> {
    /// Base data: every field may appear.
    Base,
    /// A patch holding these capabilities: non-writable fields must be
    /// absent and are carried over from the value being replaced.
    Patch(&'a BTreeSet<String>),
}

/// Decode context.
#[derive(Debug, Clone, Copy)]
pub struct Cx<'a> {
    /// Number policy of the document.
    pub numbers: NumberPolicy,
    /// Base or patch.
    pub mode: Mode<'a>,
}

impl Cx<'_> {
    fn requires(&self, name: &str, st: &StructTy) -> bool {
        let f = &st.fields[name];
        f.required
            && match self.mode {
                Mode::Base => true,
                Mode::Patch(caps) => f.writable(caps),
            }
    }
}

fn prim(v: &Value) -> Node {
    Node::Prim(v.clone())
}

/// Reads a closed-ladder value.
pub(crate) fn read_ladder(
    steps: &[i64],
    v: &Value,
    numbers: NumberPolicy,
) -> Result<i64, ErrorKind> {
    let value = read_int(v, -SAFE_INT, SAFE_INT, numbers)?;
    match steps.binary_search(&value) {
        Ok(_) => Ok(value),
        Err(at) => Err(ErrorKind::NotOnLadder {
            value,
            below: at.checked_sub(1).map(|i| steps[i]),
            above: steps.get(at).copied(),
        }),
    }
}

/// Reads one primitive set element.
pub(crate) fn read_atom(item: &Ty, v: &Value, numbers: NumberPolicy) -> Result<Atom, ErrorKind> {
    match item {
        Ty::Int { min, max } => read_int(v, *min, *max, numbers).map(Atom::Int),
        Ty::Ladder(steps) => read_ladder(steps, v, numbers).map(Atom::Int),
        Ty::Str { max_chars } => match v {
            Value::String(s) if s.chars().count() <= *max_chars as usize => {
                Ok(Atom::Str(s.clone()))
            }
            Value::String(_) => Err(ErrorKind::TooLong),
            _ => Err(ErrorKind::WrongType(Expected::String)),
        },
        Ty::Enum(vs) => match v {
            Value::String(s) if vs.contains(s) => Ok(Atom::Str(s.clone())),
            Value::String(_) => Err(ErrorKind::UnknownEnum),
            _ => Err(ErrorKind::WrongType(Expected::String)),
        },
        Ty::Ref { key, .. } => key
            .parse_value(v, numbers)
            .map(|mut k| k.0.pop().unwrap_or(Atom::Int(0))),
        _ => Err(ErrorKind::WrongType(Expected::Integer)),
    }
}

/// Decodes `v` as `ty`, validating and canonicalizing it.
///
/// # Errors
///
/// The first violation, at its path.
pub fn decode(ty: &Ty, v: &Value, cx: &Cx<'_>) -> Result<Node> {
    match ty {
        Ty::Bool => match v {
            Value::Bool(_) => Ok(prim(v)),
            _ => Err(ErrorKind::WrongType(Expected::Bool).into()),
        },
        Ty::Int { min, max } => Ok(Node::Prim(Value::from(read_int(
            v, *min, *max, cx.numbers,
        )?))),
        Ty::Float { min, max } => match cx.numbers {
            NumberPolicy::Lenient { width } => {
                Ok(Node::Prim(float_value(read_float(v, *min, *max, width)?)))
            }
            NumberPolicy::IntegerStrict => Err(ErrorKind::WrongType(Expected::Integer).into()),
        },
        Ty::Str { max_chars } => match v {
            Value::String(s) if s.chars().count() <= *max_chars as usize => Ok(prim(v)),
            Value::String(_) => Err(ErrorKind::TooLong.into()),
            _ => Err(ErrorKind::WrongType(Expected::String).into()),
        },
        Ty::Enum(_) => read_atom(ty, v, cx.numbers)
            .map(|_| prim(v))
            .map_err(Error::from),
        Ty::Ladder(steps) => Ok(Node::Prim(Value::from(read_ladder(steps, v, cx.numbers)?))),
        Ty::Ref { key, .. } => Ok(Node::Prim(key.parse_value(v, cx.numbers)?.to_json())),
        Ty::Nullable(inner) => {
            if v.is_null() {
                Ok(Node::Prim(Value::Null))
            } else {
                decode(inner, v, cx)
            }
        }
        Ty::Struct(st) => {
            let obj = v
                .as_object()
                .ok_or(ErrorKind::WrongType(Expected::Object))?;
            Ok(Node::Struct(decode_fields(st, obj, None, cx)?))
        }
        Ty::Union(u) => {
            let obj = v
                .as_object()
                .ok_or(ErrorKind::WrongType(Expected::Object))?;
            let tag = match obj.get(&u.tag) {
                None => return Err(ErrorKind::MissingField(u.tag.clone()).into()),
                Some(Value::String(s)) => s,
                Some(_) => {
                    return Err(Error::new(ErrorKind::WrongType(Expected::String))
                        .at(Seg::Field(u.tag.clone())));
                }
            };
            let variant = u
                .variants
                .get(tag)
                .ok_or_else(|| ErrorKind::UnknownVariant(tag.clone()))?;
            let mut fields = decode_fields(variant, obj, Some(&u.tag), cx)?;
            fields.insert(u.tag.clone(), Node::Prim(Value::String(tag.clone())));
            Ok(Node::Struct(fields))
        }
        Ty::List { item, max_items } => {
            let arr = v.as_array().ok_or(ErrorKind::WrongType(Expected::Array))?;
            if arr.len() > *max_items as usize {
                return Err(ErrorKind::TooManyItems.into());
            }
            arr.iter()
                .enumerate()
                .map(|(i, x)| decode(item, x, cx).map_err(|e| e.at(Seg::Index(i))))
                .collect::<Result<Vec<_>>>()
                .map(Node::List)
        }
        Ty::Set(item) => {
            let arr = v.as_array().ok_or(ErrorKind::WrongType(Expected::Array))?;
            let mut set = BTreeSet::new();
            for (i, x) in arr.iter().enumerate() {
                let atom =
                    read_atom(item, x, cx.numbers).map_err(|e| Error::new(e).at(Seg::Index(i)))?;
                if !set.insert(atom) {
                    return Err(Error::new(ErrorKind::DuplicateElement).at(Seg::Index(i)));
                }
            }
            Ok(Node::Set(set))
        }
        Ty::Grid { cell, max_dim } => {
            let rows = v.as_array().ok_or(ErrorKind::WrongType(Expected::Array))?;
            if rows.len() > *max_dim as usize {
                return Err(ErrorKind::TooManyItems.into());
            }
            let mut out = Vec::with_capacity(rows.len());
            for (r, row) in rows.iter().enumerate() {
                let cells = row.as_array().ok_or_else(|| {
                    Error::new(ErrorKind::WrongType(Expected::Array)).at(Seg::Index(r))
                })?;
                if cells.len() > *max_dim as usize {
                    return Err(Error::new(ErrorKind::TooManyItems).at(Seg::Index(r)));
                }
                let mut decoded = Vec::with_capacity(cells.len());
                for (c, x) in cells.iter().enumerate() {
                    match decode(cell, x, cx) {
                        Ok(Node::Prim(p)) => decoded.push(p),
                        Ok(_) => return Err(ErrorKind::WrongType(Expected::Integer).into()),
                        Err(e) => return Err(e.at(Seg::Index(c)).at(Seg::Index(r))),
                    }
                }
                out.push(decoded);
            }
            Ok(Node::Grid(out))
        }
        Ty::Table(t) => decode_table(t, v, cx, None).map(Node::Table),
        Ty::Any => {
            check_any(v, cx.numbers)?;
            Ok(Node::Any(v.clone()))
        }
    }
}

fn check_any(v: &Value, numbers: NumberPolicy) -> Result<()> {
    match v {
        Value::Number(n)
            if numbers == NumberPolicy::IntegerStrict
                && n.as_i64().is_none()
                && n.as_u64().is_none() =>
        {
            let f = n.as_f64().unwrap_or(f64::NAN);
            Err(if f.is_finite() && f.fract() == 0.0 {
                ErrorKind::IntegralFloat
            } else {
                ErrorKind::NotAnInteger
            }
            .into())
        }
        Value::Array(items) => items
            .iter()
            .enumerate()
            .try_for_each(|(i, x)| check_any(x, numbers).map_err(|e| e.at(Seg::Index(i)))),
        Value::Object(obj) => obj.iter().try_for_each(|(k, x)| {
            if k.starts_with('$') {
                return Err(Error::new(ErrorKind::ReservedKey(k.clone())));
            }
            check_any(x, numbers).map_err(|e| e.at(Seg::Field(k.clone())))
        }),
        _ => Ok(()),
    }
}

fn not_writable(name: &str, access: &Access) -> ErrorKind {
    match access {
        Access::Capability(c) => ErrorKind::MissingCapability {
            field: name.to_owned(),
            capability: c.clone(),
        },
        _ => ErrorKind::ReadOnlyField(name.to_owned()),
    }
}

pub(crate) fn decode_fields(
    st: &StructTy,
    obj: &Map<String, Value>,
    skip: Option<&str>,
    cx: &Cx<'_>,
) -> Result<BTreeMap<String, Node>> {
    let mut out = BTreeMap::new();
    for (k, val) in obj {
        if skip == Some(k.as_str()) {
            continue;
        }
        if k.starts_with('$') {
            return Err(ErrorKind::ReservedKey(k.clone()).into());
        }
        let f = st
            .fields
            .get(k)
            .ok_or_else(|| ErrorKind::UnknownField(k.clone()))?;
        if let Mode::Patch(caps) = cx.mode
            && !f.writable(caps)
        {
            return Err(not_writable(k, &f.access).into());
        }
        let node = decode(&f.ty, val, cx).map_err(|e| e.at(Seg::Field(k.clone())))?;
        out.insert(k.clone(), node);
    }
    for name in st.fields.keys() {
        if !out.contains_key(name) && cx.requires(name, st) {
            return Err(ErrorKind::MissingField(name.clone()).into());
        }
    }
    Ok(out)
}

fn record_key<'v>(
    t: &TableTy,
    key_fields: &[String],
    at: usize,
    item: &'v Value,
    numbers: NumberPolicy,
) -> Result<(Key, Cow<'v, Value>)> {
    if key_fields.is_empty() {
        let i = i64::try_from(at).map_err(|_| ErrorKind::OutOfRange)?;
        if i > t.key.0[0].max_int() {
            return Err(ErrorKind::OutOfRange.into());
        }
        return Ok((Key::int(i), Cow::Borrowed(item)));
    }
    let obj = item
        .as_object()
        .ok_or(ErrorKind::WrongType(Expected::Object))?;
    let mut atoms = Vec::with_capacity(key_fields.len());
    for (field, atom_ty) in key_fields.iter().zip(&t.key.0) {
        let v = obj
            .get(field)
            .ok_or_else(|| ErrorKind::MissingField(field.clone()))?;
        let atom = AtomTy::parse_atom_value(atom_ty, v, numbers)
            .map_err(|e| Error::new(e).at(Seg::Field(field.clone())))?;
        atoms.push(atom);
    }
    let mut rest = obj.clone();
    for field in key_fields {
        rest.remove(field);
    }
    Ok((Key(atoms), Cow::Owned(Value::Object(rest))))
}

/// Decodes one table wire value; `home` tags records with their merged-directory file.
pub(crate) fn decode_table(
    t: &TableTy,
    v: &Value,
    cx: &Cx<'_>,
    home: Option<&str>,
) -> Result<Table> {
    let mut table = Table::new(t.ordered());
    let put = |table: &mut Table, key: Key, raw: &Value, at: Seg| -> Result<()> {
        let row_ty = t
            .row_ty(&key)
            .ok_or_else(|| Error::new(ErrorKind::NoSuchSlot).at(at.clone()))?;
        let node = decode(row_ty, raw, cx).map_err(|e| e.at(Seg::Key(key.clone())))?;
        if table.rows.contains_key(&key) {
            return Err(Error::new(ErrorKind::DuplicateKey).at(at));
        }
        table.push_base(key, node, home);
        Ok(())
    };
    match &t.encoding {
        Encoding::KeyedArray { key_fields, .. } => {
            let arr = v.as_array().ok_or(ErrorKind::WrongType(Expected::Array))?;
            for (i, item) in arr.iter().enumerate() {
                let (key, raw) = record_key(t, key_fields, i, item, cx.numbers)
                    .map_err(|e| e.at(Seg::Index(i)))?;
                if t.dense() && key.as_int() != i64::try_from(i).ok() {
                    return Err(Error::new(ErrorKind::DenseKeyMismatch).at(Seg::Index(i)));
                }
                put(&mut table, key, &raw, Seg::Index(i))?;
            }
        }
        Encoding::MapObject => {
            let obj = v
                .as_object()
                .ok_or(ErrorKind::WrongType(Expected::Object))?;
            for (name, raw) in obj {
                let key = t
                    .key
                    .parse_name(name)
                    .map_err(|e| Error::new(e).at(Seg::Field(name.clone())))?;
                put(&mut table, key, raw, Seg::Field(name.clone()))?;
            }
        }
    }
    Ok(table)
}

/// Decodes a merged directory (`file name -> map-object table`) into one table.
///
/// # Errors
///
/// A malformed file, or a key defined by two files.
pub fn decode_dir(t: &TableTy, files: &BTreeMap<String, Value>, cx: &Cx<'_>) -> Result<Node> {
    let mut table = Table::new(false);
    for (file, v) in files {
        table.add_file(file);
        let part = decode_table(t, v, cx, Some(file)).map_err(|e| e.at(Seg::File(file.clone())))?;
        for (key, row) in part.rows {
            if table.rows.contains_key(&key) {
                return Err(
                    Error::new(ErrorKind::DuplicateKeyAcrossFiles(file.clone())).at(Seg::Key(key))
                );
            }
            table.push_base(key, row, Some(file));
        }
    }
    Ok(Node::Table(table))
}

/// Encodes a canonical node as `ty`.
///
/// A node that does not fit its type is a broken engine invariant; it encodes
/// as `null` so fuzzing reports it through the round-trip laws.
#[must_use]
pub fn encode(ty: &Ty, n: &Node) -> Value {
    match (ty, n) {
        (Ty::Nullable(inner), node) => match node {
            Node::Prim(Value::Null) => Value::Null,
            other => encode(inner, other),
        },
        (_, Node::Prim(v) | Node::Any(v)) => v.clone(),
        (Ty::Struct(st), Node::Struct(m)) => Value::Object(
            m.iter()
                .filter_map(|(k, c)| st.fields.get(k).map(|f| (k.clone(), encode(&f.ty, c))))
                .collect(),
        ),
        (Ty::Union(u), Node::Struct(m)) => Value::Object(
            m.iter()
                .map(|(k, c)| match u.field(k) {
                    Some(f) => (k.clone(), encode(&f.ty, c)),
                    None => (k.clone(), encode(&Ty::Any, c)),
                })
                .collect(),
        ),
        (Ty::List { item, .. }, Node::List(items)) => {
            Value::Array(items.iter().map(|x| encode(item, x)).collect())
        }
        (Ty::Set(_), Node::Set(atoms)) => Value::Array(atoms.iter().map(Atom::to_json).collect()),
        (Ty::Grid { .. }, Node::Grid(rows)) => {
            Value::Array(rows.iter().map(|r| Value::Array(r.clone())).collect())
        }
        (Ty::Table(t), Node::Table(table)) => encode_table(t, table),
        _ => Value::Null,
    }
}

pub(crate) fn encode_table(t: &TableTy, table: &Table) -> Value {
    let row = |key: &Key| {
        let node = &table.rows[key];
        t.row_ty(key).map_or(Value::Null, |ty| encode(ty, node))
    };
    match &t.encoding {
        Encoding::KeyedArray { key_fields, .. } => Value::Array(
            table
                .order()
                .map(|key| {
                    let mut v = row(key);
                    if let Value::Object(obj) = &mut v {
                        for (field, atom) in key_fields.iter().zip(&key.0) {
                            obj.insert(field.clone(), atom.to_json());
                        }
                    }
                    v
                })
                .collect(),
        ),
        Encoding::MapObject => Value::Object(table.order().map(|k| (k.name(), row(k))).collect()),
    }
}

/// Encodes a merged-directory table back into its files.
#[must_use]
pub fn encode_dir(t: &TableTy, table: &Table) -> BTreeMap<String, Value> {
    let mut out: BTreeMap<String, Map<String, Value>> = table
        .files()
        .iter()
        .map(|f| (f.clone(), Map::new()))
        .collect();
    for (key, node) in &table.rows {
        let file = table.home(key).unwrap_or_default().to_owned();
        let v = t.row_ty(key).map_or(Value::Null, |ty| encode(ty, node));
        out.entry(file).or_default().insert(key.name(), v);
    }
    out.into_iter()
        .map(|(f, m)| (f, Value::Object(m)))
        .collect()
}
