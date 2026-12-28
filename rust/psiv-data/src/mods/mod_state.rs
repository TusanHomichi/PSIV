//! Per-slot mod-namespaced save state sidecar (`slot_N.mod_state.json`).
//!
//! Stored atomically beside `slot_N.sram` so retail `.sram` bytes stay
//! immutable while story mods persist unlimited `<mod_id>:<name>` flags and
//! signed 64-bit integer counters without cross-mod collisions.

use kit_pack::PackId;
use kit_state::{ModStateFile, ModuleState, StateError, StateLimits};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Current schema version for `slot_N.mod_state.json`.
pub const MOD_SAVE_STATE_SCHEMA_VERSION: u32 = kit_state::MOD_STATE_SCHEMA_VERSION;

/// Published JSON Schema filename for `slot_N.mod_state.json`.
pub const MOD_STATE_SCHEMA_FILE: &str = "mod_state.schema.json";

/// Maximum length in ASCII bytes of either the `<mod_id>` or `<name>` segment.
pub const MAX_MOD_KEY_SEGMENT_LEN: usize = 64;

/// Validates a namespaced mod flag or variable key (`<mod_id>:<name>`).
///
/// Mirrors `psiv_core::validate_mod_key` exactly:
/// - `<mod_id>`: 1..=64 ASCII bytes, starts with `[a-z0-9]`, rest `[a-z0-9._-]`.
/// - `<name>`: 1..=64 ASCII bytes, starts with `[a-zA-Z0-9_]`, rest `[a-zA-Z0-9._-]`.
/// - Exactly one `:` separator.
pub fn validate_mod_state_key(key: &str) -> Result<(), String> {
    let fail = |reason: &str| {
        Err(format!(
            "invalid mod state key `{key}`: {reason} (expected `<mod_id>:<name>`)"
        ))
    };
    let Some((mod_id, name)) = key.split_once(':') else {
        return fail("missing `:` namespace separator");
    };
    if name.contains(':') {
        return fail("must contain exactly one `:` separator");
    }
    if mod_id.is_empty() || mod_id.len() > MAX_MOD_KEY_SEGMENT_LEN {
        return fail("mod_id segment must be 1..=64 ASCII characters");
    }
    let id_bytes = mod_id.as_bytes();
    if !(id_bytes[0].is_ascii_lowercase() || id_bytes[0].is_ascii_digit()) {
        return fail("mod_id must start with a lowercase ASCII letter or digit");
    }
    if !id_bytes
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_'))
    {
        return fail("mod_id may contain only lowercase ASCII letters, digits, `.`, `-`, `_`");
    }
    if name.is_empty() || name.len() > MAX_MOD_KEY_SEGMENT_LEN {
        return fail("name segment must be 1..=64 ASCII characters");
    }
    let name_bytes = name.as_bytes();
    if !(name_bytes[0].is_ascii_alphanumeric() || name_bytes[0] == b'_') {
        return fail("name must start with an ASCII letter, digit, or `_`");
    }
    if !name_bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return fail("name may contain only ASCII letters, digits, `.`, `-`, `_`");
    }
    Ok(())
}

/// Failure reading, validating, or writing a `slot_N.mod_state.json` sidecar.
#[derive(Debug)]
pub enum ModStateFileError {
    /// Filesystem I/O failed.
    Io(std::io::Error),
    /// JSON decode/encode failed.
    Json(String),
    /// Unsupported `schema_version`.
    UnsupportedVersion {
        /// Version found on disk.
        found: u32,
        /// Expected version ([`MOD_SAVE_STATE_SCHEMA_VERSION`]).
        expected: u32,
    },
    /// Invalid `<mod_id>:<name>` key in `flags` or `vars`.
    InvalidKey(String),
    /// Payload exceeded `kit-state` resource limits.
    LimitExceeded(String),
}

impl fmt::Display for ModStateFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "mod state sidecar I/O failed: {err}"),
            Self::Json(msg) => write!(f, "mod state sidecar JSON error: {msg}"),
            Self::UnsupportedVersion { found, expected } => write!(
                f,
                "unsupported mod state sidecar schema_version {found} (expected {expected})"
            ),
            Self::InvalidKey(msg) => write!(f, "mod state sidecar {msg}"),
            Self::LimitExceeded(msg) => write!(f, "mod state sidecar {msg}"),
        }
    }
}

impl From<StateError> for ModStateFileError {
    fn from(err: StateError) -> Self {
        match err {
            StateError::Io(io) => Self::Io(io),
            StateError::UnsupportedVersion { found, expected } => {
                Self::UnsupportedVersion { found, expected }
            }
            StateError::InvalidKey { key, reason } => {
                Self::InvalidKey(format!("invalid mod state key `{key}`: {reason}"))
            }
            StateError::LimitExceeded { limit, found, max } => {
                Self::LimitExceeded(format!("{limit} exceeded ({found} > {max})"))
            }
            other => Self::Json(other.to_string()),
        }
    }
}

impl std::error::Error for ModStateFileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ModStateFileError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

/// On-disk JSON payload for `slot_N.mod_state.json`.
///
/// Wire-compatible with [`kit_state::ModStateFile`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModSaveStateFile {
    /// Format version; must equal [`MOD_SAVE_STATE_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Set mod-namespaced boolean flags (`<mod_id>:<name>` -> `bool`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub flags: BTreeMap<String, bool>,
    /// Nonzero mod-namespaced signed 64-bit integer counters (`<mod_id>:<name>` -> `i64`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, i64>,
    /// Versioned structured per-module persistent state owned by each [`PackId`].
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub modules: BTreeMap<PackId, ModuleState>,
}

impl ModSaveStateFile {
    /// Constructs a validated sidecar payload from canonical flag/var maps.
    pub fn new(
        flags: BTreeMap<String, bool>,
        vars: BTreeMap<String, i64>,
    ) -> Result<Self, ModStateFileError> {
        Self::with_modules(flags, vars, BTreeMap::new())
    }

    /// Constructs a validated sidecar payload with flags, vars, and per-module state.
    pub fn with_modules(
        flags: BTreeMap<String, bool>,
        vars: BTreeMap<String, i64>,
        modules: BTreeMap<PackId, ModuleState>,
    ) -> Result<Self, ModStateFileError> {
        let mut file = Self {
            schema_version: MOD_SAVE_STATE_SCHEMA_VERSION,
            flags,
            vars,
            modules,
        };
        file.validate()?;
        file.flags.retain(|_, v| *v);
        file.vars.retain(|_, v| *v != 0);
        Ok(file)
    }

    /// Converts into a [`kit_state::ModStateFile`] after validating against
    /// [`StateLimits::default`].
    pub fn to_kit_state_file(&self) -> Result<ModStateFile, ModStateFileError> {
        self.validate()?;
        let mut out = ModStateFile {
            schema_version: self.schema_version,
            flags: self.flags.clone(),
            vars: self.vars.clone(),
            modules: self.modules.clone(),
        };
        out.validate(&StateLimits::default())?;
        out.canonicalize();
        Ok(out)
    }

    /// Builds a [`ModSaveStateFile`] from a validated [`kit_state::ModStateFile`].
    #[must_use]
    pub fn from_kit_state_file(file: ModStateFile) -> Self {
        Self {
            schema_version: file.schema_version,
            flags: file.flags,
            vars: file.vars,
            modules: file.modules,
        }
    }

    /// Whether the sidecar carries no flags, no nonzero variables, and no
    /// per-module state.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.flags.is_empty() && self.vars.is_empty() && self.modules.is_empty()
    }

    /// Validates `schema_version`, every `<mod_id>:<name>` key, and
    /// `kit-state` resource limits.
    pub fn validate(&self) -> Result<(), ModStateFileError> {
        if self.schema_version != MOD_SAVE_STATE_SCHEMA_VERSION {
            return Err(ModStateFileError::UnsupportedVersion {
                found: self.schema_version,
                expected: MOD_SAVE_STATE_SCHEMA_VERSION,
            });
        }
        for key in self.flags.keys().chain(self.vars.keys()) {
            validate_mod_state_key(key).map_err(ModStateFileError::InvalidKey)?;
        }
        let kit_view = ModStateFile {
            schema_version: self.schema_version,
            flags: self.flags.clone(),
            vars: self.vars.clone(),
            modules: self.modules.clone(),
        };
        kit_view.validate(&StateLimits::default())?;
        Ok(())
    }
}

/// Deterministic sidecar path for 0-based visible slot `slot` (`slot_1.mod_state.json`, ...).
#[must_use]
pub fn slot_mod_state_path(directory: &Path, slot: usize) -> PathBuf {
    directory.join(format!("slot_{}.mod_state.json", slot + 1))
}

/// Parses and validates a `slot_N.mod_state.json` string fail-closed using
/// `kit-state`'s strict parser and [`StateLimits::default`].
pub fn parse_mod_state_str(raw: &str) -> Result<ModSaveStateFile, ModStateFileError> {
    let parsed = kit_state::parse_mod_state_str(raw)?;
    Ok(ModSaveStateFile::from_kit_state_file(parsed))
}

/// Reads and validates `slot_N.mod_state.json` if present; returns `Ok(None)`
/// when the sidecar file does not exist.
pub fn read_slot_mod_state(
    directory: &Path,
    slot: usize,
) -> Result<Option<ModSaveStateFile>, ModStateFileError> {
    let path = slot_mod_state_path(directory, slot);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(ModStateFileError::Io(err)),
    };
    Ok(Some(parse_mod_state_str(&raw)?))
}

/// Atomically writes `slot_N.mod_state.json` via exclusive sibling temp file +
/// `sync_all` + rename, retrying on temp name collisions so a pre-existing link
/// can never truncate an unrelated file.
pub fn write_slot_mod_state_atomic(
    directory: &Path,
    slot: usize,
    state: &ModSaveStateFile,
) -> Result<PathBuf, ModStateFileError> {
    let tmp = stage_slot_mod_state(directory, slot, state)?;
    let path = slot_mod_state_path(directory, slot);
    if let Err(err) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(&tmp);
        return Err(ModStateFileError::Io(err));
    }
    Ok(path)
}

/// Validates `state` and writes it to a newly created, `sync_all`'d sibling
/// staging file in `directory` using `File::create_new` (retrying collisions).
///
/// The caller owns the returned temp file path and is responsible for renaming
/// or removing it.
pub fn stage_slot_mod_state(
    directory: &Path,
    slot: usize,
    state: &ModSaveStateFile,
) -> Result<PathBuf, ModStateFileError> {
    state.validate()?;
    fs::create_dir_all(directory)?;
    let mut text = serde_json::to_string_pretty(state)
        .map_err(|err| ModStateFileError::Json(err.to_string()))?;
    text.push('\n');

    static NONCE: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    loop {
        let seq = NONCE.fetch_add(1, Ordering::Relaxed);
        let tmp = directory.join(format!(".slot_{}.mod_state.tmp.{pid}.{seq}", slot + 1));
        match fs::File::create_new(&tmp) {
            Ok(mut file) => {
                let res = file
                    .write_all(text.as_bytes())
                    .and_then(|()| file.sync_all());
                drop(file);
                if let Err(err) = res {
                    let _ = fs::remove_file(&tmp);
                    return Err(ModStateFileError::Io(err));
                }
                return Ok(tmp);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(ModStateFileError::Io(err)),
        }
    }
}

/// Removes `slot_N.mod_state.json` if it exists (ignoring `NotFound`).
pub fn remove_slot_mod_state(directory: &Path, slot: usize) -> Result<(), ModStateFileError> {
    let path = slot_mod_state_path(directory, slot);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(ModStateFileError::Io(err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_sidecar_round_trip_and_removal() {
        let dir = psiv_testkit::scratch_dir("psiv-mod-state-sidecar");
        assert_eq!(read_slot_mod_state(&dir, 0).unwrap(), None);

        let mut flags = BTreeMap::new();
        flags.insert("story:intro_seen".to_owned(), true);
        let mut vars = BTreeMap::new();
        vars.insert("story:affinity".to_owned(), 3);
        let file = ModSaveStateFile::new(flags, vars).unwrap();

        let written = write_slot_mod_state_atomic(&dir, 0, &file).unwrap();
        assert_eq!(written, dir.join("slot_1.mod_state.json"));
        let loaded = read_slot_mod_state(&dir, 0).unwrap().unwrap();
        assert_eq!(loaded, file);

        remove_slot_mod_state(&dir, 0).unwrap();
        assert_eq!(read_slot_mod_state(&dir, 0).unwrap(), None);
        remove_slot_mod_state(&dir, 0).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_or_invalid_sidecar_fails_closed() {
        let dir = psiv_testkit::scratch_dir("psiv-mod-state-bad");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            slot_mod_state_path(&dir, 1),
            r#"{"schema_version":1,"flags":{"bad_key":true}}"#,
        )
        .unwrap();
        assert!(matches!(
            read_slot_mod_state(&dir, 1),
            Err(ModStateFileError::InvalidKey(_))
        ));

        fs::write(
            slot_mod_state_path(&dir, 1),
            r#"{"schema_version":99,"flags":{}}"#,
        )
        .unwrap();
        assert!(matches!(
            read_slot_mod_state(&dir, 1),
            Err(ModStateFileError::UnsupportedVersion {
                found: 99,
                expected: 1
            })
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preexisting_temp_link_cannot_be_truncated_by_sidecar_stage() {
        let dir = psiv_testkit::scratch_dir("psiv-mod-state-link");
        fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("other_slot.sram");
        fs::write(&victim, b"precious-save").unwrap();
        // Pre-seed several candidate temp names as hard links to `victim`.
        let pid = std::process::id();
        for seq in 0..8 {
            let link = dir.join(format!(".slot_1.mod_state.tmp.{pid}.{seq}"));
            let _ = fs::hard_link(&victim, &link);
        }
        let mut flags = BTreeMap::new();
        flags.insert("story:ok".to_owned(), true);
        let file = ModSaveStateFile::new(flags, BTreeMap::new()).unwrap();
        write_slot_mod_state_atomic(&dir, 0, &file).unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"precious-save");
        assert_eq!(read_slot_mod_state(&dir, 0).unwrap(), Some(file));
        let _ = fs::remove_dir_all(&dir);
    }
}
