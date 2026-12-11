//! A game's table registry: [`TableSpec`]s paired with [`TableValidator`]s,
//! returning typed [`TableHandle`]s for reading decoded tables back.

use crate::json::{self, DecodeError, Node};
use crate::spec::{FileSet, KeyKind, RecordKey, TableLayout, TableSpec};
use serde::de::DeserializeOwned;
use std::any::Any;
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU64, Ordering};

/// Decodes the merged records of one table into typed values. Each record is
/// decoded exactly once, after every pack has applied.
pub trait TableValidator: Send + Sync + 'static {
    /// Decoded record type.
    type Record: Send + Sync + 'static;

    /// Decodes one merged record. The key lets a table pick a per-row schema
    /// (slot-typed records).
    fn decode(&self, key: &RecordKey, record: &Node) -> Result<Self::Record, DecodeError>;
}

/// The default validator: strict serde decode of every record as `T`.
pub struct Typed<T>(PhantomData<fn() -> T>);

impl<T> Typed<T> {
    /// A validator for `T`.
    #[must_use]
    pub const fn new() -> Self {
        Self(PhantomData)
    }
}

impl<T> Default for Typed<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: DeserializeOwned + Send + Sync + 'static> TableValidator for Typed<T> {
    type Record = T;

    fn decode(&self, _key: &RecordKey, record: &Node) -> Result<T, DecodeError> {
        json::decode(record)
    }
}

/// Decoded records of one table, by key.
pub type Table<T> = BTreeMap<RecordKey, T>;

/// Typed handle to a registered table.
#[derive(Debug)]
pub struct TableHandle<T> {
    pub(crate) schema: u64,
    pub(crate) index: usize,
    _t: PhantomData<fn() -> T>,
}

impl<T> Clone for TableHandle<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for TableHandle<T> {}

pub(crate) type ErasedTable = Box<dyn Any + Send + Sync>;

pub(crate) trait ErasedValidator: Send + Sync {
    fn decode_all(
        &self,
        records: &BTreeMap<RecordKey, Node>,
    ) -> Result<ErasedTable, Vec<(RecordKey, DecodeError)>>;
}

impl<V: TableValidator> ErasedValidator for V {
    fn decode_all(
        &self,
        records: &BTreeMap<RecordKey, Node>,
    ) -> Result<ErasedTable, Vec<(RecordKey, DecodeError)>> {
        let mut out: Table<V::Record> = BTreeMap::new();
        let mut errors = Vec::new();
        for (key, node) in records {
            match self.decode(key, node) {
                Ok(record) => {
                    out.insert(key.clone(), record);
                }
                Err(e) => errors.push((key.clone(), e)),
            }
        }
        if errors.is_empty() {
            Ok(Box::new(out))
        } else {
            Err(errors)
        }
    }
}

pub(crate) struct Registered {
    pub(crate) spec: &'static TableSpec,
    pub(crate) validator: Box<dyn ErasedValidator>,
}

/// A consumer bug in its own schema (caught when the loader is built).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SchemaError {
    /// Two tables share a name.
    DuplicateTable(&'static str),
    /// Two tables own the same file pattern.
    OverlappingFiles(&'static str, &'static str),
    /// A cross-reference names an unregistered table.
    UnknownRefTarget {
        /// Referencing table.
        table: &'static str,
        /// Missing target.
        target: &'static str,
    },
    /// A cross-reference's field count differs from the target's key arity.
    RefArity {
        /// Referencing table.
        table: &'static str,
        /// Target table.
        target: &'static str,
    },
    /// A layout that cannot work (dense without one integer key, one record
    /// per file without a directory, an invalid pointer).
    BadLayout(&'static str),
}

static NEXT_SCHEMA: AtomicU64 = AtomicU64::new(1);

/// Every table a game declares, plus the extra overlay directories (such as
/// `scenes/`) the game reads itself.
pub struct ContentSchema {
    pub(crate) id: u64,
    pub(crate) tables: Vec<Registered>,
    pub(crate) extra_dirs: Vec<&'static str>,
}

impl Default for ContentSchema {
    fn default() -> Self {
        Self::new()
    }
}

impl ContentSchema {
    /// An empty schema.
    #[must_use]
    pub fn new() -> Self {
        Self {
            id: NEXT_SCHEMA.fetch_add(1, Ordering::Relaxed),
            tables: Vec::new(),
            extra_dirs: Vec::new(),
        }
    }

    /// Registers a table and returns its typed handle.
    pub fn table<V: TableValidator>(
        &mut self,
        spec: &'static TableSpec,
        validator: V,
    ) -> TableHandle<V::Record> {
        self.tables.push(Registered {
            spec,
            validator: Box::new(validator),
        });
        TableHandle {
            schema: self.id,
            index: self.tables.len() - 1,
            _t: PhantomData,
        }
    }

    /// Declares an overlay directory passed through untouched for the game.
    pub fn extra_dir(&mut self, dir: &'static str) {
        self.extra_dirs.push(dir);
    }

    /// The spec registered under `name`.
    #[must_use]
    pub fn spec(&self, name: &str) -> Option<&'static TableSpec> {
        self.tables
            .iter()
            .find(|t| t.spec.name == name)
            .map(|t| t.spec)
    }

    /// The table owning pack path `path`, if any.
    #[must_use]
    pub fn owner(&self, path: &crate::RelPath) -> Option<&'static TableSpec> {
        self.tables.iter().map(|t| t.spec).find(|s| s.owns(path))
    }

    /// Checks the schema for consumer bugs.
    pub fn validate(&self) -> Result<(), SchemaError> {
        for (i, a) in self.tables.iter().enumerate() {
            let a = a.spec;
            check_layout(a)?;
            for b in self.tables.iter().skip(i + 1).map(|t| t.spec) {
                if a.name == b.name {
                    return Err(SchemaError::DuplicateTable(a.name));
                }
                if files_overlap(a.files, b.files) {
                    return Err(SchemaError::OverlappingFiles(a.name, b.name));
                }
            }
            for r in a.refs {
                let target = self.spec(r.target).ok_or(SchemaError::UnknownRefTarget {
                    table: a.name,
                    target: r.target,
                })?;
                if r.fields.len() != target.key_arity() && r.fields.len() != 1 {
                    return Err(SchemaError::RefArity {
                        table: a.name,
                        target: r.target,
                    });
                }
            }
        }
        Ok(())
    }
}

fn check_layout(spec: &TableSpec) -> Result<(), SchemaError> {
    let bad = SchemaError::BadLayout(spec.name);
    match spec.layout {
        TableLayout::KeyedArray { at, keys, dense } => {
            if json::JsonPointer::parse(at).is_none() || keys.is_empty() {
                return Err(bad);
            }
            if dense && !(keys.len() == 1 && keys[0].kind == KeyKind::Int) {
                return Err(bad);
            }
        }
        TableLayout::FilePerRecord { .. } if !matches!(spec.files, FileSet::Dir { .. }) => {
            return Err(bad);
        }
        TableLayout::NestedObject { levels: [] } => return Err(bad),
        _ => {}
    }
    let pointers = spec
        .read_only
        .iter()
        .map(|r| r.field)
        .chain(spec.budgets.iter().map(|b| b.field))
        .chain(spec.refs.iter().flat_map(|r| r.fields.iter().copied()));
    for p in pointers {
        if json::JsonPointer::parse(p).is_none_or(|p| p.is_root()) {
            return Err(bad);
        }
    }
    Ok(())
}

fn files_overlap(a: FileSet, b: FileSet) -> bool {
    let inside = |file: &str, dir: &str| file.strip_prefix(dir).is_some_and(|r| r.starts_with('/'));
    match (a, b) {
        (FileSet::File(x), FileSet::File(y)) => x == y,
        (FileSet::File(f), FileSet::Dir { dir, .. })
        | (FileSet::Dir { dir, .. }, FileSet::File(f)) => inside(f, dir),
        (FileSet::Dir { dir: x, ext: ex }, FileSet::Dir { dir: y, ext: ey }) => {
            ex == ey && (x == y || inside(x, y) || inside(y, x))
        }
    }
}
