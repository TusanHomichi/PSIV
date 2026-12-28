//! Shared boot, recording and directory checks for controls that start
//! from an isolated copy of one occupied slot.

pub(super) mod observation;

use psiv_frame::{HEIGHT, WIDTH, harness::HarnessStepper};
use psiv_runtime::Runtime;
use same_file::Handle;
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

use super::{assert_idempotent_exact_readback, receipt::AdapterPolicy};
use crate::{
    isolation::{IsolatedPaths, read_regular_non_symlink_bytes, sha256_hex, write_new_file},
    session_host::{BootConfig, DisplayPath, PsivPreviewHost},
};

pub(super) fn open_host(
    paths: IsolatedPaths,
    fixture: Option<(usize, HarnessStepper)>,
) -> Result<(PsivPreviewHost, Directories), String> {
    let directories = Directories::pin(&paths)?;
    let config = BootConfig {
        pack_dir: paths.pack_dir().to_owned(),
        scratch_dir: paths.scratch_dir().to_owned(),
        start_at_title: fixture.is_none(),
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let host = match fixture {
        None => PsivPreviewHost::from_paths(&config, paths, AdapterPolicy::SoftwareVulkan)?,
        Some((slot, stepper)) => {
            PsivPreviewHost::from_seeded_fixture(&config, paths, slot, stepper)?
        }
    };
    host.adapter_receipt()
        .verify(AdapterPolicy::SoftwareVulkan)
        .map_err(|e| e.to_string())?;
    Ok((host, directories))
}

pub(super) struct Shot {
    pub(super) label: String,
    pub(super) state: Value,
    png: Vec<u8>,
    rgb_sha256: String,
}

impl Shot {
    pub(super) fn capture(
        host: &mut PsivPreviewHost,
        label: &str,
        state: Value,
    ) -> Result<Self, String> {
        let rgb = assert_idempotent_exact_readback(host, label, true)?;
        Self::from_rgb(label, state, &rgb)
    }

    pub(super) fn from_rgb(label: &str, state: Value, rgb: &[u8]) -> Result<Self, String> {
        let png = psiv_pack::png::encode_rgb(WIDTH as u32, HEIGHT as u32, rgb)
            .map_err(|e| format!("cannot encode {label}: {e}"))?;
        Ok(Self {
            label: label.to_owned(),
            state,
            png,
            rgb_sha256: sha256_hex(rgb),
        })
    }

    pub(super) fn rgb_sha256(&self) -> &str {
        &self.rgb_sha256
    }

    pub(super) fn description(&self) -> Value {
        json!({
            "label": self.label, "state": self.state,
            "rgb_sha256": self.rgb_sha256, "capture_file_sha256": sha256_hex(&self.png),
        })
    }

    fn path(&self, paths: &IsolatedPaths) -> PathBuf {
        paths.scratch_dir().join(format!("{}.png", self.label))
    }

    pub(super) fn write(
        &self,
        paths: &IsolatedPaths,
        directories: &Directories,
    ) -> Result<(), String> {
        directories.verify(paths)?;
        write_new_file(&self.path(paths), &self.png)
    }

    pub(super) fn verify(&self, paths: &IsolatedPaths) -> Result<(), String> {
        if read_regular_non_symlink_bytes(&self.path(paths), &self.label)? != self.png {
            return Err(format!("{} capture changed", self.label));
        }
        Ok(())
    }
}

pub(super) struct Directories {
    scratch: Handle,
    saves: Handle,
}

impl Directories {
    pub(super) fn pin(paths: &IsolatedPaths) -> Result<Self, String> {
        Ok(Self {
            scratch: Handle::from_path(paths.scratch_dir()).map_err(|e| e.to_string())?,
            saves: Handle::from_path(paths.save_dir()).map_err(|e| e.to_string())?,
        })
    }

    pub(super) fn verify(&self, paths: &IsolatedPaths) -> Result<(), String> {
        for (dir, original) in [
            (paths.scratch_dir(), &self.scratch),
            (paths.save_dir(), &self.saves),
        ] {
            if !fs::symlink_metadata(dir)
                .map_err(|e| e.to_string())?
                .is_dir()
                || fs::canonicalize(dir).map_err(|e| e.to_string())? != dir
                || &Handle::from_path(dir).map_err(|e| e.to_string())? != original
            {
                return Err(format!("replaced output directory {}", dir.display()));
            }
        }
        Ok(())
    }
}

pub(super) fn check_saves(paths: &IsolatedPaths, slots: &[usize]) -> Result<(), String> {
    let mut files = fs::read_dir(paths.save_dir())
        .map_err(|e| e.to_string())?
        .map(|r| r.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    for &slot in slots {
        let path = Runtime::slot_path(paths.save_dir(), slot).map_err(|e| e.to_string())?;
        let i = files
            .iter()
            .position(|p| p == &path)
            .ok_or_else(|| format!("missing isolated save slot {slot}"))?;
        files.swap_remove(i);
        let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err(format!("unexpected save entry: {}", path.display()));
        }
        #[cfg(unix)]
        if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
            return Err(format!("aliased save slot {slot}"));
        }
    }
    for &slot in slots {
        let lock = Runtime::slot_lock_path(paths.save_dir(), slot).map_err(|e| e.to_string())?;
        if let Some(i) = files.iter().position(|p| p == &lock) {
            files.swap_remove(i);
            let meta = fs::symlink_metadata(&lock).map_err(|e| e.to_string())?;
            if !meta.is_file() {
                return Err(format!("unexpected save entry: {}", lock.display()));
            }
            #[cfg(unix)]
            if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
                return Err(format!("aliased save lock {slot}"));
            }
        }
    }
    if !files.is_empty() {
        return Err("unexpected file in isolated save directory".into());
    }
    Ok(())
}
