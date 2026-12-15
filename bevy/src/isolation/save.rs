//! A read-only save input. Both tape replay and scheduled capture copy
//! the bytes they checked into a fresh private slot before booting.

use std::path::PathBuf;

use super::{PathBoundary, read_regular_non_symlink_bytes, sha256_hex};

#[derive(Clone)]
pub(crate) struct SaveInput {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    pub sha256: String,
}

impl SaveInput {
    pub fn read(path: PathBuf, label: &str) -> Result<Self, String> {
        let bytes = read_regular_non_symlink_bytes(&path, label)?;
        let sha256 = sha256_hex(&bytes);
        Ok(Self {
            path,
            bytes,
            sha256,
        })
    }

    pub fn copy_to(&self, save: &PathBoundary, slot: usize) -> Result<PathBuf, String> {
        let path = psiv_runtime::Runtime::slot_path(save.dir(), slot)
            .map_err(|error| error.to_string())?;
        let label = format!("isolated slot_{}.sram", slot + 1);
        let target = save.validate_fresh_canonical_child(&path, &label)?;
        target.write_atomic_new(&self.bytes)?;
        let readback = read_regular_non_symlink_bytes(&path, &label)?;
        if readback != self.bytes {
            return Err(format!(
                "isolated slot {} differs from verified source bytes",
                path.display()
            ));
        }
        Ok(path)
    }
}
