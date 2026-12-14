//! Compiling and atomically staging the headless oracle host binary.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use super::ensure::reported_build_id;
use super::error::HostBinaryError;
use super::fingerprint::{SourceFingerprint, display_path, source_fingerprint_with_root};
use super::{BUILD_ID_DEFINE, HostConfig};

/// The headless host's translation units, in link order.
pub const SOURCES: [&str; 10] = [
    "psiv_oracle.c",
    "core_options.c",
    "frame_dump.c",
    "ram_patch.c",
    "ram_dump.c",
    "core_vdp.c",
    "rng_trace.c",
    "pc_trace.c",
    "state_dump.c",
    "tape.c",
];

/// Default C compiler executable name.
pub const DEFAULT_CC: &str = "gcc";

/// Compiler flags for building the headless host.
pub const CFLAGS: [&str; 3] = ["-O2", "-Wall", "-Wextra"];

/// Linker libraries for building the headless host.
pub const LDLIBS: [&str; 1] = ["-ldl"];

static STAGE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A single argv-only compiler invocation with no shell interpolation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileCommand {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

impl CompileCommand {
    /// Convert this command into an argv-based [`Command`] without shell
    /// interpretation.
    #[must_use]
    pub fn to_command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        command
    }

    /// Full argument vector starting with the compiler executable.
    #[must_use]
    pub fn argv(&self) -> Vec<OsString> {
        let mut out = Vec::with_capacity(1 + self.args.len());
        out.push(self.program.as_os_str().to_os_string());
        out.extend(self.args.iter().cloned());
        out
    }
}

/// Build output produced by [`build`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostBuild {
    pub binary: PathBuf,
    pub fingerprint: SourceFingerprint,
    pub source_count: usize,
}

impl HostBuild {
    /// One-line build summary.
    #[must_use]
    pub fn summary(&self, repo_root: Option<&Path>) -> String {
        format!(
            "host built: {} build-id {} ({} sources)",
            display_path(&self.binary, repo_root),
            self.fingerprint,
            self.source_count
        )
    }
}

/// Construct the compiler argv for building `binary` from `host_dir` with
/// `fingerprint` embedded as `-DPSIV_ORACLE_BUILD_ID="<fingerprint>"`.
#[must_use]
pub fn compile_command(
    binary: &Path,
    host_dir: &Path,
    fingerprint: &SourceFingerprint,
    cc: &Path,
) -> CompileCommand {
    let mut args = Vec::with_capacity(CFLAGS.len() + 3 + SOURCES.len() + LDLIBS.len());
    for flag in CFLAGS {
        args.push(OsString::from(flag));
    }
    args.push(OsString::from(format!(
        "-D{BUILD_ID_DEFINE}=\"{fingerprint}\""
    )));
    args.push(OsString::from("-o"));
    args.push(binary.as_os_str().to_os_string());
    for source in SOURCES {
        args.push(host_dir.join(source).into_os_string());
    }
    for lib in LDLIBS {
        args.push(OsString::from(lib));
    }
    CompileCommand {
        program: cc.to_path_buf(),
        args,
    }
}

struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn path(&self) -> &Path {
        self.path.as_deref().expect("guard still armed")
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn staging_path(binary: &Path) -> Result<PathBuf, HostBinaryError> {
    let file_name = binary.file_name().ok_or_else(|| {
        HostBinaryError::InvalidRequest(format!(
            "target binary path has no file name: {}",
            binary.display()
        ))
    })?;
    let mut temp_name = OsString::from(".");
    temp_name.push(file_name);
    let seq = STAGE_COUNTER.fetch_add(1, Ordering::Relaxed);
    temp_name.push(format!(".{}.{seq}.tmp", std::process::id()));
    // The Windows loader and linkers expect the executable suffix even
    // while the candidate is still staged and being probed.
    temp_name.push(std::env::consts::EXE_SUFFIX);
    let parent = binary
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok(parent.join(temp_name))
}

/// Compile the headless host into a staging file beside `config.binary`,
/// verify its `--build-id` matches the source fingerprint, and atomically
/// rename it into place.
pub fn build(config: &HostConfig) -> Result<HostBuild, HostBinaryError> {
    let root = config.repo_root.as_deref();
    let fingerprint = source_fingerprint_with_root(&config.host_dir, root)?;
    let missing: Vec<String> = SOURCES
        .iter()
        .filter(|name| !config.host_dir.join(name).is_file())
        .map(|name| (*name).to_owned())
        .collect();
    if !missing.is_empty() {
        return Err(HostBinaryError::MissingSources {
            host_dir: display_path(&config.host_dir, root),
            missing,
        });
    }

    if let Some(parent) = config.binary.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|source| HostBinaryError::Io {
            context: format!("creating parent directory {}", display_path(parent, root)),
            source,
        })?;
    }

    let mut staged = TempFileGuard::new(staging_path(&config.binary)?);
    let cmd = compile_command(staged.path(), &config.host_dir, &fingerprint, &config.cc);
    let compiler_display = config.cc.display().to_string();
    let output = cmd
        .to_command()
        .output()
        .map_err(|source| HostBinaryError::CompilerSpawn {
            compiler: compiler_display.clone(),
            source,
        })?;
    if !output.status.success() {
        let status = output
            .status
            .code()
            .map_or_else(|| output.status.to_string(), |code| code.to_string());
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(HostBinaryError::CompilerFailed {
            compiler: compiler_display,
            status,
            stderr,
        });
    }

    let reported = reported_build_id(staged.path());
    if reported.as_deref() != Some(fingerprint.as_str()) {
        return Err(HostBinaryError::BuildIdVerification {
            binary: display_path(&config.binary, root),
            reported,
            expected: fingerprint,
        });
    }

    fs::rename(staged.path(), &config.binary).map_err(|source| HostBinaryError::Io {
        context: format!(
            "installing staged host binary to {}",
            display_path(&config.binary, root)
        ),
        source,
    })?;
    staged.disarm();

    Ok(HostBuild {
        binary: config.binary.clone(),
        fingerprint,
        source_count: SOURCES.len(),
    })
}
