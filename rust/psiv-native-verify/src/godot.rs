//! Godot version pinning, executable resolution, runtime-env discovery, and
//! safe run-root command construction.
//!
//! Ports the resolver, pin generator, and command-builder surface of
//! `tools/godot.py` into safe, dependency-light Rust. Run-root creation,
//! snapshots, and `extension_list.cfg` preparation live in [`crate::run_root`];
//! [`godot_command`] binds directly to [`crate::run_root::RunRoot`] without
//! duplicating snapshot logic.

mod cli;
mod command;
mod launch;
mod pins;
mod probe;
mod resolve;
mod version;

use std::error::Error;
use std::fmt;

pub use cli::{GODOT_USAGE, GodotAction, GodotPinArgs, GodotRunArgs, parse_godot_args};
pub use command::{
    GodotCommand, GodotCommandOptions, godot_command, godot_command_for, godot_command_with,
};
pub use launch::run_godot;
pub use pins::{
    DownloadKind, PinnedDownload, VersionPins, is_sha512, pin, pin_with_fetcher, pins_from_sums,
    release_url, sums_url,
};
pub use probe::{
    VersionProbeError, VersionProbeOutput, is_executable_file, probe_version,
    probe_version_with_timeout,
};
pub use resolve::{
    GodotEnv, GodotExecutable, check, check_with_probe, find, find_on_path, find_with,
    linux_runtime_env_file, linux_runtime_env_file_for_executable, linux_runtime_env_file_with,
    require, resolve, resolve_with,
};
pub use version::{
    GodotVersion, ReportedVersion, reported_version, required_version, same_version,
};

/// The pinned Godot version file at the repository root (one line such as `4.7.1`).
pub const VERSION_FILE: &str = ".godot-version";

/// Environment variable naming the Godot executable override.
pub const ENV: &str = "PSIV_GODOT";

/// Tracked JSON file holding the pinned official Godot editor and template sums.
pub const DOWNLOADS_FILE: &str = "tools/godot-downloads.json";

/// Base URL where official Godot release assets and `SHA512-SUMS.txt` live.
pub const RELEASE_URL_BASE: &str = "https://github.com/godotengine/godot/releases/download";

/// Official release checksum manifest listing every download's SHA-512.
pub const SUMS_FILE: &str = "SHA512-SUMS.txt";

/// Ordered download kinds written by `pin` and verified by `psiv-check`.
pub const DOWNLOAD_KINDS: [DownloadKind; 2] = DownloadKind::ALL;

/// Seconds a release download may take.
pub const DOWNLOAD_TIMEOUT_SECS: u64 = 60;

/// Seconds `godot --version` may take before being terminated.
pub const VERSION_TIMEOUT_SECS: u64 = 30;

/// Sibling runtime environment manifest beside the flake's Godot wrapper.
pub const LINUX_RUNTIME_ENV_RELATIVE: &str = "share/godot-runtime-env.json";

/// Failure resolving, validating, pinning, or building a command for Godot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GodotError(pub String);

impl GodotError {
    /// Construct an error carrying `message`.
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// The human-readable diagnostic message.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for GodotError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Error for GodotError {}

impl From<GodotError> for String {
    fn from(error: GodotError) -> Self {
        error.0
    }
}
