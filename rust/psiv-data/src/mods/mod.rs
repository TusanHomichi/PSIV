//! PSIV's mod format over the game-independent [`kit_pack`] engine (#118).
//!
//! A mod folder carries only the modder's edits and original assets, never
//! base pack files:
//!
//! - `mod.json`: [`ModManifest`] (id, name, version, pack format, load order, enabled).
//! - `patches/<pack-rel-path>.json`: sparse ID-keyed JSON patches merged over
//!   base pack JSON tables.
//! - `assets/<pack-rel-path>`: replacement files (images, audio, etc.) layered
//!   over the base pack at the same relative path.
//! - `scenes/`: PSIV scene programs.
//!
//! This module supplies what the engine needs from PSIV: the table spec
//! ([`tables`]), the hooks ([`hooks`]) and the manifest's version windows and
//! extra fields; [`mod_engine`] pairs them. [`PackOverlay`] layers active mods
//! over `base_pack` in memory, then validates the result with
//! [`crate::GameData::load_overlay`] and [`crate::BattleFiles::load_overlay`].
//! Any failure returns a [`ModError`] naming the offending mod, file, and place.

mod additive_maps;
mod compat;
mod dialogue_patch;
#[cfg(test)]
mod guide_tests;
mod hooks;
mod map_art;
mod overlay;
#[cfg(test)]
mod overlay_tests;
mod overlay_validate;
mod schema_check;
mod schema_gen;
#[cfg(test)]
mod schema_tests;
mod tables;
#[cfg(test)]
pub(crate) mod test_fixtures;
#[cfg(test)]
pub(crate) mod test_prelude;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_additive;
#[cfg(test)]
mod tests_delete;
#[cfg(test)]
mod tests_hardening;
#[cfg(test)]
mod tests_shareability;
#[cfg(test)]
mod tests_story_tables;
#[cfg(test)]
mod tests_strict;

pub use compat::{
    MAX_SUPPORTED_MOD_FORMAT_VERSION, MAX_SUPPORTED_PACK_FORMAT_VERSION,
    MIN_SUPPORTED_MOD_FORMAT_VERSION, MIN_SUPPORTED_PACK_FORMAT_VERSION, MOD_FORMAT_COMPATIBILITY,
    MOD_FORMAT_VERSION, PACK_FORMAT_COMPATIBILITY, PRODUCT,
};
pub use overlay::{PackOverlay, ValidatedPack};
pub use schema_gen::{
    MOD_PROFILE_SCHEMA_FILE, MOD_SCHEMA_FILE, SCENE_SCHEMA_FILE, check_mod_schemas,
    generate_mod_schemas, write_mod_schemas,
};

use kit_pack::{ManifestFormat, ModEngine, Product, VersionCompatibilityPolicy};

/// Error type of every mod operation (re-exported from [`kit_pack`] for
/// `psiv-data`'s own modules).
pub(crate) use kit_pack::ModError;

/// A validated PSIV mod directory discovered on disk.
pub type DiscoveredMod = kit_pack::DiscoveredMod<ModManifest>;

/// One PSIV mod folder as inspected by the mod manager.
pub type ModInventoryEntry = kit_pack::ModInventoryEntry<ModManifest>;

/// Subdirectory holding mod-authored scene programs (`*.script` and `*.json`).
pub const MOD_SCENES_DIR: &str = "scenes";

kit_pack::mod_manifest! {
    /// Metadata stored in `<mod-dir>/mod.json`.
    pub struct ModManifest {
        /// Optional starting map ID override when starting a new game with this mod active.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub entry_map: Option<u16>,
        /// Optional starting entrance/spawn index paired with `entry_map`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub entry_spawn: Option<u16>,
    }
}

impl ManifestFormat for ModManifest {
    const MOD_FORMAT_COMPATIBILITY: VersionCompatibilityPolicy = MOD_FORMAT_COMPATIBILITY;
    const PACK_FORMAT_COMPATIBILITY: VersionCompatibilityPolicy = PACK_FORMAT_COMPATIBILITY;
    const PRODUCT: Product = PRODUCT;
    const EXTRA_MOD_DIRS: &'static [&'static str] = &[MOD_SCENES_DIR];

    fn validate_extensions(&self) -> Result<(), String> {
        if self.entry_spawn.is_some() && self.entry_map.is_none() {
            return Err("`entry_spawn` requires `entry_map` to be set".to_owned());
        }
        Ok(())
    }

    fn inherit_extensions(&mut self, existing: &Self) {
        if self.entry_map.is_none() {
            self.entry_map = existing.entry_map;
            if self.entry_spawn.is_none() {
                self.entry_spawn = existing.entry_spawn;
            }
        } else if self.entry_map == existing.entry_map && self.entry_spawn.is_none() {
            self.entry_spawn = existing.entry_spawn;
        }
    }
}

/// The mod engine over PSIV's pack spec and hooks.
#[must_use]
pub fn mod_engine() -> ModEngine<'static> {
    ModEngine::new(&tables::PACK_SPEC, &hooks::PsivHooks)
}
