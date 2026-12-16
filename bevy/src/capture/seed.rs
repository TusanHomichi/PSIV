//! Optional read-only save input for a scheduled capture. The caller still
//! supplies an empty private save directory. A receipt can claim the source
//! only when the session actually booted the verified copy of that slot.

use std::{fmt, path::Path, sync::Arc};

use psiv_data::capture::CaptureSave;
use psiv_frame::harness::{BootSource, DebugVar, LaunchSelectors};
use same_file::Handle;

use crate::isolation::{PathBoundary, SaveInput, paths_overlap, read_regular_non_symlink_bytes};

pub(super) const SOURCE_ENV: &str = "PSIV_CAPTURE_SOURCE_SAVE";
const DIRECTORY: &str = "PSIV_SAVE_DIR";

#[derive(Clone)]
pub(super) struct CaptureSeed {
    input: SaveInput,
    slot: usize,
    saves: PathBoundary,
    original_dir: Arc<Handle>,
    original_file: Arc<Handle>,
}

impl fmt::Debug for CaptureSeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaptureSeed")
            .field("slot", &self.slot)
            .field("sha256", &self.input.sha256)
            .finish_non_exhaustive()
    }
}

fn identity(path: &Path) -> Result<Handle, String> {
    Handle::from_path(path).map_err(|e| format!("cannot identify {}: {e}", path.display()))
}

impl CaptureSeed {
    pub fn prepare(
        selectors: &LaunchSelectors,
        source: Option<&Path>,
        boundary: &PathBoundary,
        save_dir: &Path,
    ) -> Result<Option<Self>, String> {
        let slot = selectors.requested_save_slot().slot();
        let (source, slot) = match (source, slot) {
            (None, None) => return Ok(None),
            (Some(source), Some(slot)) => (source, slot),
            _ => {
                return Err(format!(
                    "{SOURCE_ENV} and PSIV_LOAD_SLOT must be supplied together"
                ));
            }
        };
        if selectors.camp_fixture().is_some() || selectors.present(DebugVar::EncounterEntry) {
            return Err(format!("{SOURCE_ENV} conflicts with a startup fixture"));
        }
        let normalized: std::path::PathBuf = source.components().collect();
        if !source.is_absolute() || normalized.as_os_str() != source.as_os_str() {
            return Err(format!(
                "{SOURCE_ENV} must name an absolute, normalized path"
            ));
        }
        let path = boundary.validate_existing_regular_file(source, SOURCE_ENV)?;
        if paths_overlap(&path, boundary.dir()) {
            return Err(format!(
                "{SOURCE_ENV} must be outside the receipt directory"
            ));
        }
        let saves = PathBoundary::open_private_empty_dir(
            boundary.pack().clone(),
            save_dir,
            DIRECTORY,
            "PSIV_RUNTIME_PACK",
        )?;
        let original_file = Arc::new(identity(&path)?);
        if std::fs::metadata(&path)
            .map_err(|e| format!("cannot inspect {SOURCE_ENV}: {e}"))?
            .len()
            != psiv_core::RETAIL_SLOT_FILE_BYTES as u64
        {
            return Err(format!("{SOURCE_ENV} has the wrong save length"));
        }
        let input = SaveInput::read(path, SOURCE_ENV)?;
        psiv_core::RetailSlot::from_bytes(&input.bytes, slot)
            .and_then(|save| save.decode())
            .map_err(|e| format!("invalid {SOURCE_ENV} for slot {}: {e}", slot + 1))?;
        Ok(Some(Self {
            input,
            slot,
            saves,
            original_file,
            original_dir: Arc::new(identity(save_dir)?),
        }))
    }

    pub fn verify_tape_start(&self, start: &psiv_runtime::tape::TapeStart) -> Result<(), String> {
        crate::tape::verify_save_start(start, &self.input).map_err(|e| e.to_string())
    }

    fn verify_source(&self) -> Result<(), String> {
        self.saves.verify_private_dir(DIRECTORY)?;
        if identity(self.saves.dir())? != *self.original_dir {
            return Err(format!("{DIRECTORY} was replaced"));
        }
        let current = self
            .saves
            .validate_existing_regular_file(&self.input.path, SOURCE_ENV)?;
        if current != self.input.path
            || identity(&current)? != *self.original_file
            || read_regular_non_symlink_bytes(&current, SOURCE_ENV)? != self.input.bytes
        {
            return Err(format!("{SOURCE_ENV} changed during capture"));
        }
        Ok(())
    }

    pub fn stage(&self, save_dir: &Path) -> Result<(), String> {
        if self.saves.dir() != save_dir {
            return Err(format!("{DIRECTORY} no longer matches the capture plan"));
        }
        self.verify_source()?;
        self.saves.verify_private_empty_dir(DIRECTORY)?;
        self.input.copy_to(&self.saves, self.slot)?;
        Ok(())
    }

    pub fn verify_boot(&self, source: BootSource) -> Result<(), String> {
        if source != BootSource::LoadedSlot(self.slot) {
            return Err(format!("{SOURCE_ENV} bypassed by a startup fixture"));
        }
        self.verify_untouched()
    }

    pub fn verify_untouched(&self) -> Result<(), String> {
        self.verify_source()?;
        let path = psiv_runtime::Runtime::slot_path(self.saves.dir(), self.slot)
            .map_err(|error| error.to_string())?;
        if read_regular_non_symlink_bytes(&path, "isolated capture slot")? != self.input.bytes {
            return Err("isolated capture slot changed".to_owned());
        }
        Ok(())
    }

    pub fn receipt(&self) -> CaptureSave {
        CaptureSave {
            slot: self.slot + 1,
            sha256: self.input.sha256.clone(),
        }
    }
}
