//! PSIV's own mod behaviour on the kit: discovery and load order against
//! the player's entries, composition and PSIV's rules over the result,
//! where saves go, export, and the published schemas. The engine's laws
//! (patch grammar, diff/apply round trips, conflict classification) are
//! the kit's own tests.

mod catalog;
mod diff;
mod guide;
mod overlay;
mod retail;
mod rules;
mod saves;
mod schemas;

use super::test_fixtures::{init_mod, write_json, write_synthetic_pack};
use super::*;
use psiv_testkit::scratch_dir;
use serde_json::json;
use std::path::{Path, PathBuf};

/// A fresh synthetic base pack and an empty mods folder, removed with
/// the guard.
fn synthetic(name: &str) -> (psiv_testkit::TempDir, PathBuf, PathBuf) {
    let scratch = scratch_dir(name);
    let base = scratch.join("pack");
    write_synthetic_pack(&base);
    let mods = scratch.join("mods");
    fs::create_dir_all(&mods).unwrap();
    (scratch, base, mods)
}

/// The kit entries `(id, enabled)` of a settings block.
fn entries(list: &[(&str, bool)]) -> ModSettings {
    ModSettings {
        root: None,
        entries: list
            .iter()
            .map(|&(id, enabled)| kit_pack::ModEntry {
                id: kit_pack::PackId::new(id).unwrap(),
                enabled,
            })
            .collect(),
    }
}

/// Exactly `ids` enabled, in that order.
fn all_on(ids: &[&str]) -> ModSettings {
    entries(&ids.iter().map(|id| (*id, true)).collect::<Vec<_>>())
}

fn ids(list: &[kit_pack::PackId]) -> Vec<&str> {
    list.iter().map(kit_pack::PackId::as_str).collect()
}

/// Loads `base` with the packs `mods` holds under `settings`, as the game
/// does at boot.
fn boot(
    base: &Path,
    mods: &Path,
    settings: &ModSettings,
) -> Result<(PackOverlay, ValidatedPack), ModError> {
    let catalog = ModCatalog::scan(base, &Selection::Folder(mods.to_path_buf()))?;
    let plan = catalog.plan(settings);
    let (packs, sources) = catalog.activate(&plan)?;
    PackOverlay::load_validated(packs, sources)
}

use crate::settings::ModSettings;

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if src.is_dir() {
            copy_tree(&src, &dst);
        } else {
            fs::copy(&src, &dst).unwrap();
        }
    }
}

fn read_json(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

/// The descriptor `psiv-pack mod diff` is given for an export.
fn export_manifest() -> PsivManifest {
    super::ext::parse_manifest(&super::test_fixtures::overlay_json("export", &json!({}))).unwrap()
}
