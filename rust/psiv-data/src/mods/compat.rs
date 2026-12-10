//! PSIV's version windows for `mod.json` and runtime pack formats (#790). The
//! policy mechanics live in `kit_pack` ([`VersionCompatibilityPolicy`]).
//!
//! Distinguishes additive pack-format bumps (which add optional fields or new
//! tables without breaking existing patches) from breaking changes (which
//! rename/remove fields or change keyed-table layouts):
//!
//! - On an **additive** pack-format bump, [`PACK_FORMAT_VERSION`] increments
//!   while [`MIN_SUPPORTED_PACK_FORMAT_VERSION`] stays pinned at the earliest
//!   compatible version. Existing mods declaring an older version in
//!   `MIN_SUPPORTED_PACK_FORMAT_VERSION..=MAX_SUPPORTED_PACK_FORMAT_VERSION`
//!   continue to load cleanly while [`super::PackOverlay::load`] still validates every patched
//!   table fail-closed.
//! - On a **breaking** pack-format bump, both [`PACK_FORMAT_VERSION`] and
//!   [`MIN_SUPPORTED_PACK_FORMAT_VERSION`] advance to the new version so mods
//!   targeting the pre-break shape fail closed with an actionable upgrade
//!   diagnostic.
//! - The same rule governs `mod.json`'s own `format_version` via
//!   [`MOD_FORMAT_VERSION`] and [`MIN_SUPPORTED_MOD_FORMAT_VERSION`].

use crate::manifest::PACK_FORMAT_VERSION;
use kit_pack::{Product, VersionCompatibilityPolicy};

/// Current `mod.json` schema version emitted by `ModManifest::new` and
/// `psiv-pack mod init`.
pub const MOD_FORMAT_VERSION: u32 = 1;

/// Oldest `mod.json` `format_version` accepted by this build.
pub const MIN_SUPPORTED_MOD_FORMAT_VERSION: u32 = 1;

/// Newest `mod.json` `format_version` accepted by this build.
pub const MAX_SUPPORTED_MOD_FORMAT_VERSION: u32 = MOD_FORMAT_VERSION;

/// Oldest `pack_format_version` compatible with this build's pack tables.
///
/// Remains pinned across additive `PACK_FORMAT_VERSION` bumps and advances
/// only when a pack-format change breaks existing mod patches.
pub const MIN_SUPPORTED_PACK_FORMAT_VERSION: u32 = 2;

/// Newest `pack_format_version` accepted by this build.
pub const MAX_SUPPORTED_PACK_FORMAT_VERSION: u32 = PACK_FORMAT_VERSION;

const _: () = {
    assert!(MIN_SUPPORTED_MOD_FORMAT_VERSION >= 1);
    assert!(MIN_SUPPORTED_MOD_FORMAT_VERSION <= MOD_FORMAT_VERSION);
    assert!(MOD_FORMAT_VERSION <= MAX_SUPPORTED_MOD_FORMAT_VERSION);
    assert!(MIN_SUPPORTED_PACK_FORMAT_VERSION >= 1);
    assert!(MIN_SUPPORTED_PACK_FORMAT_VERSION <= PACK_FORMAT_VERSION);
    assert!(PACK_FORMAT_VERSION <= MAX_SUPPORTED_PACK_FORMAT_VERSION);
};

/// Active compatibility window for `mod.json`'s `format_version`.
pub const MOD_FORMAT_COMPATIBILITY: VersionCompatibilityPolicy = VersionCompatibilityPolicy {
    min: MIN_SUPPORTED_MOD_FORMAT_VERSION,
    current: MOD_FORMAT_VERSION,
    max: MAX_SUPPORTED_MOD_FORMAT_VERSION,
};

/// Active compatibility window for `mod.json`'s `pack_format_version`.
pub const PACK_FORMAT_COMPATIBILITY: VersionCompatibilityPolicy = VersionCompatibilityPolicy {
    min: MIN_SUPPORTED_PACK_FORMAT_VERSION,
    current: PACK_FORMAT_VERSION,
    max: MAX_SUPPORTED_PACK_FORMAT_VERSION,
};

/// Names PSIV's version diagnostics quote.
pub const PRODUCT: Product = Product {
    name: "PSIV",
    check_command: "psiv-pack mod check",
};

#[cfg(test)]
mod tests;
