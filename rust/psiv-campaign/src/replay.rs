//! Replaying a tape: the same session, the same pads, and the digest they end
//! on.
//!
//! A replay uses the [`Driver`] a run does, so a fault that would have halted
//! the run halts the replay at the same frame. A SAVE request in the tape is
//! answered `Ok` without touching the disk: the original run wrote the file,
//! and the answer is all the game sees.

use std::path::Path;

use psiv_runtime::Pad;
use psiv_runtime::tape::{Tape, TapeStart, fnv1a64};

use crate::digest::Digest;
use crate::driver::Driver;
use crate::start::{Pack, SetupError, StartPoint, read_save};

/// What a replay ended on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayResult {
    /// Frames played.
    pub frames: u64,
    /// The final-state digest.
    pub digest: Digest,
    /// Frames the driver would have halted a run on, with the reason: a run
    /// that halted ends its tape on the frame that faulted, and replaying it
    /// reproduces that frame.
    pub faults: Vec<(usize, String)>,
    /// Retail's `Game_Cleared_Flag` (`$200035`), as the loaded save or the
    /// replayed scene left it.
    pub game_cleared: bool,
}

/// Replays `tape` over the pack in `pack`.
///
/// `from_save` is the slot file a tape that starts from a save began on; its
/// hash must match the tape's.
///
/// # Errors
///
/// [`SetupError`] when the pack or save cannot be opened, or the save is not the
/// one the tape names.
pub fn replay(
    pack: &Path,
    tape: &Tape,
    from_save: Option<&Path>,
) -> Result<ReplayResult, SetupError> {
    replay_observing(pack, tape, from_save, |_, _| {})
}

/// [`replay`], handing `observe` the session after every frame with the count
/// of frames played so far (1 after the first pad). It only reads: the
/// replay plays the same frames either way.
///
/// # Errors
///
/// As [`replay`].
pub fn replay_observing(
    pack: &Path,
    tape: &Tape,
    from_save: Option<&Path>,
    mut observe: impl FnMut(usize, &psiv_runtime::Session),
) -> Result<ReplayResult, SetupError> {
    let save = match (&tape.start, from_save) {
        (TapeStart::NewGame, None) => None,
        (TapeStart::NewGame, Some(_)) => {
            return Err(SetupError(
                "the tape starts at power-on; --from-save does not apply".into(),
            ));
        }
        (TapeStart::Save { .. }, None) => {
            return Err(SetupError(
                "the tape starts from a save; pass it with --from-save".into(),
            ));
        }
        (TapeStart::Save { hash }, Some(path)) => {
            let bytes = read_save(path)?;
            let found = fnv1a64(&bytes);
            if found != *hash {
                return Err(SetupError(format!(
                    "{} is not the save the tape starts from (hash {found:016x}, tape wants {hash:016x})",
                    path.display(),
                )));
            }
            Some((path, bytes))
        }
    };
    let pack = Pack::load(pack)?;
    let session = match save {
        None => pack.open(&StartPoint::NewGame)?.0,
        Some((path, bytes)) => pack.from_save_bytes(path, &bytes)?,
    };
    let mut driver = Driver::new(session, None).without_events();
    let mut faults = Vec::new();
    for (frame, byte) in tape.pads.iter().enumerate() {
        if let Err(halt) = driver.tick(Pad::from_bits(*byte)) {
            faults.push((frame, halt.to_string()));
        }
        observe(frame + 1, driver.session());
    }
    Ok(ReplayResult {
        frames: driver.frames(),
        digest: Digest::of(driver.runtime(), driver.frames()),
        faults,
        game_cleared: driver.runtime().game_cleared(),
    })
}
