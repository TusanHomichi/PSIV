//! Replay tape input reading and validation against optional source saves.

use std::path::Path;

use psiv_runtime::tape::{Tape, TapeError, TapeStart};

/// Pin the length and start to the exact bytes hashed for the receipt.
/// Only the decoded metadata is needed after preflight.
pub(crate) struct ReplayInput {
    pub tape_sha256: String,
    pub source_sha256: Option<String>,
    pub(crate) frames: u64,
    pub(crate) start: TapeStart,
    pub(crate) source_bytes: Option<usize>,
}

impl ReplayInput {
    pub(crate) fn read_with_runs(
        tape: &Path,
        source: Option<&Path>,
        scan: crate::scan::Scan<'_>,
        mut observe: impl FnMut(u8, usize),
    ) -> Result<Self, String> {
        let bytes = scan
            .read_input(tape, "tape")
            .map_err(|error| error.to_string())?;
        let text = std::str::from_utf8(&bytes).map_err(|error| format!("invalid tape: {error}"))?;
        let decoded = Tape::visit_runs(text, |pad, count| {
            scan.check().map_err(TapeError)?;
            observe(pad, count);
            Ok(())
        })
        .map_err(|error| error.to_string())?;
        let saved = source
            .map(|file| scan.read_input(file, "save"))
            .transpose()
            .map_err(|error| error.to_string())?;
        match (&decoded.start, saved.as_deref()) {
            (TapeStart::NewGame, None) => {}
            (TapeStart::Save { hash }, Some(slot)) if *hash == scan.save_hash(slot)? => {}
            (TapeStart::Save { .. }, Some(_)) => {
                return Err("tape and source save hash disagree".into());
            }
            _ => return Err("tape start and --from-save disagree".into()),
        }
        Ok(Self {
            tape_sha256: scan.sha256_bytes(&bytes)?,
            source_sha256: saved
                .as_deref()
                .map(|bytes| scan.sha256_bytes(bytes))
                .transpose()?,
            frames: decoded.frames as u64,
            start: decoded.start,
            source_bytes: saved.as_ref().map(Vec::len),
        })
    }
}
