//! Original MIT-licensed zero-ROM starter pack generator (`psiv-pack sandbox`).
//!
//! Emits a complete, valid v4 runtime pack using only procedural pixel art,
//! bitmap fonts, and original text — zero cartridge bytes, ROM tables, or
//! copyrighted assets — so PSIV can be built, tested, and played out of the box.

use std::fs;
use std::path::Path;

use crate::PackError;

mod art;
mod battle_tables;
mod tables;

/// Generate or overwrite a complete MIT zero-ROM starter pack under `out_dir`.
pub fn build_sandbox_pack(out_dir: &Path) -> Result<(), PackError> {
    let images = art::generate_all_art()?;
    let json_files = tables::generate_all_tables(&images.digests);

    if out_dir.exists() {
        fs::remove_dir_all(out_dir).map_err(|e| {
            PackError(format!(
                "could not clear sandbox dir {}: {e}",
                out_dir.display()
            ))
        })?;
    }

    for (rel, bytes) in images.files.into_iter().chain(json_files) {
        let dest = out_dir.join(&rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                PackError(format!("could not create dir {}: {e}", parent.display()))
            })?;
        }
        fs::write(&dest, &bytes)
            .map_err(|e| PackError(format!("could not write {}: {e}", dest.display())))?;
    }

    Ok(())
}
