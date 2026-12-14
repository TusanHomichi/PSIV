//! Error types for managing and building the headless oracle host binary.

use std::fmt;
use std::io;

use super::NO_REBUILD_ENV;
use super::fingerprint::SourceFingerprint;

/// Failures produced when fingerprinting, compiling, verifying, or launching
/// the headless oracle host binary.
#[derive(Debug)]
pub enum HostBinaryError {
    /// The host source directory is missing or contains no `.c`/`.h` files.
    NoHostSources { host_dir: String, detail: String },
    /// One or more required translation units in [`super::SOURCES`] are absent.
    MissingSources {
        host_dir: String,
        missing: Vec<String>,
    },
    /// The host binary is missing or built from different sources and
    /// rebuilding was refused (`PSIV_ORACLE_NO_REBUILD` or explicit policy).
    StaleHost {
        binary: String,
        reported: Option<String>,
        expected: SourceFingerprint,
        problem: String,
    },
    /// The C compiler could not be spawned.
    CompilerSpawn { compiler: String, source: io::Error },
    /// The C compiler exited with a non-zero status.
    CompilerFailed {
        compiler: String,
        status: String,
        stderr: String,
    },
    /// A freshly staged host binary did not report the compiled fingerprint.
    BuildIdVerification {
        binary: String,
        reported: Option<String>,
        expected: SourceFingerprint,
    },
    /// After a rebuild completed, the installed binary still did not report
    /// the expected source fingerprint.
    StillStaleAfterRebuild {
        binary: String,
        expected: SourceFingerprint,
    },
    /// A typed invocation request or value failed validation before execution.
    InvalidRequest(String),
    /// An underlying filesystem or process I/O error.
    Io { context: String, source: io::Error },
}

impl HostBinaryError {
    /// True when the error represents a refused stale/missing host rebuild.
    #[must_use]
    pub fn is_stale_host(&self) -> bool {
        matches!(self, Self::StaleHost { .. })
    }

    /// Stable machine-readable discriminant for JSON RPC error responses.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::NoHostSources { .. } => "no_host_sources",
            Self::MissingSources { .. } => "missing_sources",
            Self::StaleHost { .. } => "stale_host",
            Self::CompilerSpawn { .. } => "compiler_spawn",
            Self::CompilerFailed { .. } => "compiler_failed",
            Self::BuildIdVerification { .. } => "build_id_verification",
            Self::StillStaleAfterRebuild { .. } => "still_stale_after_rebuild",
            Self::InvalidRequest(_) => "invalid_request",
            Self::Io { .. } => "io",
        }
    }
}

impl fmt::Display for HostBinaryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoHostSources { host_dir, detail } => {
                write!(f, "no host sources: {host_dir} {detail}")
            }
            Self::MissingSources { host_dir, missing } => {
                write!(f, "{host_dir} is missing {}", missing.join(", "))
            }
            Self::StaleHost { problem, .. } => write!(
                f,
                "{problem}; unset {NO_REBUILD_ENV} (or rebuild with `psiv-oracle build`) to let a launcher do it"
            ),
            Self::CompilerSpawn { compiler, source } => {
                write!(f, "{compiler} could not be started: {source}")
            }
            Self::CompilerFailed {
                compiler,
                status,
                stderr,
            } => {
                if stderr.is_empty() {
                    write!(f, "{compiler} exited {status}")
                } else {
                    write!(f, "{compiler} exited {status}:\n{stderr}")
                }
            }
            Self::BuildIdVerification {
                binary,
                reported,
                expected,
            } => {
                let got = reported.as_deref().unwrap_or("None");
                write!(
                    f,
                    "{binary} reports build id {got} instead of the {expected} it was compiled with"
                )
            }
            Self::StillStaleAfterRebuild { binary, expected } => write!(
                f,
                "{binary} still does not report the fingerprint of the host sources ({expected}) after a rebuild"
            ),
            Self::InvalidRequest(message) => f.write_str(message),
            Self::Io { context, source } => write!(f, "{context}: {source}"),
        }
    }
}

impl std::error::Error for HostBinaryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::CompilerSpawn { source, .. } | Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
