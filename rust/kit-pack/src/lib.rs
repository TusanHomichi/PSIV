//! A game-independent mod engine: shareable mod folders layered over a base
//! pack the game builds from its own data.
//!
//! A mod folder carries only the modder's edits and original assets, never
//! base pack files:
//!
//! - `mod.json`: the game's manifest type, declared with [`mod_manifest!`]
//!   (id, name, version, format versions, load order, enabled, dependencies,
//!   total conversion, plus the game's own fields).
//! - `patches/<pack-rel-path>.json`: sparse ID-keyed JSON patches merged over
//!   base pack JSON tables.
//! - `assets/<pack-rel-path>`: replacement files layered over the base pack at
//!   the same relative path.
//!
//! The engine knows nothing about any one game. A game supplies:
//!
//! - a [`PackSpec`]: its keyed tables, cell grids, free-form maps, derived
//!   counts and pack manifest path;
//! - a [`PackHooks`] implementation: typed table checks, authoring shorthands,
//!   new-file registration and schema additions;
//! - a manifest type ([`mod_manifest!`] plus [`ManifestFormat`]): its version
//!   windows, product names and extra `mod.json` fields.
//!
//! [`ModEngine`] pairs the spec and hooks; every patch, diff, overlay and
//! schema operation takes one. The engine reads no global state.

mod compat;
mod counts;
mod diff;
mod engine;
mod error;
mod fs_util;
mod grid;
mod hooks;
mod inventory;
mod keyed;
mod layout;
#[doc(hidden)]
pub mod manifest;
mod overlay;
mod overlay_tc;
mod patch;
mod profile;
pub mod schema;
mod spec;
mod tracked;

#[cfg(test)]
mod tests;

pub use compat::{
    Product, VersionCompatibilityPolicy, VersionKind, VersionMismatchKind,
    check_version_compatibility,
};
pub use diff::{
    DiffOptions, DiffSummary, ShareabilityNotice, audit_mod_shareability, diff_packs,
    diff_packs_with_options,
};
pub use engine::{ModEngine, RecordKey, RecordLedger};
pub use error::ModError;
pub use fs_util::{atomic_write_json, read_dir_entries, walk_files_rel};
pub use hooks::{
    AddedRecord, IgnoredFields, NewFile, NewFileLayer, NoHooks, PackHooks, ShorthandSite,
};
pub use inventory::{
    LoadOrderOverrides, ModAdvisory, ModAdvisoryKind, ModInventoryEntry, auto_sort_mod_order,
    discover_enabled_mods_with_overrides, find_mod_dir_by_id, find_mod_dir_by_id_with_overrides,
    inspect_mods_dir, preview_mod_advisories, set_mod_enabled, validate_mod_dependencies,
};
pub use keyed::{ADD_RECORDS_KEY, DELETE_RECORDS_KEY};
pub use layout::{
    DiscoveredMod, MOD_ASSETS_DIR, MOD_MANIFEST_FILE, MOD_PATCHES_DIR, TC_PACK_DIR,
    collect_mod_files, collect_pack_files, discover_mods, init_mod_dir, load_mod,
    normalize_pack_rel_path, normalize_rel, reject_overlapping_output,
};
pub use manifest::{
    Manifest, ManifestFormat, WINDOWS_RESERVED_NAMES, is_valid_mod_id, is_windows_reserved_name,
    validate_manifest,
};
pub use overlay::{Overlay, OverlayBuilder};
pub use patch::format_path;
pub use profile::{
    MOD_PROFILE_FILE, MOD_PROFILE_FORMAT_VERSION, ModProfile, ModProfileDiff, ModProfileEntry,
    mod_save_profile_slug,
};
pub use spec::{
    CellGridSpec, CellValueKind, CountRule, DerivedCountSpec, DynamicMapSpec, FilePattern,
    KeyedArraySpec, PackSpec,
};
pub use tracked::ignored_paths;
