//! Version compatibility policy for `mod.json` and pack formats.
//!
//! Distinguishes additive pack-format bumps (which add optional fields or new
//! tables without breaking existing patches) from breaking changes (which
//! rename/remove fields or change keyed-table layouts):
//!
//! - On an **additive** pack-format bump, the window's `current` and `max`
//!   increment while `min` stays pinned at the earliest compatible version.
//!   Existing mods declaring an older version inside the window continue to
//!   load cleanly while the overlay still validates every patched table
//!   fail-closed.
//! - On a **breaking** pack-format bump, `min` advances to the new version too,
//!   so mods targeting the pre-break shape fail closed with an actionable
//!   upgrade diagnostic.
//! - The same rule governs `mod.json`'s own `format_version`.
//!
//! A game states its windows in [`crate::ManifestFormat`].

/// Inclusive supported version window and current default version for a format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionCompatibilityPolicy {
    /// Oldest compatible version accepted without breaking changes.
    pub min: u32,
    /// Current version emitted by newly generated manifests/packs.
    pub current: u32,
    /// Newest version this build understands.
    pub max: u32,
}

impl VersionCompatibilityPolicy {
    /// Returns `true` when `declared` falls inside `self.min..=self.max`.
    #[must_use]
    pub const fn accepts(self, declared: u32) -> bool {
        declared >= self.min && declared <= self.max
    }

    /// Checks whether `declared` is compatible or reports whether it is too old
    /// or too new.
    pub const fn classify(self, declared: u32) -> Result<(), VersionMismatchKind> {
        if declared < self.min {
            Err(VersionMismatchKind::TooOld)
        } else if declared > self.max {
            Err(VersionMismatchKind::TooNew)
        } else {
            Ok(())
        }
    }

    /// Formats the inclusive supported range (`"min..=max"`).
    #[must_use]
    pub fn format_range(self) -> String {
        format!("{}..={}", self.min, self.max)
    }
}

/// Names a game's version diagnostics quote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Product {
    /// The game build players update (for example `"MyGame"`).
    pub name: &'static str,
    /// The command that re-validates a mod (for example `"mygame mod check"`).
    pub check_command: &'static str,
}

/// Which version field of `mod.json` is being checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionKind {
    /// `mod.json`'s own `format_version`.
    ModFormat,
    /// `mod.json`'s target `pack_format_version`.
    PackFormat,
}

/// Direction of an incompatible version declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionMismatchKind {
    /// Declared version predates the minimum compatible version.
    TooOld,
    /// Declared version exceeds the maximum version this build understands.
    TooNew,
}

/// Validates `declared` against `policy` and returns an actionable diagnostic
/// naming the declared version, supported range, current version, and upgrade
/// path when incompatible.
pub fn check_version_compatibility(
    kind: VersionKind,
    declared: u32,
    policy: VersionCompatibilityPolicy,
    product: Product,
) -> Result<(), String> {
    let Err(mismatch) = policy.classify(declared) else {
        return Ok(());
    };
    let range = policy.format_range();
    let current = policy.current;
    let Product {
        name,
        check_command,
    } = product;
    let message = match (kind, mismatch) {
        (VersionKind::ModFormat, VersionMismatchKind::TooOld) => format!(
            "unsupported mod format_version {declared} (supported range {range}, current {current}): \
             update mod.json to format_version {current} and re-validate with `{check_command}`"
        ),
        (VersionKind::ModFormat, VersionMismatchKind::TooNew) => format!(
            "unsupported mod format_version {declared} (supported range {range}, current {current}): \
             update {name} to a newer build, or target format_version {current} in mod.json"
        ),
        (VersionKind::PackFormat, VersionMismatchKind::TooOld) => format!(
            "targets pack format_version {declared}, which predates the compatible range {range} \
             (current {current}): breaking pack changes require updating this mod's patches for \
             pack format {current} and running `{check_command}`"
        ),
        (VersionKind::PackFormat, VersionMismatchKind::TooNew) => format!(
            "targets pack format_version {declared}, which exceeds the compatible range {range} \
             (current {current}): update {name} and rebuild your runtime pack, or lower \
             `pack_format_version` to {current} if this mod uses no newer pack fields"
        ),
    };
    Err(message)
}
