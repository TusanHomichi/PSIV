//! The declarative half of what a game supplies: which pack tables are
//! ID-keyed arrays, which are 2D cell grids, which objects are free-form maps,
//! and which count fields follow a table's length.
//!
//! A game builds one [`PackSpec`] (usually a `static`) and passes it, with its
//! [`crate::PackHooks`], to [`crate::ModEngine`]. The engine reads nothing
//! else about the game's tables.

/// Pattern matching one or more pack-relative JSON paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilePattern {
    /// Exact pack-relative path (for example `"items.json"`).
    Exact(&'static str),
    /// Directory prefix and filename suffix (for example `"rooms/"` + `".json"`).
    Prefix {
        /// Leading directory prefix including trailing `/`.
        prefix: &'static str,
        /// Required filename suffix.
        suffix: &'static str,
    },
}

impl FilePattern {
    /// Whether `rel_file` matches this pattern.
    #[must_use]
    pub fn matches(self, rel_file: &str) -> bool {
        match self {
            Self::Exact(exact) => rel_file == exact,
            Self::Prefix { prefix, suffix } => {
                rel_file.starts_with(prefix) && rel_file.ends_with(suffix)
            }
        }
    }
}

/// Declarative specification of one ID-keyed pack table array.
///
/// `path` is the JSON path from the file root to the array, with `"*"`
/// standing for any element of an enclosing array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyedArraySpec {
    /// Files holding the table.
    pub file: FilePattern,
    /// JSON path of the array inside the file.
    pub path: &'static [&'static str],
    /// Field every record carries as its stable key.
    pub key_field: &'static str,
    /// Whether this table supports explicit additive record creation via `"$add"`.
    pub allow_add: bool,
    /// Whether appended records must carry a dense 0-based positional key
    /// matching their resulting array index (`base_arr.len() + offset`).
    pub dense_key: bool,
    /// Whether this table is mod-only (empty in unmodified packs).
    pub mod_only: bool,
}

impl KeyedArraySpec {
    /// A table whose existing records may be edited but never added or removed.
    #[must_use]
    pub const fn edit_only(
        file: FilePattern,
        path: &'static [&'static str],
        key_field: &'static str,
    ) -> Self {
        Self {
            file,
            path,
            key_field,
            allow_add: false,
            dense_key: false,
            mod_only: false,
        }
    }

    /// A table that also accepts `"$add"` and `"$delete"`.
    #[must_use]
    pub const fn additive(
        file: FilePattern,
        path: &'static [&'static str],
        key_field: &'static str,
    ) -> Self {
        Self {
            allow_add: true,
            ..Self::edit_only(file, path, key_field)
        }
    }

    /// An additive table whose keys are the records' 0-based positions.
    #[must_use]
    pub const fn additive_dense(
        file: FilePattern,
        path: &'static [&'static str],
        key_field: &'static str,
    ) -> Self {
        Self {
            dense_key: true,
            ..Self::additive(file, path, key_field)
        }
    }

    /// An additive table that unmodified packs leave empty.
    #[must_use]
    pub const fn additive_mod_only(
        file: FilePattern,
        path: &'static [&'static str],
        key_field: &'static str,
    ) -> Self {
        Self {
            mod_only: true,
            ..Self::additive(file, path, key_field)
        }
    }
}

/// Allowed value domain of one 2D grid's cells.
///
/// `label` is quoted in error messages ("expected a {label}").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellValueKind {
    /// Largest value a cell may hold.
    pub max: u16,
    /// Human-readable name of the value domain, quoted in errors.
    pub label: &'static str,
    /// Whether base rows may also be strings of hex nibbles (one per cell).
    pub hex_rows: bool,
}

impl CellValueKind {
    /// Largest value a cell may hold, widened for JSON comparisons.
    #[must_use]
    pub fn max_value(self) -> u64 {
        u64::from(self.max)
    }
}

/// Declarative specification of one 2D grid that supports sparse cell patches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellGridSpec {
    /// Files holding the grid.
    pub file: FilePattern,
    /// JSON path of the row array inside the file.
    pub path: &'static [&'static str],
    /// Value domain of the grid's cells.
    pub kind: CellValueKind,
}

/// A JSON object whose keys are free-form (asset paths, characters, roles)
/// rather than fixed struct fields: patches may add keys and `null` removes one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DynamicMapSpec {
    /// Files holding the map.
    pub file: FilePattern,
    /// JSON path of the object inside the file.
    pub path: &'static [&'static str],
}

/// How one count field derives from the tables beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountRule {
    /// `count` holds the length of the sibling array `table`.
    Length {
        /// Sibling array whose length is counted.
        table: &'static str,
        /// Count field kept equal to that length.
        count: &'static str,
    },
    /// `count` holds the summed lengths of `nested` inside every element of
    /// the sibling array `table`.
    NestedLength {
        /// Sibling array of records.
        table: &'static str,
        /// Array inside each record whose lengths are summed.
        nested: &'static str,
        /// Count field kept equal to the sum.
        count: &'static str,
    },
}

/// Count fields that follow table lengths at one object of one file.
///
/// After `"$add"`/`"$delete"` resizes a table, the engine rewrites these
/// counts (unless the patch set the count itself), and `diff` drops a count
/// that matches the reconciled length so exported mods compose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DerivedCountSpec {
    /// Files holding the counted object.
    pub file: FilePattern,
    /// JSON path of the object holding both the tables and the counts.
    pub path: &'static [&'static str],
    /// The counts at that object, applied in order.
    pub rules: &'static [CountRule],
}

/// Everything declarative a game tells the engine about its pack.
#[derive(Debug, Clone, Copy)]
pub struct PackSpec {
    /// Every table array that supports sparse ID-keyed patching and diffing.
    pub keyed_arrays: &'static [KeyedArraySpec],
    /// Every 2D grid that supports sparse cell patching and diffing.
    pub cell_grids: &'static [CellGridSpec],
    /// Every free-form JSON object map.
    pub dynamic_maps: &'static [DynamicMapSpec],
    /// Every count field that follows a table's length.
    pub derived_counts: &'static [DerivedCountSpec],
    /// Pack-relative path of the pack's own manifest, which mods never patch
    /// or replace as an asset (a total conversion supplies its own).
    pub pack_manifest: &'static str,
}

impl PackSpec {
    /// The keyed-array spec addressed by `path` inside `rel_file`, if any.
    #[must_use]
    pub fn keyed_array(&self, rel_file: &str, path: &[&str]) -> Option<&'static KeyedArraySpec> {
        self.keyed_arrays
            .iter()
            .find(|spec| spec.file.matches(rel_file) && spec.path == path)
    }

    /// The stable ID field of the keyed array at `path` inside `rel_file`.
    #[must_use]
    pub fn array_key_field(&self, rel_file: &str, path: &[&str]) -> Option<&'static str> {
        self.keyed_array(rel_file, path).map(|spec| spec.key_field)
    }

    /// The grid spec addressed by `path` inside `rel_file`, if any.
    #[must_use]
    pub fn cell_grid(&self, rel_file: &str, path: &[&str]) -> Option<&'static CellGridSpec> {
        self.cell_grids
            .iter()
            .find(|spec| spec.file.matches(rel_file) && spec.path == path)
    }

    /// Whether `path` inside `rel_file` is a free-form object map.
    #[must_use]
    pub fn is_dynamic_map(&self, rel_file: &str, path: &[&str]) -> bool {
        self.dynamic_maps
            .iter()
            .any(|spec| spec.file.matches(rel_file) && spec.path == path)
    }

    /// The count rules at `path` inside `rel_file` (empty when none).
    #[must_use]
    pub fn derived_counts(&self, rel_file: &str, path: &[&str]) -> &'static [CountRule] {
        self.derived_counts
            .iter()
            .find(|spec| spec.file.matches(rel_file) && spec.path == path)
            .map_or(&[], |spec| spec.rules)
    }
}
