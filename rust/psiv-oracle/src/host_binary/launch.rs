//! Safe typed launch APIs for certification and ending verification callers.
//!
//! Callers construct typed requests and obtain a [`HostInvocation`] whose
//! executable came from [`super::ensure`] and whose arguments are passed as an
//! explicit `argv` vector with no shell interpolation.

use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use super::ensure::{HostBinary, ensure};
use super::error::HostBinaryError;
use super::fingerprint::SourceFingerprint;
use super::{DEFAULT_CORE_REL, DEFAULT_RAM_MAP_REL, DEFAULT_ROM_NAME, HostConfig};

const DEV_NULL: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// Validated `--ram-patch` specification (`<frame>:<68000-hex-address>:<hex-bytes>`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RamPatchSpec {
    frame: u64,
    address: u32,
    raw: String,
}

impl RamPatchSpec {
    /// Parse and validate `<frame>:<hex-address>:<even-hex-bytes>`.
    pub fn parse(spec: impl AsRef<str>) -> Result<Self, HostBinaryError> {
        let raw = spec.as_ref();
        let mut parts = raw.split(':');
        let (Some(frame_str), Some(addr_str), Some(bytes_str), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(HostBinaryError::InvalidRequest(format!(
                "invalid --ram-patch {raw:?}: expected <frame>:<68000-address>:<hex-bytes>"
            )));
        };
        if frame_str.is_empty() || !frame_str.bytes().all(|b| b.is_ascii_digit()) {
            return Err(HostBinaryError::InvalidRequest(format!(
                "invalid --ram-patch frame in {raw:?}"
            )));
        }
        let frame = frame_str.parse::<u64>().map_err(|_| {
            HostBinaryError::InvalidRequest(format!("--ram-patch frame overflow in {raw:?}"))
        })?;
        if addr_str.is_empty()
            || addr_str.len() > 8
            || !addr_str.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(HostBinaryError::InvalidRequest(format!(
                "invalid --ram-patch address in {raw:?}"
            )));
        }
        let address = u32::from_str_radix(addr_str, 16).map_err(|_| {
            HostBinaryError::InvalidRequest(format!("invalid --ram-patch address in {raw:?}"))
        })?;
        if bytes_str.is_empty()
            || !bytes_str.len().is_multiple_of(2)
            || !bytes_str.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(HostBinaryError::InvalidRequest(format!(
                "invalid --ram-patch hex bytes in {raw:?}"
            )));
        }
        Ok(Self {
            frame,
            address,
            raw: raw.to_owned(),
        })
    }

    /// Frame number on which the patch is applied.
    #[must_use]
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// 68000 target address parsed from hex.
    #[must_use]
    pub fn address(&self) -> u32 {
        self.address
    }

    /// Original wire string passed to `--ram-patch`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }
}

/// Verified, argv-only invocation of the headless oracle host binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostInvocation {
    program: PathBuf,
    args: Vec<OsString>,
    build_id: SourceFingerprint,
}

impl HostInvocation {
    /// Host executable path.
    #[must_use]
    pub fn program(&self) -> &Path {
        &self.program
    }

    /// Exact argument vector passed without shell interpolation.
    #[must_use]
    pub fn args(&self) -> &[OsString] {
        &self.args
    }

    /// Source fingerprint verified on the host executable.
    #[must_use]
    pub fn build_id(&self) -> &SourceFingerprint {
        &self.build_id
    }

    /// Build a [`Command`] from `program` and `args`.
    #[must_use]
    pub fn to_command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        command
    }

    /// Run the invocation directly, capturing combined stdout and stderr into
    /// `log_path` (matching `tools/certify.py` and `tools/ending_verify.py`).
    pub fn run_to_log(&self, log_path: &Path) -> Result<ExitStatus, HostBinaryError> {
        if let Some(parent) = log_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|source| HostBinaryError::Io {
                context: format!("creating log directory {}", parent.display()),
                source,
            })?;
        }
        let stdout_file = File::create(log_path).map_err(|source| HostBinaryError::Io {
            context: format!("creating log file {}", log_path.display()),
            source,
        })?;
        let stderr_file = stdout_file
            .try_clone()
            .map_err(|source| HostBinaryError::Io {
                context: format!("cloning log handle {}", log_path.display()),
                source,
            })?;
        self.to_command()
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file))
            .status()
            .map_err(|source| HostBinaryError::Io {
                context: format!("running host binary {}", self.program.display()),
                source,
            })
    }
}

/// Typed frame-dump request accepted by [`HostBinary::prepare_frame_dump`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameDumpRequest {
    pub core: PathBuf,
    pub rom: PathBuf,
    pub ram_map: PathBuf,
    pub tape: PathBuf,
    pub out_csv: PathBuf,
    pub frames: Vec<u64>,
    pub dump_frames_dir: PathBuf,
    pub ram_patches: Vec<RamPatchSpec>,
    pub groups: Option<String>,
    pub rng_trace: Option<PathBuf>,
}

impl FrameDumpRequest {
    pub(crate) fn build_invocation(
        &self,
        host: &HostBinary,
    ) -> Result<HostInvocation, HostBinaryError> {
        if self.frames.is_empty() {
            return Err(HostBinaryError::InvalidRequest(
                "frame dump request requires at least one frame".to_owned(),
            ));
        }
        for (label, path) in [
            ("core", &self.core),
            ("rom", &self.rom),
            ("ram_map", &self.ram_map),
            ("tape", &self.tape),
            ("out_csv", &self.out_csv),
            ("dump_frames_dir", &self.dump_frames_dir),
        ] {
            if path.as_os_str().is_empty() {
                return Err(HostBinaryError::InvalidRequest(format!(
                    "frame dump request has empty {label} path"
                )));
            }
        }

        let frames_csv = self
            .frames
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(",");

        let mut args: Vec<OsString> = vec![
            OsString::from("--core"),
            self.core.as_os_str().to_os_string(),
            OsString::from("--rom"),
            self.rom.as_os_str().to_os_string(),
            OsString::from("--map"),
            self.ram_map.as_os_str().to_os_string(),
            OsString::from("--tape"),
            self.tape.as_os_str().to_os_string(),
        ];
        if let Some(groups) = &self.groups {
            if groups.trim().is_empty() {
                return Err(HostBinaryError::InvalidRequest(
                    "frame dump request has empty --groups value".to_owned(),
                ));
            }
            args.push(OsString::from("--groups"));
            args.push(OsString::from(groups));
        }
        if let Some(trace) = &self.rng_trace {
            if trace.as_os_str().is_empty() {
                return Err(HostBinaryError::InvalidRequest(
                    "frame dump request has empty --rng-trace path".to_owned(),
                ));
            }
            args.push(OsString::from("--rng-trace"));
            args.push(trace.as_os_str().to_os_string());
        }
        args.extend([
            OsString::from("--out"),
            self.out_csv.as_os_str().to_os_string(),
            OsString::from("--dump-frames"),
            OsString::from(frames_csv),
            OsString::from("--dump-frames-dir"),
            self.dump_frames_dir.as_os_str().to_os_string(),
        ]);
        for patch in &self.ram_patches {
            args.push(OsString::from("--ram-patch"));
            args.push(OsString::from(patch.as_str()));
        }

        Ok(HostInvocation {
            program: host.path().to_path_buf(),
            args,
            build_id: host.build_id().clone(),
        })
    }
}

/// Typed oracle frame regeneration request matching `tools/certify.py`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertifyFrameDump {
    pub repo_root: PathBuf,
    pub rom: PathBuf,
    pub tape: PathBuf,
    pub frames: Vec<u64>,
    pub out_dir: PathBuf,
    pub ram_patches: Vec<RamPatchSpec>,
}

impl CertifyFrameDump {
    /// Construct a certify regeneration request using the repository's default
    /// core, ROM name, and RAM map.
    #[must_use]
    pub fn new(
        repo_root: impl AsRef<Path>,
        tape: impl AsRef<Path>,
        frames: Vec<u64>,
        out_dir: impl AsRef<Path>,
        ram_patches: Vec<RamPatchSpec>,
    ) -> Self {
        let repo_root = repo_root.as_ref().to_path_buf();
        let rom = repo_root.join(DEFAULT_ROM_NAME);
        Self {
            repo_root,
            rom,
            tape: tape.as_ref().to_path_buf(),
            frames,
            out_dir: out_dir.as_ref().to_path_buf(),
            ram_patches,
        }
    }

    /// Override the ROM path for this request.
    #[must_use]
    pub fn with_rom(mut self, rom: impl AsRef<Path>) -> Self {
        self.rom = rom.as_ref().to_path_buf();
        self
    }

    /// Lower to the shared [`FrameDumpRequest`].
    #[must_use]
    pub fn to_frame_dump_request(&self) -> FrameDumpRequest {
        FrameDumpRequest {
            core: self.repo_root.join(DEFAULT_CORE_REL),
            rom: self.rom.clone(),
            ram_map: self.repo_root.join(DEFAULT_RAM_MAP_REL),
            tape: self.tape.clone(),
            out_csv: PathBuf::from(DEV_NULL),
            frames: self.frames.clone(),
            dump_frames_dir: self.out_dir.clone(),
            ram_patches: self.ram_patches.clone(),
            groups: None,
            rng_trace: None,
        }
    }
}

/// Typed ending-scene oracle verification request matching `tools/ending_verify.py`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndingVerifyFrameDump {
    pub repo_root: PathBuf,
    pub rom: PathBuf,
    pub tape: PathBuf,
    pub frames: Vec<u64>,
    pub oracle_dir: PathBuf,
    pub ram_patches: Vec<RamPatchSpec>,
}

impl EndingVerifyFrameDump {
    /// Construct an ending-verification oracle dump request using the
    /// repository's default core, ROM name, and RAM map.
    #[must_use]
    pub fn new(
        repo_root: impl AsRef<Path>,
        tape: impl AsRef<Path>,
        frames: Vec<u64>,
        oracle_dir: impl AsRef<Path>,
        ram_patches: Vec<RamPatchSpec>,
    ) -> Self {
        let repo_root = repo_root.as_ref().to_path_buf();
        let rom = repo_root.join(DEFAULT_ROM_NAME);
        Self {
            repo_root,
            rom,
            tape: tape.as_ref().to_path_buf(),
            frames,
            oracle_dir: oracle_dir.as_ref().to_path_buf(),
            ram_patches,
        }
    }

    /// Override the ROM path for this request.
    #[must_use]
    pub fn with_rom(mut self, rom: impl AsRef<Path>) -> Self {
        self.rom = rom.as_ref().to_path_buf();
        self
    }

    /// Lower to the shared [`FrameDumpRequest`].
    #[must_use]
    pub fn to_frame_dump_request(&self) -> FrameDumpRequest {
        FrameDumpRequest {
            core: self.repo_root.join(DEFAULT_CORE_REL),
            rom: self.rom.clone(),
            ram_map: self.repo_root.join(DEFAULT_RAM_MAP_REL),
            tape: self.tape.clone(),
            out_csv: PathBuf::from(DEV_NULL),
            frames: self.frames.clone(),
            dump_frames_dir: self.oracle_dir.clone(),
            ram_patches: self.ram_patches.clone(),
            groups: None,
            rng_trace: None,
        }
    }
}

/// Ensure the oracle host binary is current and build a safe certify frame-dump
/// invocation.
pub fn prepare_certify_frame_dump(
    config: &HostConfig,
    request: &CertifyFrameDump,
) -> Result<HostInvocation, HostBinaryError> {
    let host = ensure(config)?;
    host.prepare_frame_dump(&request.to_frame_dump_request())
}

/// Ensure the oracle host binary is current and build a safe ending-verification
/// frame-dump invocation.
pub fn prepare_ending_verify_frame_dump(
    config: &HostConfig,
    request: &EndingVerifyFrameDump,
) -> Result<HostInvocation, HostBinaryError> {
    let host = ensure(config)?;
    host.prepare_frame_dump(&request.to_frame_dump_request())
}
