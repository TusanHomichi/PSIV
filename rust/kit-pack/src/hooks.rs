//! The behavioural half of what a game supplies: checks and shorthands the
//! engine cannot express as table data.
//!
//! Every method has a default that does nothing game-specific, so a game
//! implements only what its pack needs. The engine calls these at fixed
//! points of patching, diffing, overlay building and schema generation; each
//! method's doc names its point.

use crate::ModError;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Which layer is asking [`PackHooks::claims_new_file`] about a patch file
/// that has no table to patch yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewFileLayer {
    /// An ordinary mod layer; the file exists neither in the base pack nor in
    /// an earlier mod.
    Standard,
    /// A total-conversion (`replaces_base`) layer; the file was supplied by no
    /// earlier layer.
    TotalConversion,
}

/// A brand-new pack file a mod creates through `patches/`, handed to
/// [`PackHooks::register_new_file`].
#[derive(Debug)]
pub struct NewFile<'a> {
    /// Pack-relative path of the new file.
    pub rel_file: &'a str,
    /// Mod-relative label for errors (`patches/<rel_file>`).
    pub label: &'a str,
    /// Id of the mod creating the file.
    pub mod_id: &'a str,
    /// The new file's complete JSON.
    pub json: &'a Value,
    /// The base pack, or `None` when the overlay is isolated from it.
    pub base_pack: Option<&'a Path>,
    /// Every JSON table patched or supplied so far, by pack-relative path. The
    /// hook may load and edit an index file here (the engine renders it).
    pub patched: &'a mut BTreeMap<String, Value>,
}

/// Unknown-field verdict for a whole pack table (see [`PackHooks::table_fields`]).
pub type IgnoredFields = Result<BTreeSet<String>, String>;

/// Game-specific checks and shorthands. `Sync` so one value can serve threads.
pub trait PackHooks: Sync {
    /// Paths serde ignored while reading `value` as the game's type for the
    /// whole table `rel_file` (see [`crate::ignored_paths`]), or `None` when
    /// the game has no type for that file. A patched table may add no path the
    /// unmodified table did not already have.
    fn table_fields(&self, _rel_file: &str, _value: &Value) -> Option<IgnoredFields> {
        None
    }

    /// Keys a typed table absorbs through `#[serde(flatten)]` maps (which
    /// serde never reports as ignored). A patch may add none of them.
    fn flattened_keys(&self, _rel_file: &str, _value: &Value) -> BTreeSet<String> {
        BTreeSet::new()
    }

    /// Whether a typed table's non-unknown-field errors (a value out of
    /// range) may wait for the game's own loader, which reports them with
    /// fuller context. `false` makes the patch itself fail.
    fn defers_value_errors(&self, _rel_file: &str) -> bool {
        true
    }

    /// Whether `rel_file` is a pack table the game reads with its own types.
    /// Such a path can change only through `patches/`, never as an asset.
    fn is_table(&self, _rel_file: &str) -> bool {
        false
    }

    /// Checks one record a mod appends with `"$add"` against the game's type
    /// for the table at `table_path`. Errors name the table and record.
    fn validate_added_record(&self, _record: AddedRecord<'_>) -> Result<(), String> {
        Ok(())
    }

    /// Expands a record a mod appends with `"$add"` into its stored form, for
    /// tables with an authoring shorthand. `None` keeps the record as written.
    fn expand_added_record(&self, _record: AddedRecord<'_>) -> Result<Option<Value>, String> {
        Ok(None)
    }

    /// The reverse of [`Self::expand_added_record`] for `diff`: the shorthand a
    /// new record exports as, or `None` to export it as stored.
    fn export_added_record(
        &self,
        _rel_file: &str,
        _table_path: &[&str],
        _record: &Map<String, Value>,
    ) -> Option<Value> {
        None
    }

    /// Applies an authoring shorthand inside one patched object at
    /// `schema_path`. Returns the patch keys it consumed (the engine applies
    /// the rest as ordinary fields), or `None` when the object uses none.
    fn apply_shorthand(
        &self,
        _at: ShorthandSite<'_>,
        _base: &mut Map<String, Value>,
        _patch: &Map<String, Value>,
    ) -> Result<Option<&'static [&'static str]>, String> {
        Ok(None)
    }

    /// The reverse of [`Self::apply_shorthand`] for `diff`: the shorthand that
    /// reproduces `edited` from `base`, and the stored keys it stands for (the
    /// engine diffs every other key itself). `None` when no shorthand fits.
    fn diff_shorthand(
        &self,
        _rel_file: &str,
        _schema_path: &[&str],
        _base: &Map<String, Value>,
        _edited: &Map<String, Value>,
    ) -> Option<(Map<String, Value>, &'static [&'static str])> {
        None
    }

    /// Whether a patch file with no table under it creates a new file this
    /// hook registers (see [`Self::register_new_file`]).
    fn claims_new_file(
        &self,
        _rel_file: &str,
        _layer: NewFileLayer,
        _patched: &BTreeMap<String, Value>,
    ) -> bool {
        false
    }

    /// Checks and registers a new file claimed by [`Self::claims_new_file`],
    /// for example by listing it in the pack's index. The engine then stores
    /// the file and records the mod as its provenance.
    fn register_new_file(&self, new_file: NewFile<'_>) -> Result<(), ModError> {
        Err(ModError::new(
            new_file.mod_id,
            new_file.label,
            "this game registers no new files",
        ))
    }

    /// Tidies one exported patch after `diff_packs` (for example dropping an
    /// entry the overlay reconciles by itself). `changed_assets` holds every
    /// exported asset path. Returns `false` to drop the patch entirely.
    fn tidy_exported_patch(
        &self,
        _rel_file: &str,
        _base: &Value,
        _patch: &mut Value,
        _changed_assets: &BTreeSet<String>,
    ) -> bool {
        true
    }

    /// Adds shorthand properties to the sparse-patch schema of the object at
    /// `path` (`props` are its properties, `object` the schema node).
    fn extend_patch_schema(
        &self,
        _rel_file: &str,
        _path: &[&str],
        _props: &mut Map<String, Value>,
        _object: &mut Map<String, Value>,
    ) {
    }

    /// Adjusts the complete-record schema of a new `"$add"` record in the
    /// table at `record_path` (the record's own path, ending in `"*"`).
    fn adjust_new_record_schema(
        &self,
        _rel_file: &str,
        _record_path: &[&str],
        _key_field: &str,
        complete: Value,
    ) -> Value {
        complete
    }
}

/// Where a shorthand applies: the file, the object's schema path (`"*"` for
/// array elements) and its display path for error messages.
#[derive(Debug, Clone, Copy)]
pub struct ShorthandSite<'a> {
    /// Pack-relative path of the patched file.
    pub rel_file: &'a str,
    /// Schema path of the object.
    pub schema_path: &'a [&'a str],
    /// Display path of the object (record keys in place of `"*"`).
    pub display_path: &'a [&'a str],
}

/// One record appended with `"$add"`.
#[derive(Debug, Clone, Copy)]
pub struct AddedRecord<'a> {
    /// Pack-relative path of the patched file.
    pub rel_file: &'a str,
    /// Schema path of the table array.
    pub table_path: &'a [&'a str],
    /// Display label of the table (`a.b.c`).
    pub table_label: &'a str,
    /// The table's key field.
    pub key_field: &'a str,
    /// The record's key.
    pub id_key: &'a str,
    /// The record as written (or as expanded, for validation).
    pub record: &'a Value,
}

/// A game with no special tables: every hook keeps its default.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoHooks;

impl PackHooks for NoHooks {}
