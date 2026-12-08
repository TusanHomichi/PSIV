//! Starting a session: power-on, or a slot file.
//!
//! Both ask the runtime for the game the title would build (`Session::start`
//! with the pack and the battle files: `new_game` for START, `from_slot_bytes`
//! for a chapter save) and are handed a [`Session`]. From there on the run is
//! pads only — the session, not this crate, owns every runtime mutator.

use std::path::{Path, PathBuf};

use psiv_data::{BattleFiles, GameData};
use psiv_runtime::Session;
use psiv_runtime::tape::{TapeStart, fnv1a64};

/// Where a run starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartPoint {
    /// The title's START.
    NewGame,
    /// A slot file (`slot_N.sram`).
    Save(PathBuf),
}

/// A setup failure: the pack, the save or the route could not be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupError(pub String);

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SetupError {}

/// A pack loaded once, so several sessions (a probe's trials) can start from
/// clones of it instead of reading it again.
#[derive(Clone)]
pub struct Pack {
    data: GameData,
    files: BattleFiles,
}

impl Pack {
    /// Loads the pack in `pack`.
    ///
    /// # Errors
    ///
    /// [`SetupError`] when the pack or its battle files cannot be read.
    pub fn load(pack: &Path) -> Result<Pack, SetupError> {
        let data = load_data(pack)?;
        let files = BattleFiles::load(pack)
            .map_err(|e| SetupError(format!("cannot load battle files: {e}")))?;
        Ok(Pack { data, files })
    }

    /// Opens a session at `start`.
    ///
    /// # Errors
    ///
    /// [`SetupError`] when the save cannot be read or built.
    pub fn open(self, start: &StartPoint) -> Result<(Session, TapeStart), SetupError> {
        match start {
            StartPoint::NewGame => {
                let session = Session::start(self.data)
                    .with_battles(self.files)
                    .new_game()
                    .map_err(|e| SetupError(format!("new game: {e}")))?;
                Ok((session, TapeStart::NewGame))
            }
            StartPoint::Save(path) => {
                let bytes = read_save(path)?;
                let session = self.from_save_bytes(path, &bytes)?;
                Ok((
                    session,
                    TapeStart::Save {
                        hash: fnv1a64(&bytes),
                    },
                ))
            }
        }
    }

    /// A session from `bytes`, the save [`read_save`] read from `path`.
    ///
    /// # Errors
    ///
    /// [`SetupError`] when the save does not build.
    pub fn from_save_bytes(self, path: &Path, bytes: &[u8]) -> Result<Session, SetupError> {
        Session::start(self.data)
            .with_battles(self.files)
            .from_slot_bytes(bytes, slot_of(path))
            .map_err(|e| save_error(path, &e))
    }
}

/// The pack's game data, without the battle files.
///
/// # Errors
///
/// [`SetupError`] when the pack cannot be read.
pub fn load_data(pack: &Path) -> Result<GameData, SetupError> {
    GameData::load(pack)
        .map_err(|e| SetupError(format!("cannot load pack {}: {e}", pack.display())))
}

/// A session over `data` alone from the save at `path`, for a reader of the
/// field state (where the party stands, the flags it holds). Without the
/// battle files encounters never roll, so it is not a session to play.
///
/// # Errors
///
/// [`SetupError`] when the save cannot be read or built.
pub fn field_session(data: GameData, path: &Path) -> Result<Session, SetupError> {
    let bytes = read_save(path)?;
    Session::start(data)
        .from_slot_bytes(&bytes, slot_of(path))
        .map_err(|e| save_error(path, &e))
}

fn save_error(path: &Path, error: &str) -> SetupError {
    SetupError(format!("save {}: {error}", path.display()))
}

/// The bytes of the save at `path`.
///
/// # Errors
///
/// [`SetupError`] when the file cannot be read.
pub fn read_save(path: &Path) -> Result<Vec<u8>, SetupError> {
    std::fs::read(path).map_err(|e| SetupError(format!("cannot read save {}: {e}", path.display())))
}

/// Opens a session at `start` over the pack in `pack`.
///
/// # Errors
///
/// [`SetupError`] when the pack, the battle files or the save cannot be read
/// or built.
pub fn open_session(pack: &Path, start: &StartPoint) -> Result<(Session, TapeStart), SetupError> {
    Pack::load(pack)?.open(start)
}

/// The slot a file `slot_N.sram` holds (zero-based); slot 0 for any other name.
fn slot_of(path: &Path) -> usize {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("slot_"))
        .and_then(|rest| rest.strip_suffix(".sram"))
        .and_then(|n| n.parse::<usize>().ok())
        .map_or(0, |n| n.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_file_name_gives_its_slot() {
        assert_eq!(slot_of(Path::new("a/slot_1.sram")), 0);
        assert_eq!(slot_of(Path::new("slot_3.sram")), 2);
        assert_eq!(slot_of(Path::new("elsewhere.bin")), 0);
    }
}
