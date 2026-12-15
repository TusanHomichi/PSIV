//! Observation and evidence primitives for native tape verification (`#887`).
//!
//! This module checks file and pack identity, extension mappings, host
//! power, checkpoints and observations before publishing a replay verdict.
//!
//! Process execution (`godot`, `xvfb-run`, heavy-lock admission, signals,
//! timeouts) lives outside this module.

mod artifacts;
mod checkpoints;
mod directory;
mod host_power;
mod identity;
pub(crate) mod presentations;
mod proc_maps;
mod reports;
mod source;

use std::fmt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::certification::provenance::utc_stamp;
use crate::run_root::RunRootError;

pub(crate) use artifacts::{ReplayInput, report_errors, sampling_complete};
pub(crate) use checkpoints::ReplayCheckpoints;
pub use checkpoints::{
    CheckpointSpec, ObservationRequest, checkpoint_save_hashes, checkpoint_save_hashes_for,
    checkpoints_passed, load_checkpoints, load_observation_requests, observations_passed,
};
pub(crate) use directory::Directory;
pub use host_power::{HostPower, PowerSupply, host_power, host_power_at};
pub use identity::{
    CodeIdentity, CodePaths, FileIdentity, IdentitySnapshot, PackFingerprint,
    collect_file_identities, file_identity, identities_stable, optional_sha256_file,
    pack_fingerprint, pack_manifest_sha256, sha256_file,
};
pub use proc_maps::{
    MappedExtension, mapped_extension, mapped_extension_at, mapped_extension_in_process_tree,
    mapped_extension_in_process_tree_at, mapped_library_matches_preflight,
    parse_mapped_extension_from_maps,
};
pub use reports::{
    TapeReceipt, ordinary_save_acknowledged, read_json_report, round_elapsed_s, write_receipt,
};
pub(crate) use source::source_identity_for_run;
pub use source::{
    DirtyStatusEntry, SourceEntryIdentity, SourceEntryKind, SourceIdentity, parse_porcelain_z,
    repo_files, source_entry_identity, source_identity,
};

/// Failure collecting, validating, or serializing native tape evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceError(pub String);

impl EvidenceError {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for EvidenceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for EvidenceError {}

impl From<RunRootError> for EvidenceError {
    fn from(error: RunRootError) -> Self {
        Self(error.0)
    }
}

impl From<EvidenceError> for String {
    fn from(error: EvidenceError) -> Self {
        error.0
    }
}

/// Format `when` as ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SS.ffffff+00:00`), matching
/// Python's `datetime.now(timezone.utc).isoformat()`.
///
/// Reuses [`crate::certification::provenance::utc_stamp`] for civil-date
/// conversion so calendar arithmetic has a single owner.
#[must_use]
pub fn format_utc_iso(when: SystemTime) -> String {
    let compact = utc_stamp(when);
    let micros = when
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.subsec_micros());
    if let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        compact.get(0..4),
        compact.get(4..6),
        compact.get(6..8),
        compact.get(9..11),
        compact.get(11..13),
        compact.get(13..15),
    ) {
        format!("{year}-{month}-{day}T{hour}:{minute}:{second}.{micros:06}+00:00")
    } else {
        compact
    }
}

pub(crate) fn path_to_utf8(path: &Path) -> Result<&str, EvidenceError> {
    path.to_str()
        .ok_or_else(|| EvidenceError::new(format!("path is not valid UTF-8: {}", path.display())))
}

/// Refuse pipes and other non-regular input before opening a file under a reservation.
pub(crate) fn read_input(path: &Path, kind: &str) -> Result<Vec<u8>, EvidenceError> {
    crate::scan::Scan::Complete.read_input(path, kind)
}

impl crate::scan::Scan<'_> {
    pub(crate) fn read_input(self, path: &Path, kind: &str) -> Result<Vec<u8>, EvidenceError> {
        self.check().map_err(EvidenceError::new)?;
        let meta = std::fs::symlink_metadata(path).map_err(|error| {
            EvidenceError::new(format!("cannot inspect {}: {error}", path.display()))
        })?;
        if meta.file_type().is_symlink() {
            return Err(EvidenceError::new(format!(
                "refusing symbolic link {kind} file {}",
                path.display()
            )));
        }
        if !meta.is_file() {
            return Err(EvidenceError::new(format!(
                "{kind} file {} is not a regular file",
                path.display()
            )));
        }
        self.read_regular_input(path)
            .map_err(|error| EvidenceError::new(format!("cannot read {}: {error}", path.display())))
    }
}
