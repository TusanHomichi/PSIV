//! Packs and mods on reborn-kit (#118, #885).
//!
//! Every pack, the game's own included, is a kit pack with a `mod.json`
//! ([`ext::PsivManifest`]). A root (`base`, `sandbox`, `total_conversion`)
//! supplies complete tables at their pack paths; an overlay supplies only
//! its edits:
//!
//! - `patches/<pack path>.json`: sparse, keyed patches the kit checks
//!   against PSIV's type model ([`spec`]) and composes in load order;
//! - `assets/<pack path>`: replacement files, latest pack wins;
//! - `scenes/*.script` and `scenes/*.json`: mod-authored scene programs.
//!
//! [`catalog`] finds packs and resolves the load order from the player's
//! entries in `settings.json`; [`PackOverlay`] serves the composed pack to
//! every `psiv-data` loader and runs PSIV's own rules over the result;
//! [`saves`] decides where saves go; [`diff`] and [`schema_gen`] are the
//! authoring tools.

pub mod bounded_source;
pub mod catalog;
mod derived;
pub mod diff;
pub mod ext;
pub mod mod_state;
mod overlay;
mod overlay_validate;
pub mod patching;
pub mod presentation;
pub mod rules;
pub mod saves;
mod scenes;
pub mod schema_gen;
pub mod spec;
#[cfg(test)]
pub(crate) mod test_fixtures;
#[cfg(test)]
mod tests;
pub mod wgsl_interface;

pub use bounded_source::{
    BoundedPackSource, BoundedReadError, MAX_GENERAL_ASSET_BYTES, MAX_MANIFEST_BYTES,
    MAX_WASM_BYTES, MAX_WGSL_BYTES, byte_limit_for_path,
};
pub use catalog::{
    MigrationScan, ModCatalog, Selection, effective_entries, entries_to_save, has_unreadable_packs,
    load_paths, plan_problem,
};
pub use diff::{DiffOptions, DiffSummary, ShareabilityNotice, audit_mod_shareability, diff_packs};
pub use ext::{PsivExt, PsivManifest, legacy_manifest_hint, parse_manifest, root_manifest};
pub use kit_pack::{GameExt, PackFingerprint, PackId, PackKind, StackFingerprint};
pub use mod_state::{
    MOD_SAVE_STATE_SCHEMA_VERSION, MOD_STATE_SCHEMA_FILE, ModSaveStateFile, ModStateFileError,
    parse_mod_state_str, read_slot_mod_state, remove_slot_mod_state, slot_mod_state_path,
    stage_slot_mod_state, validate_mod_state_key, write_slot_mod_state_atomic,
};
pub use overlay::{ActivePack, PackOverlay, ValidatedPack};
pub use presentation::{
    AudioBusWire, AudioCueSpecWire, AudioCuesDocWire, BUILTIN_MOD_OVERLAY_WGSL,
    CompiledPresentation, SHADER_PATH_BATTLE_OVERLAY, SHADER_PATH_POST_CRT, SLOT_BATTLE_OVERLAY,
    SLOT_POST_CRT, ThemeDocWire, psiv_default_moddable_theme, psiv_default_shader_registry,
    psiv_trusted_overlay_theme,
};
pub use rules::{
    CAP_SIM_BATTLE, CAP_SIM_SCRIPT, CAP_SIM_STATE, CAP_SIM_WORLD, CAP_WASM_BATTLE, CompiledHook,
    CompiledProvider, CompiledRules, CompiledScript, CompiledWasmProvider, DEFAULT_WASM_CALL_FUEL,
    DeclarativeCommand, DeclarativeHook, DeclarativeProvider, DeclarativeScript,
    DeclarativeScriptStep, FORMULA_ESCAPE_CHANCE, FORMULA_HEALING, FORMULA_HIT_CHANCE,
    FORMULA_PHYSICAL_DAMAGE, FORMULA_TECH_DAMAGE, FORMULA_VICTORY_EXP, FORMULA_VICTORY_MESETA,
    HOOK_BATTLE_DAMAGE, HOOK_BATTLE_START, HOOK_BATTLE_VICTORY, HOOK_FIELD_MAP_ENTER,
    HOOK_FIELD_TICK, HOST_CAPABILITIES, HookPhaseWire, KNOWN_WASM_PROVIDER_SLOTS,
    MAX_WASM_CALL_FUEL, PROVIDER_BATTLE_AI, PROVIDER_BATTLE_DAMAGE, PROVIDER_BATTLE_REWARDS,
    PSIV_WASM_IMPORT_MODULE, RULE_TABLE_DAMAGE_MODIFIERS, RULE_TABLE_REWARD_BONUS, RuleEntryWire,
    RulesDocument, WasmProviderSpec, hook_signature, host_capabilities_set, provider_signature,
    psiv_formula_catalog, psiv_rule_table_signatures, psiv_wasm_engine, psiv_wasm_policy,
    register_hook_signature, script_eval_var_signature,
};
pub use saves::{
    LEGACY_NOTE_FILE, LegacyProfile, MOD_PROFILE_FILE, MOD_PROFILE_FORMAT_VERSION, ModProfile,
    ModProfileDiff, ModProfileEntry, PRESENTATION, SavePlacement,
};
pub use schema_gen::{
    MOD_SCHEMA_FILE, SCENE_SCHEMA_FILE, check_mod_schemas, generate_mod_schemas, write_mod_schemas,
};
pub use wgsl_interface::{
    ALLOWED_FRAGMENT_BUILTINS, MAX_MESH2D_FRAGMENT_INPUT_LOCATION, validate_psiv_wgsl_interface,
};

use kit_diag::SourceMap;
use kit_pack::KitPackError;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// Filename of a pack's descriptor.
pub const MOD_MANIFEST_FILE: &str = kit_pack::manifest::MANIFEST_FILE;

/// Overlay subdirectory holding sparse keyed JSON patches.
pub const MOD_PATCHES_DIR: &str = kit_pack::content::PATCHES_DIR;

/// Overlay subdirectory holding replacement assets.
pub const MOD_ASSETS_DIR: &str = kit_pack::content::ASSETS_DIR;

/// Overlay subdirectory holding mod-authored scene programs (`*.script` and `*.json`).
pub const MOD_SCENES_DIR: &str = spec::SCENES_DIR;

/// Error produced while reading, layering, diffing, or validating a mod.
///
/// Always identifies the pack, the relative file, and the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModError {
    /// Pack id (or folder path when `mod.json` did not decode).
    pub mod_id: String,
    /// Relative file path inside the pack.
    pub file: String,
    /// Actionable failure detail (with the file, line and column when known).
    pub detail: String,
}

impl ModError {
    /// Creates a structured mod error.
    #[must_use]
    pub fn new(
        mod_id: impl Into<String>,
        file: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            mod_id: mod_id.into(),
            file: file.into(),
            detail: detail.into(),
        }
    }

    /// A kit error as PSIV reports it: the pack it names (else `owner`),
    /// the file it points into, the located message, and the migration
    /// hint when it is a key of the pre-kit `mod.json`.
    #[must_use]
    pub fn from_kit(error: &KitPackError, owner: &str, sources: &SourceMap) -> Self {
        let mod_id = error
            .pack
            .as_ref()
            .map_or_else(|| owner.to_owned(), |id| id.as_str().to_owned());
        let file = error
            .at
            .as_ref()
            .and_then(|at| sources.file(at.file))
            .map_or_else(|| MOD_MANIFEST_FILE.to_owned(), |f| f.path.clone());
        let mut detail = kit_pack::Report {
            errors: vec![error.clone()],
        }
        .render(sources)
        .trim_end()
        .to_owned();
        if let Some(hint) = legacy_manifest_hint(error) {
            detail.push_str("\n  help: ");
            detail.push_str(hint);
        }
        Self {
            mod_id,
            file,
            detail,
        }
    }
}

impl ModError {
    /// A kit load report as one error: the first error's pack and file,
    /// every error rendered.
    #[must_use]
    pub fn from_report(report: &kit_pack::Report, owner: &str, sources: &SourceMap) -> Self {
        let Some(first) = report.errors.first() else {
            return Self::new(owner, "pack", "the pack did not load");
        };
        let mut error = Self::from_kit(first, owner, sources);
        if report.errors.len() > 1 {
            error.detail = report.render(sources).trim_end().to_owned();
        }
        error
    }
}

impl fmt::Display for ModError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "mod `{}` ({}): {}", self.mod_id, self.file, self.detail)
    }
}

impl std::error::Error for ModError {}

/// Scaffolds a new overlay folder with `mod.json`, `patches/`, and `assets/`.
///
/// # Errors
///
/// A directory or the descriptor could not be written.
pub fn init_mod_dir(out_dir: &Path, manifest: &serde_json::Value) -> Result<(), ModError> {
    let id = manifest
        .get("id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("mod");
    for dir in [MOD_PATCHES_DIR, MOD_ASSETS_DIR] {
        fs::create_dir_all(out_dir.join(dir))
            .map_err(|error| ModError::new(id, dir, format!("mkdir failed: {error}")))?;
    }
    let mut json = serde_json::to_string_pretty(manifest)
        .map_err(|error| ModError::new(id, MOD_MANIFEST_FILE, format!("encode failed: {error}")))?;
    json.push('\n');
    fs::write(out_dir.join(MOD_MANIFEST_FILE), json)
        .map_err(|error| ModError::new(id, MOD_MANIFEST_FILE, format!("write failed: {error}")))
}

/// Refuses an output directory that equals, contains, or lies inside `source`
/// so resetting or clearing `out_dir` can never corrupt a base pack or mod.
pub(crate) fn reject_overlapping_output(
    out_dir: &Path,
    source: &Path,
    source_label: &str,
    owner_id: &str,
) -> Result<(), ModError> {
    let out_resolved = resolve_path_for_overlap(out_dir);
    let src_resolved = resolve_path_for_overlap(source);
    if out_resolved == src_resolved
        || out_resolved.starts_with(&src_resolved)
        || src_resolved.starts_with(&out_resolved)
    {
        return Err(ModError::new(
            owner_id,
            out_dir.display().to_string(),
            format!(
                "output directory `{}` overlaps {source_label} `{}`",
                out_dir.display(),
                source.display()
            ),
        ));
    }
    Ok(())
}

fn resolve_path_for_overlap(path: &Path) -> PathBuf {
    if let Ok(canon) = path.canonicalize() {
        return canon;
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    let mut normalized = PathBuf::new();
    for component in abs.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let mut tail = Vec::new();
    let mut probe = normalized.as_path();
    loop {
        if let Ok(canon) = probe.canonicalize() {
            let mut resolved = canon;
            for segment in tail.into_iter().rev() {
                resolved.push(segment);
            }
            return resolved;
        }
        let Some(name) = probe.file_name() else {
            return normalized;
        };
        tail.push(name.to_os_string());
        let Some(parent) = probe.parent() else {
            return normalized;
        };
        probe = parent;
    }
}
