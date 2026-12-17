//! Shared pack asset-resolution helper for the Godot shell (#791).
//!
//! Godot loads image resources through [`PackAssets`], a cheap handle to the
//! active [`PackOverlay`]. The shared presenters read the same overlay directly,
//! including patched in-memory JSON and the last matching mod asset.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use godot::classes::Image;
use godot::prelude::*;
use psiv_data::PackOverlay;

/// Cheaply cloneable handle to the active [`PackOverlay`].
#[derive(Clone, Debug)]
pub(crate) struct PackAssets {
    overlay: Arc<PackOverlay>,
}

impl Default for PackAssets {
    fn default() -> Self {
        Self::base_dir(PathBuf::new())
    }
}

impl PackAssets {
    /// Wraps an already-built [`PackOverlay`].
    pub(crate) fn new(overlay: PackOverlay) -> Self {
        Self {
            overlay: Arc::new(overlay),
        }
    }

    /// Constructs an unmodified view backed directly by `base_pack`.
    pub(crate) fn base_dir(base_pack: impl Into<PathBuf>) -> Self {
        Self::new(PackOverlay::base(base_pack))
    }

    /// The underlying [`PackOverlay`] for `psiv-data` loaders.
    pub(crate) fn overlay(&self) -> &PackOverlay {
        &self.overlay
    }

    /// The unmodified base pack directory.
    pub(crate) fn base_pack(&self) -> &Path {
        self.overlay.base_pack()
    }

    /// Display path for diagnostic messages.
    pub(crate) fn display_root(&self) -> String {
        self.base_pack().to_string_lossy().into_owned()
    }

    /// Resolves a pack-relative disk asset path (checking active mods'
    /// `assets/` in reverse load order before falling back to `base_pack`).
    ///
    /// Returns `None` for unsafe paths or in-memory patched JSON files.
    pub(crate) fn resolve_path(&self, rel_path: &str) -> Option<PathBuf> {
        self.overlay.resolve_asset(rel_path)
    }

    /// Loads a pack-relative image through Godot's `Image::load_from_file`,
    /// resolving active mods' `assets/` before falling back to `base_pack`.
    pub(crate) fn load_image(&self, rel_path: &str) -> Option<Gd<Image>> {
        let path = self.resolve_path(rel_path)?;
        Image::load_from_file(&GString::from(path.to_string_lossy().as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn pack_assets_resolves_base_and_rejects_traversal() {
        let scratch = psiv_testkit::scratch_dir("godot-pack-assets-base");
        let base = scratch.join("runtime-pack");
        fs::create_dir_all(base.join("maps")).unwrap();
        fs::write(base.join("maps/test.png"), b"base-png").unwrap();

        let assets = PackAssets::base_dir(&base);
        assert_eq!(
            assets.resolve_path("maps/test.png"),
            Some(base.join("maps/test.png"))
        );
        assert_eq!(
            assets.overlay().read_asset_bytes("maps/test.png").unwrap(),
            b"base-png"
        );
        let parent_escape = ["..", "outside.png"].join("/");
        assert_eq!(assets.resolve_path(&parent_escape), None);
        assert!(assets.overlay().read_asset_bytes(&parent_escape).is_err());
    }

    #[test]
    fn an_incomplete_base_pack_defers_to_setup_and_never_stages_mods() {
        let scratch = psiv_testkit::scratch_dir("godot-pack-assets-layered");
        let base = scratch.join("runtime-pack");
        let mods_dir = scratch.join("mods");
        fs::create_dir_all(base.join("maps")).unwrap();
        fs::write(base.join("manifest.json"), "{}\n").unwrap();
        fs::write(base.join("maps/a.png"), b"base-a").unwrap();
        fs::write(base.join("maps/b.png"), b"base-b").unwrap();

        psiv_shell::test_support::install_mod(&mods_dir, "one", &[("assets/maps/a.png", b"one-a")]);
        psiv_shell::test_support::install_mod(&mods_dir, "two", &[("assets/maps/a.png", b"two-a")]);

        // A base without full tables (or its `mod.json`) is the pack's
        // problem, not the mods': it comes back unmodified, for
        // `Field::ready` to send to setup, and nothing is staged on disk.
        let install = psiv_shell::install::Install::Checkout {
            root: scratch.to_path_buf(),
        };
        let source = psiv_shell::install::ModSourceMode::Directory {
            mods_dir: mods_dir.clone(),
        };
        let folder = psiv_shell::mod_boot::folder_catalog(&install, &base);
        let boot =
            psiv_shell::mod_boot::boot(source, folder, &base, &psiv_data::ModSettings::default())
                .expect("an incomplete base pack defers to setup instead of failing the mods");
        assert!(boot.validated.is_none());
        assert!(boot.overlay.active_packs().is_empty());
        assert!(
            !mods_dir.join("_active_pack").exists(),
            "mods/_active_pack must never be created"
        );
    }
}
