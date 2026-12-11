//! Typed, located kit errors. Callers match [`ErrorKind`] variants and read
//! [`Location`] pointers and spans; nothing downstream parses messages.

use crate::json::{DecodeError, DecodeErrorKind, FileId, JsonPointer, Span, SyntaxErrorKind};
use crate::manifest::{PackId, PackKind, RelationKind, RelationProblem};
use crate::source::{RelPath, SourceError, SourceMap};
use crate::spec::{KeyProblem, RecordKey};
use std::fmt::{self, Write as _};
use std::ops::RangeInclusive;
use std::sync::Arc;

/// Structural location of an error: file, token span and JSON pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// File in the [`SourceMap`] (synthetic for kit-made values).
    pub file: FileId,
    /// Byte span of the offending token.
    pub span: Span,
    /// Pointer to the offending value (inside the file for file errors,
    /// `/<table>/<key>/...` for merged-record errors).
    pub pointer: JsonPointer,
}

/// One pack that contributed to a budget overrun.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetContributor {
    /// Record key.
    pub key: RecordKey,
    /// Cost of its value.
    pub cost: usize,
    /// Where the value was written.
    pub at: Location,
}

/// Every failure the kit reports.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum ErrorKind {
    /// A source could not list or read a file.
    Source(SourceError),
    /// A file is not valid JSON.
    Syntax(SyntaxErrorKind),
    /// A value does not decode as its declared type.
    Decode(DecodeErrorKind),
    /// A pack folder has no `mod.json`.
    MissingManifest,
    /// A pack uses an older descriptor name; rename it to `mod.json`.
    LegacyManifest {
        /// The legacy file found.
        found: &'static str,
    },
    /// `mod.json` is not a JSON object.
    ManifestNotObject,
    /// `schema_version` outside what this build reads.
    UnsupportedSchemaVersion {
        /// Declared version (`None` when not a non-negative integer).
        found: Option<u64>,
        /// Versions this build reads.
        supported: RangeInclusive<u32>,
    },
    /// `game` is not an object.
    GameBlockNotObject,
    /// The `game` block names another game.
    WrongGame {
        /// This game's namespace.
        expected: &'static str,
        /// The namespace found.
        found: String,
    },
    /// An invalid manifest relation.
    Relation {
        /// Which relation.
        relation: RelationKind,
        /// The id it names.
        target: PackId,
        /// What is wrong with it.
        problem: RelationProblem,
    },
    /// A record patch is not an object.
    PatchNotObject,
    /// A `$`-key the kit does not define.
    UnknownOperator {
        /// The key.
        op: String,
    },
    /// An operator combined with other members.
    MixedOperator {
        /// The operator.
        op: &'static str,
    },
    /// `"$delete"` with any value other than `true` (never a silent no-op).
    DeleteMarkerNotTrue,
    /// An operator inside a root pack's table (roots hold plain records).
    OperatorInRoot {
        /// The operator.
        op: String,
    },
    /// `"$add"` on a table that does not accept new records.
    AddNotAllowed {
        /// Table name.
        table: &'static str,
    },
    /// `"$delete"` on a table that does not accept removals.
    DeleteNotAllowed {
        /// Table name.
        table: &'static str,
    },
    /// `"$add"` of a key that already exists (never a silent overwrite).
    AddExisting {
        /// Table name.
        table: &'static str,
        /// The key.
        key: RecordKey,
        /// Where the existing record was written.
        existing: Location,
    },
    /// An edit or delete of a key that does not exist.
    UnknownRecord {
        /// Table name.
        table: &'static str,
        /// The key.
        key: RecordKey,
    },
    /// A dense table record whose key is not its position.
    DenseKeyGap {
        /// Table name.
        table: &'static str,
        /// Expected next key.
        expected: i64,
        /// Key found.
        found: RecordKey,
    },
    /// A member name or key field that is not a valid record key.
    InvalidRecordKey {
        /// Table name.
        table: &'static str,
        /// The text found.
        raw: String,
        /// What is wrong with it.
        problem: KeyProblem,
    },
    /// The same record key twice in one pack (two files, or twice in a file).
    DuplicateRecord {
        /// Table name.
        table: &'static str,
        /// The key.
        key: RecordKey,
        /// The first occurrence.
        first: Location,
    },
    /// A patch edits a record's key field (keys never change in place).
    KeyFieldPatched {
        /// Table name.
        table: &'static str,
        /// The key field.
        field: &'static str,
    },
    /// The packs given to the loader are not one root followed by overlays.
    BadLoadOrder {
        /// Position in the load order.
        index: usize,
        /// Kind found there.
        kind: PackKind,
    },
    /// A patch touching a code-backed field.
    ReadOnlyField {
        /// Table name.
        table: &'static str,
        /// The read-only field.
        field: JsonPointer,
        /// Engine capability that would allow it.
        capability: &'static str,
    },
    /// A shorthand and a plain member edit the same stored field.
    ShorthandConflict {
        /// The shorthand key.
        shorthand: &'static str,
        /// The stored field both edit.
        field: &'static str,
    },
    /// A consumer shorthand codec rejected its input (typed error inside;
    /// downcast to the consumer's error type).
    Shorthand(Arc<dyn std::error::Error + Send + Sync>),
    /// A `patches/` file that no table owns.
    UnknownPatchTarget {
        /// Pack-relative path below `patches/`.
        path: RelPath,
    },
    /// An asset path that is a table file (tables change only via patches).
    TableAsAsset {
        /// Pack-relative path below `assets/`.
        path: RelPath,
        /// Table owning the path.
        table: &'static str,
    },
    /// A file a pack of this kind may not contain.
    UnexpectedFile {
        /// Pack-relative path.
        path: RelPath,
        /// Kind of the pack.
        kind: PackKind,
    },
    /// A root pack lacks a required table.
    MissingRequiredTable {
        /// Table name.
        table: &'static str,
    },
    /// A table file has the wrong JSON shape for its layout.
    TableShape {
        /// Table name.
        table: &'static str,
        /// The shape the layout needs.
        expected: &'static str,
    },
    /// A cross-reference names a key the target table lacks.
    DanglingReference {
        /// Referencing table.
        table: &'static str,
        /// Referencing record.
        key: RecordKey,
        /// Referenced table.
        target: &'static str,
        /// The key named.
        value: String,
    },
    /// A cross-record budget is exceeded.
    BudgetExceeded {
        /// Budget name.
        budget: &'static str,
        /// Table name.
        table: &'static str,
        /// Limit.
        limit: usize,
        /// Actual total.
        total: usize,
        /// Records written by overlays, largest first (root records omitted).
        contributors: Vec<BudgetContributor>,
    },
}

/// A kit error with its location and, when known, the pack responsible.
#[derive(Debug, Clone)]
pub struct KitError {
    /// What went wrong.
    pub kind: ErrorKind,
    /// Where, when the error has a structural location.
    pub at: Option<Location>,
    /// Pack responsible, when known.
    pub pack: Option<PackId>,
}

impl KitError {
    /// An error at `at`.
    #[must_use]
    pub fn new(kind: ErrorKind, at: Option<Location>) -> Self {
        Self {
            kind,
            at,
            pack: None,
        }
    }

    /// The same error attributed to `pack`.
    #[must_use]
    pub fn in_pack(mut self, pack: &PackId) -> Self {
        self.pack.get_or_insert_with(|| pack.clone());
        self
    }

    /// Wraps a decode error whose origin is in `file` or a merged tree.
    #[must_use]
    pub fn decode(file: FileId, error: DecodeError) -> Self {
        let file = if error.origin.file.is_synthetic() {
            file
        } else {
            error.origin.file
        };
        Self::new(
            ErrorKind::Decode(error.kind),
            Some(Location {
                file,
                span: error.origin.span,
                pointer: error.pointer,
            }),
        )
    }

    /// The pointer of the location, as text (empty when unlocated).
    #[must_use]
    pub fn pointer(&self) -> String {
        self.at
            .as_ref()
            .map_or_else(String::new, |at| at.pointer.to_string())
    }
}

impl fmt::Display for ErrorKind {
    #[allow(clippy::too_many_lines, reason = "one arm per error kind")]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(e) => write!(f, "{e}"),
            Self::Syntax(k) => write!(f, "invalid JSON: {k:?}"),
            Self::Decode(k) => write!(f, "{k}"),
            Self::MissingManifest => f.write_str("folder has no mod.json"),
            Self::LegacyManifest { found } => {
                write!(
                    f,
                    "found legacy `{found}`; rename it to `mod.json` and update its fields"
                )
            }
            Self::ManifestNotObject => f.write_str("mod.json must be an object"),
            Self::UnsupportedSchemaVersion { found, supported } => write!(
                f,
                "schema_version {found:?} is not supported (this build reads {}..={})",
                supported.start(),
                supported.end()
            ),
            Self::GameBlockNotObject => f.write_str("`game` must be an object"),
            Self::WrongGame { expected, found } => {
                write!(f, "this pack is for `{found}`, not `{expected}`")
            }
            Self::Relation {
                relation,
                target,
                problem,
            } => {
                write!(f, "{relation:?} `{target}`: {problem:?}")
            }
            Self::PatchNotObject => f.write_str("record patch must be an object"),
            Self::UnknownOperator { op } => write!(f, "unknown operator `{op}`"),
            Self::MixedOperator { op } => write!(f, "`{op}` must be the only member"),
            Self::DeleteMarkerNotTrue => f.write_str("`$delete` must be `true`"),
            Self::OperatorInRoot { op } => write!(f, "`{op}` is not allowed in a root pack"),
            Self::AddNotAllowed { table } => write!(f, "table `{table}` does not accept `$add`"),
            Self::DeleteNotAllowed { table } => {
                write!(f, "table `{table}` does not accept `$delete`")
            }
            Self::AddExisting { table, key, .. } => {
                write!(f, "`$add` of existing record `{key}` in `{table}`")
            }
            Self::UnknownRecord { table, key } => write!(f, "no record `{key}` in `{table}`"),
            Self::DenseKeyGap {
                table,
                expected,
                found,
            } => {
                write!(
                    f,
                    "dense table `{table}` expected key {expected}, found {found}"
                )
            }
            Self::InvalidRecordKey {
                table,
                raw,
                problem,
            } => {
                write!(f, "`{raw}` is not a `{table}` key ({problem:?})")
            }
            Self::DuplicateRecord { table, key, .. } => {
                write!(f, "record `{key}` of `{table}` appears twice in one pack")
            }
            Self::KeyFieldPatched { table, field } => {
                write!(f, "`{table}` key field `{field}` cannot be patched")
            }
            Self::BadLoadOrder { index, kind } => {
                write!(f, "load order position {index} holds a {kind:?} pack")
            }
            Self::ReadOnlyField {
                table,
                field,
                capability,
            } => write!(
                f,
                "`{table}` field `{field}` is code-backed; patching it needs engine capability `{capability}`"
            ),
            Self::ShorthandConflict { shorthand, field } => {
                write!(
                    f,
                    "shorthand `{shorthand}` and a plain edit both write `{field}`"
                )
            }
            Self::Shorthand(e) => write!(f, "{e}"),
            Self::UnknownPatchTarget { path } => write!(f, "no table owns `patches/{path}`"),
            Self::TableAsAsset { path, table } => {
                write!(
                    f,
                    "`assets/{path}` is table `{table}`; change it with a patch"
                )
            }
            Self::UnexpectedFile { path, kind } => {
                write!(f, "`{path}` does not belong in a {kind:?} pack")
            }
            Self::MissingRequiredTable { table } => write!(f, "root pack lacks table `{table}`"),
            Self::TableShape { table, expected } => write!(f, "table `{table}` must be {expected}"),
            Self::DanglingReference {
                table,
                key,
                target,
                value,
            } => {
                write!(
                    f,
                    "`{table}` record `{key}` references missing `{target}` key `{value}`"
                )
            }
            Self::BudgetExceeded {
                budget,
                table,
                limit,
                total,
                ..
            } => {
                write!(
                    f,
                    "budget `{budget}` of `{table}` exceeded: {total} > {limit}"
                )
            }
        }
    }
}

impl fmt::Display for KitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(pack) = &self.pack {
            write!(f, "[{pack}] ")?;
        }
        write!(f, "{}", self.kind)?;
        if let Some(at) = &self.at
            && !at.pointer.is_root()
        {
            write!(f, " at `{}`", at.pointer)?;
        }
        Ok(())
    }
}

impl std::error::Error for KitError {}

/// Every error one load or check found (never just the first).
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// Errors in discovery order.
    pub errors: Vec<KitError>,
}

impl Report {
    /// Whether no errors were found.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }

    /// Compiler-style rendering with file, line and column for each error.
    #[must_use]
    pub fn render(&self, sources: &SourceMap) -> String {
        let mut out = String::new();
        for error in &self.errors {
            let _ = write!(out, "error: {error}");
            if let Some(at) = &error.at
                && let Some(file) = sources.file(at.file)
            {
                let (line, col) = crate::json::line_col(&file.text, at.span.start);
                let _ = write!(
                    out,
                    "\n  --> {}/{}:{line}:{col}",
                    file.source_label, file.path
                );
            }
            out.push('\n');
        }
        out
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for e in &self.errors {
            writeln!(f, "{e}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Report {}
