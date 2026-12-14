//! Headless oracle host binary resolution, fingerprinting, and compilation.
//!
//! Native Rust manager for the headless C oracle host binary:
//!
//! - [`source_fingerprint`] hashes every `*.c` and `*.h` under `oracle/host/`
//!   by name, byte length, and contents behind [`FINGERPRINT_SCHEME`] using
//!   `sha2::Sha256`.
//! - [`build`] compiles [`SOURCES`] with [`CFLAGS`] and [`LDLIBS`] into a
//!   staging file beside the target, verifies its `--build-id` before
//!   installing, and atomically renames it into place.
//! - [`ensure`] verifies `--build-id` against the source fingerprint, respects
//!   `PSIV_ORACLE_NO_REBUILD` / [`RebuildPolicy`], serializes concurrent
//!   rebuilders on [`LOCK_NAME`], re-checks inside the lock, and re-verifies
//!   afterwards.
//! - [`prepare_certify_frame_dump`] and [`prepare_ending_verify_frame_dump`]
//!   bind verified host binaries to argv-only [`HostInvocation`]s with no shell
//!   interpolation.

mod build;
mod ensure;
mod error;
mod fingerprint;
mod launch;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

pub use build::{
    CFLAGS, CompileCommand, DEFAULT_CC, HostBuild, LDLIBS, SOURCES, build, compile_command,
};
pub use ensure::{
    HostBinary, RebuildPolicy, ensure, ensure_default, ensure_once, lock_path, mismatch_message,
    rebuilding_allowed, rebuilding_allowed_from_value, reported_build_id,
};
pub use error::HostBinaryError;
pub use fingerprint::{
    FINGERPRINT_SCHEME, SOURCE_EXTENSIONS, SourceFingerprint, display_path, host_sources,
    repo_root, repo_root_from, source_fingerprint, source_fingerprint_for_repo,
};
pub use launch::{
    CertifyFrameDump, EndingVerifyFrameDump, FrameDumpRequest, HostInvocation, RamPatchSpec,
    prepare_certify_frame_dump, prepare_ending_verify_frame_dump,
};

/// Exclusive lock filename created beside the target binary during rebuilds.
pub const LOCK_NAME: &str = ".psiv_oracle.lock";

/// Preprocessor macro passed to the compiler and reported by `--build-id`.
pub const BUILD_ID_DEFINE: &str = "PSIV_ORACLE_BUILD_ID";

/// Environment variable that refuses a stale host rebuild when set to any of
/// [`OFF_VALUES`].
pub const NO_REBUILD_ENV: &str = "PSIV_ORACLE_NO_REBUILD";

/// Case-insensitive values of [`NO_REBUILD_ENV`] that refuse rebuilding.
pub const OFF_VALUES: [&str; 4] = ["1", "yes", "true", "on"];

/// Repository-relative default path of the compiled oracle host binary.
pub const DEFAULT_BINARY_REL: &str = if cfg!(windows) {
    "oracle/bin/psiv_oracle.exe"
} else {
    "oracle/bin/psiv_oracle"
};

/// Repository-relative default path of the host C sources.
pub const DEFAULT_HOST_DIR_REL: &str = "oracle/host";

/// Repository-relative default path of the Genesis Plus GX libretro core.
pub const DEFAULT_CORE_REL: &str = "oracle/core/genesis_plus_gx_libretro.so";

/// Repository-relative default path of the RAM map TSV.
pub const DEFAULT_RAM_MAP_REL: &str = "oracle/ram_map.tsv";

/// Default US retail ROM filename at repository root.
pub const DEFAULT_ROM_NAME: &str = "Phantasy Star IV (USA).md";

/// Configuration for resolving or building a headless oracle host binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostConfig {
    pub binary: PathBuf,
    pub host_dir: PathBuf,
    pub repo_root: Option<PathBuf>,
    pub cc: PathBuf,
    pub rebuild: RebuildPolicy,
}

impl HostConfig {
    /// Default configuration rooted at `root`.
    #[must_use]
    pub fn for_repo(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref().to_path_buf();
        Self {
            binary: root.join(DEFAULT_BINARY_REL),
            host_dir: root.join(DEFAULT_HOST_DIR_REL),
            repo_root: Some(root),
            cc: PathBuf::from(DEFAULT_CC),
            rebuild: RebuildPolicy::FromEnv,
        }
    }

    /// Default configuration for the current checkout.
    #[must_use]
    pub fn default_repo() -> Self {
        Self::for_repo(repo_root())
    }

    /// Explicit target binary and host source directory outside the default
    /// repository layout.
    #[must_use]
    pub fn new(binary: impl AsRef<Path>, host_dir: impl AsRef<Path>) -> Self {
        Self {
            binary: binary.as_ref().to_path_buf(),
            host_dir: host_dir.as_ref().to_path_buf(),
            repo_root: None,
            cc: PathBuf::from(DEFAULT_CC),
            rebuild: RebuildPolicy::FromEnv,
        }
    }

    /// Set the repository root used for displaying relative paths in messages.
    #[must_use]
    pub fn with_repo_root(mut self, root: impl AsRef<Path>) -> Self {
        self.repo_root = Some(root.as_ref().to_path_buf());
        self
    }

    /// Override the C compiler executable (defaults to [`DEFAULT_CC`]).
    #[must_use]
    pub fn with_cc(mut self, cc: impl AsRef<Path>) -> Self {
        self.cc = cc.as_ref().to_path_buf();
        self
    }

    /// Override the rebuild policy (defaults to [`RebuildPolicy::FromEnv`]).
    #[must_use]
    pub fn with_rebuild(mut self, rebuild: RebuildPolicy) -> Self {
        self.rebuild = rebuild;
        self
    }

    /// Fingerprint the configured host source directory.
    pub fn source_fingerprint(&self) -> Result<SourceFingerprint, HostBinaryError> {
        fingerprint::source_fingerprint_with_root(&self.host_dir, self.repo_root.as_deref())
    }

    /// Unconditionally compile and atomically install the host binary.
    pub fn build(&self) -> Result<HostBuild, HostBinaryError> {
        build(self)
    }

    /// Ensure the host binary matches the configured sources, rebuilding if
    /// stale and permitted.
    pub fn ensure(&self) -> Result<HostBinary, HostBinaryError> {
        ensure(self)
    }
}
