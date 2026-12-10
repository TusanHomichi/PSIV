//! [`ModEngine`]: one game's [`PackSpec`] and [`PackHooks`], the handle every
//! patch, diff, overlay and schema operation runs through.

use crate::diff::DiffOptions;
use crate::hooks::PackHooks;
use crate::patch::{self, ApplyContext, DiffContext};
use crate::spec::PackSpec;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Identity of one keyed record: `(rel_file, table_label, record_key)`.
pub type RecordKey = (String, String, String);

/// Which mods added, edited and deleted which keyed records, across every
/// patch an overlay applied (later mods see earlier mods' records).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordLedger {
    /// The mod that added each record (cleared when a later mod deletes it).
    pub added_owners: BTreeMap<RecordKey, String>,
    /// Every record a mod added or edited.
    pub touched: BTreeSet<RecordKey>,
    /// The mod that deleted each record (cleared when a later mod re-adds it).
    pub deleted: BTreeMap<RecordKey, String>,
}

/// One game's mod engine: its declarative [`PackSpec`] and its [`PackHooks`].
///
/// Cheap to copy; build one wherever it is needed from the game's statics.
#[derive(Clone, Copy)]
pub struct ModEngine<'a> {
    spec: &'a PackSpec,
    hooks: &'a dyn PackHooks,
}

impl std::fmt::Debug for ModEngine<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModEngine")
            .field("spec", self.spec)
            .finish_non_exhaustive()
    }
}

impl<'a> ModEngine<'a> {
    /// Pairs a game's spec and hooks.
    #[must_use]
    pub const fn new(spec: &'a PackSpec, hooks: &'a dyn PackHooks) -> Self {
        Self { spec, hooks }
    }

    /// The game's declarative pack spec.
    #[must_use]
    pub fn spec(&self) -> &'a PackSpec {
        self.spec
    }

    /// The game's hooks.
    #[must_use]
    pub fn hooks(&self) -> &'a dyn PackHooks {
        self.hooks
    }

    /// Applies `patch` onto `base` in place, using ID-keyed merging for known
    /// table arrays, explicit `"$add"` appending for additive-capable tables,
    /// sparse cell patching for known 2D grids, and strict schema-validated
    /// merging for objects.
    pub fn apply_json_patch(
        &self,
        base: &mut Value,
        patch: &Value,
        rel_file: &str,
    ) -> Result<(), String> {
        let baseline = self.prepare_baseline(rel_file, base);
        let mut ctx = ApplyContext::standalone(baseline.is_none());
        patch::apply_at_slice(*self, base, patch, rel_file, &[], &[], &mut ctx)?;
        if let Some(baseline) = &baseline {
            self.verify_patched(rel_file, baseline, base)?;
        }
        Ok(())
    }

    /// Like [`Self::apply_json_patch`], recording which records `mod_id`
    /// added, edited and deleted in `ledger`.
    pub(crate) fn apply_json_patch_tracked(
        &self,
        base: &mut Value,
        patch: &Value,
        rel_file: &str,
        mod_id: &str,
        ledger: &mut RecordLedger,
    ) -> Result<(), String> {
        let baseline = self.prepare_baseline(rel_file, base);
        let mut ctx = ApplyContext {
            strict_base_keys: baseline.is_none(),
            mod_id: Some(mod_id),
            ledger: Some(ledger),
            added_tables: BTreeSet::new(),
        };
        patch::apply_at_slice(*self, base, patch, rel_file, &[], &[], &mut ctx)?;
        if let Some(baseline) = &baseline {
            self.verify_patched(rel_file, baseline, base)?;
        }
        Ok(())
    }

    /// Computes a minimal sparse JSON patch such that applying it to `base`
    /// reproduces `edited`. Returns `Ok(None)` when `base == edited`.
    ///
    /// Fails closed (strict shareability, [`DiffOptions::default`]) if exporting
    /// the diff would copy a whole non-empty unkeyed base JSON array. Appended
    /// records in additive-capable ID-keyed tables export under `"$add"`;
    /// deletions, reorders, duplicates, and additions in non-additive tables fail
    /// closed.
    pub fn diff_json(
        &self,
        base: &Value,
        edited: &Value,
        rel_file: &str,
    ) -> Result<Option<Value>, String> {
        self.diff_json_with_options(base, edited, rel_file, DiffOptions::default())
    }

    /// Like [`Self::diff_json`], with explicit [`DiffOptions`] controlling
    /// whether non-delta whole base array copies are permitted.
    pub fn diff_json_with_options(
        &self,
        base: &Value,
        edited: &Value,
        rel_file: &str,
        options: DiffOptions,
    ) -> Result<Option<Value>, String> {
        let mut copied = Vec::new();
        self.diff_json_tracked(base, edited, rel_file, options, &mut copied)
    }

    pub(crate) fn diff_json_tracked(
        &self,
        base: &Value,
        edited: &Value,
        rel_file: &str,
        options: DiffOptions,
        copied_base_arrays: &mut Vec<String>,
    ) -> Result<Option<Value>, String> {
        let mut ctx = DiffContext {
            allow_derived: options.allow_derived,
            copied_base_arrays,
            added_tables: BTreeSet::new(),
        };
        patch::diff_at_slice(*self, base, edited, rel_file, &[], &[], &mut ctx)
    }

    /// Why a mod may not supply `rel` through `assets/`, when it is JSON the
    /// pack reads as a table: `table_source` names where the table lives
    /// ("the base pack" or "the total conversion pack") and `has_table` says
    /// whether it holds `rel`.
    pub(crate) fn json_asset_conflict(
        &self,
        rel: &str,
        table_source: &str,
        has_table: bool,
    ) -> Option<String> {
        use crate::layout::{MOD_ASSETS_DIR, MOD_PATCHES_DIR};
        if !rel.ends_with(".json") {
            return None;
        }
        if has_table {
            return Some(format!(
                "{table_source}'s `{rel}` changes through `{MOD_PATCHES_DIR}/{rel}`, which checks \
                 the edit; a replacement under `{MOD_ASSETS_DIR}/` would skip that check"
            ));
        }
        (rel == self.spec.pack_manifest || self.hooks.is_table(rel)).then(|| {
            format!(
                "`{rel}` is a pack table path, and {table_source} has no such table to check \
                 an asset against"
            )
        })
    }
}
