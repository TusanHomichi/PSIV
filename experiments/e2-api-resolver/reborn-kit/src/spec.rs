//! Declarative description of a game's pack tables.
//!
//! A game describes each table once with a [`TableSpec`] (usually a
//! `static`). Layout, permitted operations, read-only (code-backed) fields,
//! cross-references checked after every pack applies, aggregate budgets and
//! authoring shorthands are all data here; the loader reads nothing else
//! about the game's tables.

use crate::codec::ShorthandCodec;
use crate::json::JsonPointer;
use std::fmt;

/// Which files hold a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileSet {
    /// One file at this pack-relative path.
    File(&'static str),
    /// Every `*.<ext>` file directly or deeply under `dir`, merged into one
    /// table. The same record key in two files is an error, never an
    /// overwrite.
    Dir {
        /// Pack-relative directory, without trailing `/`.
        dir: &'static str,
        /// File extension without the dot.
        ext: &'static str,
    },
}

/// Type of one record key part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    /// Canonical decimal integer (no sign on zero, no leading zeros).
    Int,
    /// Non-empty string without `/`.
    Str,
}

/// One named key field of a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyField {
    /// Field name inside each record.
    pub name: &'static str,
    /// Its type.
    pub kind: KeyKind,
}

/// How records sit inside a table file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableLayout {
    /// `{ "<key>": record }`.
    KeyedObject {
        /// Type of the member names.
        key: KeyKind,
    },
    /// `{ "<k1>": { "<k2>": record } }`, one nesting level per key part.
    NestedObject {
        /// Types of the nesting levels, outermost first.
        levels: &'static [KeyKind],
    },
    /// An array of records at `at`, each carrying its key fields. When
    /// `dense`, the single integer key must equal the array index, so records
    /// may be appended at the end but never deleted.
    KeyedArray {
        /// Pointer to the array inside the file (`""` for the root).
        at: &'static str,
        /// Key fields inside each record (composite keys have several).
        keys: &'static [KeyField],
        /// Whether keys are dense array positions.
        dense: bool,
    },
    /// One record per file (requires [`FileSet::Dir`]), keyed by a field.
    FilePerRecord {
        /// The key field inside each file.
        key: KeyField,
    },
}

/// A field no pack may patch, because the game reads it from code rather
/// than data (the read-only code-backed seam).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadOnlyField {
    /// Record-relative pointer (`/formation`).
    pub field: &'static str,
    /// Engine capability that would make the field writable.
    pub capability: &'static str,
}

/// A typed reference from this table's records to another table's keys,
/// checked after every pack has applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrossRef {
    /// Record-relative pointers forming the referenced key, one per key part
    /// of the target (a `*` token matches every array element).
    pub fields: &'static [&'static str],
    /// Name of the referenced table.
    pub target: &'static str,
}

/// A cross-record limit: the sum of `measure(field)` over every record must
/// not exceed `limit` (a shared string heap, for example).
#[derive(Debug, Clone, Copy)]
pub struct Budget {
    /// Budget name for diagnostics.
    pub name: &'static str,
    /// Record-relative pointer of a string field.
    pub field: &'static str,
    /// Maximum total.
    pub limit: usize,
    /// Encoded cost of one value (for example bytes in the game's charset).
    pub measure: fn(&str) -> usize,
}

/// Declarative description of one table.
#[derive(Clone, Copy)]
pub struct TableSpec {
    /// Unique table name (used by cross-references and diagnostics).
    pub name: &'static str,
    /// Files holding the table.
    pub files: FileSet,
    /// How records sit in those files.
    pub layout: TableLayout,
    /// Whether every root pack must supply it.
    pub required: bool,
    /// Whether overlays may append records with `"$add"`.
    pub allow_add: bool,
    /// Whether overlays may remove records with `"$delete": true`.
    pub allow_delete: bool,
    /// Fields no pack may patch.
    pub read_only: &'static [ReadOnlyField],
    /// References checked after every pack applies.
    pub refs: &'static [CrossRef],
    /// Cross-record limits checked after every pack applies.
    pub budgets: &'static [Budget],
    /// Authoring shorthands accepted in record patches.
    pub codecs: &'static [&'static dyn ShorthandCodec],
}

impl fmt::Debug for TableSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TableSpec")
            .field("name", &self.name)
            .field("files", &self.files)
            .field("layout", &self.layout)
            .finish_non_exhaustive()
    }
}

impl TableSpec {
    /// A table with no extra rules: edits only, nothing read-only.
    #[must_use]
    pub const fn new(name: &'static str, files: FileSet, layout: TableLayout) -> Self {
        Self {
            name,
            files,
            layout,
            required: true,
            allow_add: false,
            allow_delete: false,
            read_only: &[],
            refs: &[],
            budgets: &[],
            codecs: &[],
        }
    }

    /// Whether `path` is one of this table's files.
    #[must_use]
    pub fn owns(&self, path: &crate::RelPath) -> bool {
        match self.files {
            FileSet::File(file) => path.as_str() == file,
            FileSet::Dir { dir, ext } => {
                path.strip_dir(dir).is_some() && path.extension() == Some(ext)
            }
        }
    }

    /// Number of key parts.
    #[must_use]
    pub fn key_arity(&self) -> usize {
        match self.layout {
            TableLayout::KeyedObject { .. } | TableLayout::FilePerRecord { .. } => 1,
            TableLayout::NestedObject { levels } => levels.len(),
            TableLayout::KeyedArray { keys, .. } => keys.len(),
        }
    }

    /// Kinds of the key parts.
    #[must_use]
    pub fn key_kinds(&self) -> Vec<KeyKind> {
        match self.layout {
            TableLayout::KeyedObject { key } => vec![key],
            TableLayout::FilePerRecord { key } => vec![key.kind],
            TableLayout::NestedObject { levels } => levels.to_vec(),
            TableLayout::KeyedArray { keys, .. } => keys.iter().map(|k| k.kind).collect(),
        }
    }

    /// Whether `pointer` (record-relative) touches a read-only field.
    #[must_use]
    pub fn read_only_hit(&self, pointer: &JsonPointer) -> Option<&ReadOnlyField> {
        self.read_only
            .iter()
            .find(|ro| JsonPointer::parse(ro.field).is_some_and(|field| field.overlaps(pointer)))
    }
}

/// One part of a record key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeyPart {
    /// Integer part.
    Int(i64),
    /// String part.
    Str(String),
}

impl fmt::Display for KeyPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Int(n) => write!(f, "{n}"),
            Self::Str(s) => f.write_str(s),
        }
    }
}

/// A record key (one part, or several for composite and nested tables).
/// Rendered as parts joined by `/`, which is how patch files name records.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RecordKey(pub Vec<KeyPart>);

/// Why a patch member name is not a record key of its table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeyProblem {
    /// Wrong number of `/`-separated parts.
    Arity,
    /// An integer part that is not canonical decimal.
    NotInteger,
    /// An empty string part.
    Empty,
    /// A record's own key field disagrees with the key it is filed under.
    Mismatch,
}

impl RecordKey {
    /// A single integer key.
    #[must_use]
    pub fn int(n: i64) -> Self {
        Self(vec![KeyPart::Int(n)])
    }

    /// A single string key.
    #[must_use]
    pub fn str(s: &str) -> Self {
        Self(vec![KeyPart::Str(s.to_owned())])
    }

    /// Parses a rendered key against the table's key kinds.
    pub fn parse(raw: &str, kinds: &[KeyKind]) -> Result<Self, KeyProblem> {
        let parts: Vec<&str> = if kinds.len() == 1 {
            vec![raw]
        } else {
            raw.split('/').collect()
        };
        if parts.len() != kinds.len() {
            return Err(KeyProblem::Arity);
        }
        parts
            .iter()
            .zip(kinds)
            .map(|(part, kind)| KeyPart::parse(part, *kind))
            .collect::<Result<Vec<_>, _>>()
            .map(Self)
    }
}

impl KeyPart {
    /// Parses one part as `kind`. Integer parts must be canonical so a key
    /// renders back to the same text.
    pub fn parse(raw: &str, kind: KeyKind) -> Result<Self, KeyProblem> {
        if raw.is_empty() {
            return Err(KeyProblem::Empty);
        }
        match kind {
            KeyKind::Str => Ok(Self::Str(raw.to_owned())),
            KeyKind::Int => {
                let n: i64 = raw.parse().map_err(|_| KeyProblem::NotInteger)?;
                if n.to_string() == raw {
                    Ok(Self::Int(n))
                } else {
                    Err(KeyProblem::NotInteger)
                }
            }
        }
    }
}

impl fmt::Display for RecordKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, part) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("/")?;
            }
            write!(f, "{part}")?;
        }
        Ok(())
    }
}
