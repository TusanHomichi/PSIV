//! Bind the mounted pack and original source bytes before creating saves.
//! Both the library and the command use the same copy and readback checks.

use std::collections::BTreeMap;
use std::path::PathBuf;

use same_file::Handle;

use psiv_runtime::tape::{TapeStart, fnv1a64};

use super::{SourceSaveProof, TapeHostConfig, TapeHostError, TapeIsolation};
use crate::isolation::{
    MountedPack, PathBoundary, paths_overlap, read_regular_non_symlink_bytes, sha256_hex,
};

pub(super) struct SaveInput {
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
}

/// A seed can only be staged after checking the exact tape start against
/// the bytes that will be copied into slot 1.
struct Seed<'a> {
    input: &'a SaveInput,
    hash: u64,
}

impl<'a> Seed<'a> {
    fn verify(
        start: &TapeStart,
        source: Option<&'a SaveInput>,
    ) -> Result<Option<Self>, TapeHostError> {
        match (start, source) {
            (TapeStart::NewGame, None) => Ok(None),
            (TapeStart::NewGame, Some(input)) => Err(TapeHostError::BadStart(format!(
                "new-game tape must not supply a source save: {}",
                input.path.display()
            ))),
            (TapeStart::Save { .. }, None) => Err(TapeHostError::BadStart(
                "save-start tape requires a source save path".to_owned(),
            )),
            (TapeStart::Save { hash }, Some(input)) => {
                let actual = fnv1a64(&input.bytes);
                if actual != *hash {
                    return Err(TapeHostError::SourceSaveHashMismatch {
                        expected: *hash,
                        actual,
                    });
                }
                Ok(Some(Self {
                    input,
                    hash: actual,
                }))
            }
        }
    }

    fn copy(self, save: &PathBoundary) -> Result<SourceSaveProof, String> {
        let path = save.child_path("slot_1.sram")?;
        let target = save.validate_fresh_canonical_child(&path, "isolated slot_1.sram")?;
        target.write_atomic_new(&self.input.bytes)?;
        let readback = read_regular_non_symlink_bytes(&path, "isolated slot_1.sram")?;
        if readback != self.input.bytes {
            return Err(format!(
                "isolated slot {} differs from verified source bytes",
                path.display()
            ));
        }
        Ok(SourceSaveProof {
            source_path: self.input.path.clone(),
            copied_path: path,
            fnv1a64: self.hash,
            sha256: self.input.sha256.clone(),
            bytes_len: readback.len(),
            verified_before_copy: true,
        })
    }
}

pub(super) struct PreparedIsolation {
    pub save: PathBoundary,
    // Pin the original directory through the last callback. An open handle
    // also prevents reuse of its inode after a replacement.
    save_handle: Handle,
    pub source_save: Option<SourceSaveProof>,
}

impl PreparedIsolation {
    pub fn from_config(config: &TapeHostConfig) -> Result<Self, TapeHostError> {
        let pack = MountedPack::open(&config.pack_dir, "pack directory")
            .map_err(TapeHostError::Isolation)?;
        let source = config
            .source_save
            .as_deref()
            .map(|path| {
                let path =
                    pack.validate_existing_regular_file(path, "tape source save", "mounted pack")?;
                SaveInput::read(path, "tape source save")
            })
            .transpose()
            .map_err(TapeHostError::Isolation)?;
        let seed = Seed::verify(&config.tape.start, source.as_ref())?;
        let dir = match &config.isolation {
            TapeIsolation::FreshScratch(dir) => {
                let root = PathBoundary::create_fresh_dir(
                    pack.clone(),
                    dir,
                    "scratch directory",
                    "mounted pack",
                )
                .map_err(TapeHostError::Isolation)?;
                root.create_private_child_dir("saves")
                    .map_err(TapeHostError::Isolation)?
            }
            TapeIsolation::ExistingEmptySaveDir(dir) => dir.clone(),
        };
        let save =
            PathBoundary::open_private_empty_dir(pack, &dir, "save directory", "mounted pack")
                .map_err(TapeHostError::Isolation)?;
        Self::stage(save, seed)
    }

    pub fn for_request(
        save: &PathBoundary,
        start: &TapeStart,
        source: Option<&SaveInput>,
    ) -> Result<Self, TapeHostError> {
        let seed = Seed::verify(start, source)?;
        Self::stage(save.clone(), seed)
    }

    fn stage(save: PathBoundary, seed: Option<Seed<'_>>) -> Result<Self, TapeHostError> {
        if let Some(seed) = &seed
            && paths_overlap(&seed.input.path, save.dir())
        {
            return Err(TapeHostError::Isolation(
                "source save overlaps isolated save directory".to_owned(),
            ));
        }
        let save_handle = Handle::from_path(save.dir())
            .map_err(|e| TapeHostError::Isolation(format!("cannot open save directory: {e}")))?;
        let source_save = seed
            .map(|seed| seed.copy(&save))
            .transpose()
            .map_err(TapeHostError::SourceSaveCopy)?;
        let prepared = Self {
            save,
            save_handle,
            source_save,
        };
        prepared.save_files()?;
        Ok(prepared)
    }

    // Hold each file open across the callback to detect a substituted link
    // even if its contents are identical. A callback may inspect a save but
    // only the runtime can change slots during a replay.
    fn save_files(&self) -> Result<BTreeMap<PathBuf, (Handle, String)>, TapeHostError> {
        self.save
            .verify_private_dir("save directory")
            .map_err(TapeHostError::Isolation)?;
        let inspect_error =
            |e| TapeHostError::Isolation(format!("cannot inspect replay saves: {e}"));
        if Handle::from_path(self.save.dir()).map_err(inspect_error)? != self.save_handle {
            return Err(TapeHostError::Isolation(
                "save directory was replaced".to_owned(),
            ));
        }
        let mut files = BTreeMap::new();
        for item in std::fs::read_dir(self.save.dir()).map_err(inspect_error)? {
            let item = item.map_err(inspect_error)?;
            let path = item.path();
            let slot = (0..psiv_core::RETAIL_SLOT_COUNT).any(|slot| {
                psiv_runtime::Runtime::slot_path(self.save.dir(), slot).is_ok_and(|p| p == path)
            });
            if !slot || !item.file_type().map_err(inspect_error)?.is_file() {
                return Err(TapeHostError::Isolation(format!(
                    "unexpected save entry: {}",
                    path.display()
                )));
            }
            let handle = Handle::from_path(&path).map_err(inspect_error)?;
            let bytes = read_regular_non_symlink_bytes(&path, "replay save")
                .map_err(TapeHostError::Isolation)?;
            files.insert(path, (handle, sha256_hex(&bytes)));
        }
        Ok(files)
    }

    pub fn inspect_saves(
        &self,
        callback: impl FnOnce() -> Result<(), TapeHostError>,
    ) -> Result<(), TapeHostError> {
        let before = self.save_files()?;
        let result = callback();
        if self.save_files()? != before {
            return Err(TapeHostError::Isolation(
                "save files changed during the callback".to_owned(),
            ));
        }
        result
    }

    pub fn verify_all_untouched(&self) -> Result<(), TapeHostError> {
        self.save_files()?;
        self.save
            .pack()
            .verify_untouched()
            .map_err(TapeHostError::Isolation)?;
        if let Some(source) = &self.source_save {
            let bytes = read_regular_non_symlink_bytes(&source.source_path, "tape source save")
                .map_err(TapeHostError::Isolation)?;
            if sha256_hex(&bytes) != source.sha256 {
                return Err(TapeHostError::Isolation(format!(
                    "tape source save {} changed during replay",
                    source.source_path.display()
                )));
            }
        }
        Ok(())
    }
}
