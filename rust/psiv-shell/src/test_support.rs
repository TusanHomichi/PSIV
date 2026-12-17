//! Shared test fixtures for `psiv-shell` and host shell crates.

use std::fs;
use std::path::{Path, PathBuf};

use psiv_data::mods::init_mod_dir;

use crate::install::Install;

pub fn runtime_pack() -> Option<PathBuf> {
    psiv_testkit::runtime_pack("manifest.json")
}

/// The `mod.json` of overlay `id`, with `extra` members (relations, a
/// description) merged in.
pub fn overlay_manifest(id: &str, extra: &serde_json::Value) -> serde_json::Value {
    let mut manifest = serde_json::json!({
        "schema_version": 1,
        "id": id,
        "name": id,
        "version": "1.0.0",
        "kind": "overlay",
    });
    if let (Some(out), Some(more)) = (manifest.as_object_mut(), extra.as_object()) {
        out.extend(more.clone());
    }
    manifest
}

/// Creates overlay `id` under `mods_dir`, then writes `files` relative to
/// its folder.
pub fn install_mod(mods_dir: &Path, id: &str, files: &[(&str, &[u8])]) -> PathBuf {
    install_mod_with(mods_dir, id, &serde_json::json!({}), files)
}

/// [`install_mod`] with `extra` `mod.json` members.
pub fn install_mod_with(
    mods_dir: &Path,
    id: &str,
    extra: &serde_json::Value,
    files: &[(&str, &[u8])],
) -> PathBuf {
    let dir = mods_dir.join(id);
    init_mod_dir(&dir, &overlay_manifest(id, extra)).unwrap();
    for (rel, bytes) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, bytes).unwrap();
    }
    dir
}

pub type ModSpec<'a> = (&'a str, &'a [(&'a str, &'a [u8])]);

/// Builds a disposable sandbox base pack under `<scratch>/runtime-pack` and
/// installs each `(id, files)` mod into `<scratch>/mods`.
pub fn sandbox_with_mods(
    name: &str,
    mods: &[ModSpec<'_>],
) -> (psiv_testkit::TempDir, Install, PathBuf, PathBuf) {
    let scratch = psiv_testkit::scratch_dir(name);
    let base = scratch.join("runtime-pack");
    psiv_pack::sandbox::build_sandbox_pack(&base).expect("sandbox pack builds");
    let install = Install::Checkout {
        root: scratch.to_path_buf(),
    };
    let mods_dir = install.mods_dir();
    for (id, files) in mods {
        install_mod(&mods_dir, id, files);
    }
    (scratch, install, base, mods_dir)
}
