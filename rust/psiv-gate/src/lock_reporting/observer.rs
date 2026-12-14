//! Injectable owner-and-metadata observer types for lock diagnostics.
//!
//! This module defines the typed observation boundary between lock reporting
//! and the underlying lock-ownership / `/proc` readers so reporting never
//! duplicates owner discovery or procfs parsing.

use std::fmt;
use std::path::Path;
use std::time::Duration;

pub use crate::flock::ProcLocksRead as OwnerReadPolicy;

/// One lock holder returned by an owner lookup before process metadata
/// enrichment.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LockOwner {
    pub pid: u32,
    pub mode: String,
}

impl LockOwner {
    /// Construct a holder entry from a PID and class/mode string.
    #[must_use]
    pub fn new(pid: u32, mode: impl Into<String>) -> Self {
        Self {
            pid,
            mode: mode.into(),
        }
    }

    /// Construct a holder entry from raw mode/class bytes (possibly non-UTF-8).
    #[must_use]
    pub fn from_raw_mode(pid: u32, mode_bytes: &[u8]) -> Self {
        Self {
            pid,
            mode: normalize_mode_bytes(mode_bytes),
        }
    }
}

/// Advisory process facts for one holder PID.
///
/// Either field may be absent when the process exited mid-scan or `/proc`
/// metadata could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProcessMetadata {
    pub age: Option<Duration>,
    /// Raw `/proc/<pid>/cmdline` bytes (NUL-separated) or plain command bytes,
    /// or `None` when absent/unreadable.
    pub cmdline: Option<Vec<u8>>,
}

impl ProcessMetadata {
    /// Construct metadata from optional process age and raw cmdline bytes.
    #[must_use]
    pub fn new(age: Option<Duration>, cmdline: Option<Vec<u8>>) -> Self {
        Self { age, cmdline }
    }

    /// Construct metadata from optional process age and UTF-8 command text.
    #[must_use]
    pub fn from_text(age: Option<Duration>, cmdline: Option<impl Into<String>>) -> Self {
        Self {
            age,
            cmdline: cmdline.map(|text| text.into().into_bytes()),
        }
    }

    /// Metadata for a vanished or unreadable process.
    #[must_use]
    pub fn absent() -> Self {
        Self::default()
    }
}

/// Injectable owner-and-metadata lookup used by [`observe_holders`].
///
/// Implementations are supplied by the lock-ownership / procfs layer or by
/// synthetic test doubles.
pub trait HolderObserver: Send + Sync {
    type Error: fmt::Display + Send + 'static;

    /// List holders currently holding `lock` under `policy`.
    fn lock_owners(
        &self,
        lock: &Path,
        policy: OwnerReadPolicy,
    ) -> Result<Vec<LockOwner>, Self::Error>;

    /// Look up advisory age and command-line metadata for `pid`.
    ///
    /// A vanished or unreadable process returns [`ProcessMetadata::absent()`]
    /// rather than failing the whole observation.
    fn process_metadata(&self, pid: u32) -> ProcessMetadata;
}

/// One completed, immutable holder record ready for human formatting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderObservation {
    pub pid: u32,
    pub mode: String,
    pub age: Option<Duration>,
    pub command: String,
}

impl HolderObservation {
    /// Construct a completed holder observation directly.
    #[must_use]
    pub fn new(
        pid: u32,
        mode: impl Into<String>,
        age: Option<Duration>,
        command: impl Into<String>,
    ) -> Self {
        Self {
            pid,
            mode: mode.into(),
            age,
            command: command.into(),
        }
    }
}

/// Normalize a holder mode/class string into a single non-empty token.
#[must_use]
pub fn normalize_mode(mode: &str) -> String {
    let normalized = mode.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        "?".to_owned()
    } else {
        normalized
    }
}

/// Decode raw mode/class bytes lossily as UTF-8 and normalize whitespace.
#[must_use]
pub fn normalize_mode_bytes(bytes: &[u8]) -> String {
    let decoded = String::from_utf8_lossy(bytes);
    normalize_mode(&decoded)
}

/// Decode raw `/proc/<pid>/cmdline` bytes (NUL-separated, possibly non-UTF-8),
/// collapse whitespace, substitute `?` for absent/empty input, and truncate to
/// at most `max_chars` Unicode scalar values.
#[must_use]
pub fn format_cmdline(raw: Option<&[u8]>, max_chars: usize) -> String {
    let Some(bytes) = raw else {
        return "?".chars().take(max_chars).collect();
    };
    let mut joined = String::new();
    for part in bytes.split(|&b| b == 0) {
        if part.is_empty() {
            continue;
        }
        let decoded = String::from_utf8_lossy(part);
        for token in decoded.split_whitespace() {
            if !joined.is_empty() {
                joined.push(' ');
            }
            joined.push_str(token);
        }
    }
    if joined.is_empty() {
        return "?".chars().take(max_chars).collect();
    }
    joined.chars().take(max_chars).collect()
}

/// Collect a complete immutable holder observation for `lock`, excluding this
/// process and enriching each holder with advisory age and command line.
///
/// Queries the observer with [`OwnerReadPolicy::WhenUnseen`].
pub fn observe_holders<O: HolderObserver + ?Sized>(
    observer: &O,
    lock: &Path,
    command_chars: usize,
) -> Result<Vec<HolderObservation>, O::Error> {
    observe_holders_excluding(observer, lock, std::process::id(), command_chars)
}

/// Like [`observe_holders`], with an explicit `exclude_pid` for deterministic
/// tests.
pub fn observe_holders_excluding<O: HolderObserver + ?Sized>(
    observer: &O,
    lock: &Path,
    exclude_pid: u32,
    command_chars: usize,
) -> Result<Vec<HolderObservation>, O::Error> {
    let owners = observer.lock_owners(lock, OwnerReadPolicy::WhenUnseen)?;
    let mut observed = Vec::with_capacity(owners.len());
    for owner in owners {
        if owner.pid == exclude_pid {
            continue;
        }
        let meta = observer.process_metadata(owner.pid);
        observed.push(HolderObservation {
            pid: owner.pid,
            mode: normalize_mode(&owner.mode),
            age: meta.age,
            command: format_cmdline(meta.cmdline.as_deref(), command_chars),
        });
    }
    Ok(observed)
}
