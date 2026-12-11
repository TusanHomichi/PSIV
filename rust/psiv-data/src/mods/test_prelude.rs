//! Shared imports for PSIV's mod tests: the [`kit_pack`] calls the tests make
//! most, bound once to PSIV's [`ModManifest`] and [`mod_engine`] so a test body
//! names neither (no generic parameter to infer, no engine to pass).

pub(crate) use crate::PACK_FORMAT_VERSION;
pub(crate) use kit_pack::{
    DiffOptions, DiffSummary, MOD_ASSETS_DIR, MOD_MANIFEST_FILE, MOD_PATCHES_DIR, MOD_PROFILE_FILE,
    MOD_PROFILE_FORMAT_VERSION, ModError, ModProfile, ShareabilityNotice,
    VersionCompatibilityPolicy, collect_pack_files, init_mod_dir, is_valid_mod_id,
    mod_save_profile_slug, normalize_rel,
};
pub(crate) use std::fs;
pub(crate) use std::path::{Path, PathBuf};

use super::{DiscoveredMod, ModInventoryEntry, ModManifest, mod_engine};
use serde_json::Value;

pub(crate) fn load_mod(mod_dir: &Path) -> Result<DiscoveredMod, ModError> {
    kit_pack::load_mod(mod_dir)
}

pub(crate) fn discover_mods(mods_dir: &Path) -> Result<Vec<DiscoveredMod>, ModError> {
    kit_pack::discover_mods(mods_dir)
}

pub(crate) fn inspect_mods_dir(mods_dir: &Path) -> Result<Vec<ModInventoryEntry>, ModError> {
    kit_pack::inspect_mods_dir(mods_dir)
}

pub(crate) fn set_mod_enabled(mod_dir: &Path, enabled: bool) -> Result<ModManifest, ModError> {
    kit_pack::set_mod_enabled(mod_dir, enabled)
}

pub(crate) fn find_mod_dir_by_id(mods_dir: &Path, mod_id: &str) -> Option<PathBuf> {
    kit_pack::find_mod_dir_by_id::<ModManifest>(mods_dir, mod_id)
}

pub(crate) fn apply_json_patch(base: &mut Value, patch: &Value, rel: &str) -> Result<(), String> {
    mod_engine().apply_json_patch(base, patch, rel)
}

pub(crate) fn diff_json(base: &Value, edited: &Value, rel: &str) -> Result<Option<Value>, String> {
    mod_engine().diff_json(base, edited, rel)
}

pub(crate) fn diff_json_with_options(
    base: &Value,
    edited: &Value,
    rel: &str,
    options: DiffOptions,
) -> Result<Option<Value>, String> {
    mod_engine().diff_json_with_options(base, edited, rel, options)
}

pub(crate) fn diff_packs(
    base_pack: &Path,
    edited_pack: &Path,
    out_mod: &Path,
    manifest: &ModManifest,
) -> Result<DiffSummary, ModError> {
    kit_pack::diff_packs(mod_engine(), base_pack, edited_pack, out_mod, manifest)
}

pub(crate) fn diff_packs_with_options(
    base_pack: &Path,
    edited_pack: &Path,
    out_mod: &Path,
    manifest: &ModManifest,
    options: DiffOptions,
) -> Result<DiffSummary, ModError> {
    kit_pack::diff_packs_with_options(
        mod_engine(),
        base_pack,
        edited_pack,
        out_mod,
        manifest,
        options,
    )
}

pub(crate) fn audit_mod_shareability(
    base_pack: &Path,
    discovered: &DiscoveredMod,
) -> Result<Vec<ShareabilityNotice>, ModError> {
    kit_pack::audit_mod_shareability(mod_engine(), base_pack, discovered)
}
