//! Configuration, lock classes, queue ranks, and on-disk naming for heavy-lock
//! admission.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::OpenOptions;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

/// Default filename for the repository-wide heavy lock under `<main>/build/`.
pub const HEAVY_LOCK_NAME: &str = "continuation-heavy.lock";

/// Environment variable setting the concurrent capture slot cap.
pub const CAPTURE_SLOTS_ENV: &str = "PSIV_CAPTURE_SLOTS";

/// Environment variable setting the shared memory budget in [`UNIT_MB`] units.
pub const UNITS_ENV: &str = "PSIV_LOCK_UNITS";

/// Default concurrent capture slot cap when [`CAPTURE_SLOTS_ENV`] is unset.
pub const DEFAULT_CAPTURE_SLOTS: usize = 3;

/// Megabytes represented by one budget unit.
pub const UNIT_MB: usize = 512;

/// Filename prefix kind for capture slot files (`<lock>.capture<index>`).
pub const CAPTURE_FILE_KIND: &str = "capture";

/// Filename prefix kind for budget unit files (`<lock>.unit<index>`).
pub const UNIT_FILE_KIND: &str = "unit";

/// Filename prefix kind for no-budget class files (`<lock>.class<index>`).
pub const CLASS_FILE_KIND: &str = "class";

/// Marker recorded in place of a numeric budget inside `<lock>.class<index>`.
pub const NO_BUDGET: &str = "none";

/// Largest shared-class unit requirement (`extension`: 12 units).
pub const MAX_CLASS_UNITS: usize = 12;

/// Heavy-lock admission classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LockClass {
    Exclusive,
    Capture,
    Build,
    Extension,
    Python,
    Pack,
}

impl LockClass {
    /// All valid lock classes in canonical order.
    pub const ALL: [Self; 6] = [
        Self::Exclusive,
        Self::Capture,
        Self::Build,
        Self::Extension,
        Self::Python,
        Self::Pack,
    ];

    /// On-disk / CLI class name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exclusive => "exclusive",
            Self::Capture => "capture",
            Self::Build => "build",
            Self::Extension => "extension",
            Self::Python => "python",
            Self::Pack => "pack",
        }
    }

    /// Whether this class holds the main lock file exclusively (`LOCK_EX`).
    #[must_use]
    pub const fn is_exclusive(self) -> bool {
        matches!(self, Self::Exclusive)
    }

    /// Kernel flock mode required on the main lock file.
    #[must_use]
    pub const fn main_lock_mode(self) -> MainLockMode {
        if self.is_exclusive() {
            MainLockMode::Exclusive
        } else {
            MainLockMode::Shared
        }
    }

    /// Budget units per holder (or per slot for [`Self::Capture`]), or `None` for
    /// [`Self::Exclusive`].
    #[must_use]
    pub const fn units_per_holder(self) -> Option<usize> {
        match self {
            Self::Exclusive => None,
            Self::Build => Some(7),
            Self::Extension => Some(12),
            Self::Capture => Some(1),
            Self::Python => Some(3),
            Self::Pack => Some(1),
        }
    }
}

impl fmt::Display for LockClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LockClass {
    type Err = ConfigError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "exclusive" => Ok(Self::Exclusive),
            "capture" => Ok(Self::Capture),
            "build" => Ok(Self::Build),
            "extension" => Ok(Self::Extension),
            "python" => Ok(Self::Python),
            "pack" => Ok(Self::Pack),
            _ => Err(ConfigError::InvalidLockClass(value.to_owned())),
        }
    }
}

/// Flock mode on the main lock file (`LOCK_EX` vs `LOCK_SH`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MainLockMode {
    Exclusive,
    Shared,
}

/// Queue priority rank; lower numeric values are served first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum QueueRank {
    /// Full gate (rank `0`).
    Gate = 0,
    /// Priority waiter (rank `1`).
    Priority = 1,
    /// Standard waiter (rank `2`).
    Normal = 2,
}

impl QueueRank {
    /// Numeric on-disk rank digit (`0`, `1`, or `2`).
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Parse a numeric on-disk rank digit (`0`, `1`, or `2`).
    #[must_use]
    pub const fn from_digit(byte: u8) -> Option<Self> {
        match byte {
            b'0' => Some(Self::Gate),
            b'1' => Some(Self::Priority),
            b'2' => Some(Self::Normal),
            _ => None,
        }
    }

    /// Human-readable rank tag used in wait and status lines.
    #[must_use]
    pub const fn label(self) -> Option<&'static str> {
        match self {
            Self::Gate => Some("gate"),
            Self::Priority => Some("priority"),
            Self::Normal => None,
        }
    }
}

/// Resource file family guarded by a process-wide cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    CaptureSlot,
    BudgetUnit,
}

impl ResourceKind {
    /// Filename suffix between `<lock>.` and `<index>`.
    #[must_use]
    pub const fn kind_name(self) -> &'static str {
        match self {
            Self::CaptureSlot => CAPTURE_FILE_KIND,
            Self::BudgetUnit => UNIT_FILE_KIND,
        }
    }

    /// Environment variable owning this cap.
    #[must_use]
    pub const fn env_name(self) -> &'static str {
        match self {
            Self::CaptureSlot => CAPTURE_SLOTS_ENV,
            Self::BudgetUnit => UNITS_ENV,
        }
    }

    /// Singular human description used in cap-mismatch diagnostics.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::CaptureSlot => "capture slot",
            Self::BudgetUnit => "budget unit",
        }
    }
}

/// Invalid heavy-lock configuration or request parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    InvalidLockClass(String),
    InvalidCaptureSlots(String),
    InvalidLockUnits(String),
    SlotsOutOfRange {
        requested: usize,
        cap: usize,
    },
    UnitsExceedBudget {
        lock_class: LockClass,
        slots: usize,
        units: usize,
        budget: usize,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLockClass(raw) => write!(
                f,
                "lock class '{raw}': expected one of ('exclusive', 'capture', 'build', 'extension', 'python', 'pack')"
            ),
            Self::InvalidCaptureSlots(raw) => {
                write!(f, "{CAPTURE_SLOTS_ENV}='{raw}': need at least one slot")
            }
            Self::InvalidLockUnits(raw) => write!(
                f,
                "{UNITS_ENV}='{raw}': need at least {MAX_CLASS_UNITS} units, one holder of the largest shared class"
            ),
            Self::SlotsOutOfRange { requested, cap } => write!(
                f,
                "{requested} capture slots requested; {CAPTURE_SLOTS_ENV} allows 1 to {cap}"
            ),
            Self::UnitsExceedBudget {
                lock_class,
                slots,
                units,
                budget,
            } => write!(
                f,
                "{lock_class} with {slots} slot(s) needs {units} units; {UNITS_ENV} is {budget}"
            ),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Parse `PSIV_CAPTURE_SLOTS`.
///
/// Unset or empty selects [`DEFAULT_CAPTURE_SLOTS`]. Values below `1` or
/// non-integers are rejected.
pub fn parse_capture_slots(raw: Option<&str>) -> Result<usize, ConfigError> {
    let Some(raw) = raw.filter(|value| !value.is_empty()) else {
        return Ok(DEFAULT_CAPTURE_SLOTS);
    };
    let parsed = raw
        .trim()
        .parse::<isize>()
        .map_err(|_| ConfigError::InvalidCaptureSlots(raw.to_owned()))?;
    if parsed < 1 {
        return Err(ConfigError::InvalidCaptureSlots(raw.to_owned()));
    }
    Ok(parsed as usize)
}

/// Parse `PSIV_LOCK_UNITS`.
///
/// Unset or empty returns `Ok(None)` (no budget). Values below
/// [`MAX_CLASS_UNITS`] or non-integers are rejected.
pub fn parse_lock_units(raw: Option<&str>) -> Result<Option<usize>, ConfigError> {
    let Some(raw) = raw.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let parsed = raw
        .trim()
        .parse::<isize>()
        .map_err(|_| ConfigError::InvalidLockUnits(raw.to_owned()))?;
    if parsed < MAX_CLASS_UNITS as isize {
        return Err(ConfigError::InvalidLockUnits(raw.to_owned()));
    }
    Ok(Some(parsed as usize))
}

/// Append `suffix` directly onto `lock`'s path without replacing extensions.
#[must_use]
pub fn suffixed_path(lock: &Path, suffix: &str) -> PathBuf {
    let mut path = OsString::from(lock.as_os_str());
    path.push(suffix);
    PathBuf::from(path)
}

/// `<lock>.queue` directory holding live waiter files.
#[must_use]
pub fn queue_dir(lock: &Path) -> PathBuf {
    suffixed_path(lock, ".queue")
}

/// `<lock>.mutex` file serializing queue scans, joins, leaves, and grants.
#[must_use]
pub fn mutex_path(lock: &Path) -> PathBuf {
    suffixed_path(lock, ".mutex")
}

/// `<lock>.<kind><index>` path for slot (`capture`), budget (`unit`), or class
/// (`class`) files.
#[must_use]
pub fn numbered_path(lock: &Path, kind: &str, index: usize) -> PathBuf {
    suffixed_path(lock, &format!(".{kind}{index}"))
}

/// Extract the decimal index suffix from `<lock_name>.<kind><index>`, if it
/// matches.
#[must_use]
pub fn parse_numbered_index<'a>(
    lock_name: &OsStr,
    kind: &str,
    file_name: &'a OsStr,
) -> Option<&'a str> {
    let mut prefix = Vec::with_capacity(lock_name.len() + 1 + kind.len());
    prefix.extend_from_slice(lock_name.as_bytes());
    prefix.push(b'.');
    prefix.extend_from_slice(kind.as_bytes());
    let tail = file_name.as_bytes().strip_prefix(prefix.as_slice())?;
    if tail.is_empty() || !tail.iter().all(u8::is_ascii_digit) {
        return None;
    }
    // All bytes are ASCII digits, so UTF-8 conversion cannot fail.
    std::str::from_utf8(tail).ok()
}

/// A complete header emitted by the heavy-lock writer. A missing or
/// malformed cap must never count as an unbudgeted class reservation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedFile {
    Slot { cap: usize },
    Unit { cap: usize, class: LockClass },
    Class(LockClass),
}

/// Parse one slot, budget unit or unbudgeted class record.
#[must_use]
pub fn parse_recorded_text(text: &str) -> Option<RecordedFile> {
    let mut fields = text.split_ascii_whitespace();
    let first = fields.next()?;
    let class = fields
        .next()
        .map(str::parse::<LockClass>)
        .transpose()
        .ok()?;
    if fields.next().is_some() || class.is_some_and(LockClass::is_exclusive) {
        return None;
    }
    if first == NO_BUDGET {
        return class.map(RecordedFile::Class);
    }
    if !first.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let cap = first.parse().ok()?;
    Some(match class {
        Some(class) => RecordedFile::Unit { cap, class },
        None => RecordedFile::Slot { cap },
    })
}

/// Read one complete sidecar without following redirects or waiting on pipes.
pub fn read_recorded(path: &Path) -> io::Result<RecordedFile> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NONBLOCK | nix::libc::O_NOFOLLOW)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular lock file",
        ));
    }
    let header = super::flock::read_header_bytes(&file)?;
    // Every emitted record fits with room for an EOF check. Never accept
    // a prefix of a longer record as evidence for nested admission.
    if header.len() == super::flock::HEADER_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized lock header",
        ));
    }
    std::str::from_utf8(&header)
        .ok()
        .and_then(parse_recorded_text)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid lock header"))
}
