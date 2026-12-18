//! Build, package, notice generation, and smoke testing for PSIV releases.

pub mod archive;
pub mod assemble;
pub mod bevy;
pub mod build;
pub mod godot;
pub mod linux_runtime;
pub mod notices;
pub mod prune;
pub mod smoke;
pub mod symbols;

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt::{self, Display, Write as _};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::{Digest, Sha256, Sha512};

/// Workspace package names shipped by a release.
pub const EXTENSION_PACKAGE: &str = "psiv-godot";
pub const BUILDER_PACKAGE: &str = "psiv-pack";

/// Archive paperwork mapped as `(archive_path, repo_relative_source)`.
pub const PAPERS: [(&str, &str); 2] = [
    ("README.txt", "docs/PLAYING.md"),
    ("LICENSE.txt", "LICENSE"),
];

/// macOS app bundle layout inside a release archive.
pub const APP: &str = "PSIV.app";
pub const APP_EXECUTABLE: &str = "PSIV.app/Contents/MacOS/PSIV";
pub const APP_BUILDER_DIRECTORY: &str = "PSIV.app/Contents/MacOS";
pub const APP_FILES: [&str; 7] = [
    "PSIV.app/Contents/Info.plist",
    "PSIV.app/Contents/PkgInfo",
    "PSIV.app/Contents/Resources/PSIV.pck",
    "PSIV.app/Contents/Resources/icon.icns",
    "PSIV.app/Contents/Resources/PrivacyInfo.xcprivacy",
    "PSIV.app/Contents/Frameworks/libpsiv_godot.dylib",
    "PSIV.app/Contents/_CodeSignature/CodeResources",
];

/// Smoke-test log markers (`rust/psiv-godot/src/pack_setup.rs` / `psiv-pack`).
pub const SETUP_SHOWN: &str = "pack setup: no usable runtime pack at ";
pub const BUILD_STARTED: &str = "pack setup: building ";
pub const NOT_THE_ROM: &str = "is not the US retail ROM PSIV builds from";
pub const LOGGED_ERROR: &str = "ERROR:";
pub const NOT_THE_ROM_NAME: &str = "not the game (portabilité).md";

pub const SMOKE_SETUP_FRAMES: &str = "120";
pub const SMOKE_REFUSAL_FRAMES: &str = "300";
pub const SMOKE_TIMEOUT_SECS: u64 = 180;
pub const SMOKE_DISPLAYS: [&str; 2] = ["headless", "xvfb"];
pub const SMOKE_RENDERING_DRIVERS: [&str; 2] = ["opengl3", "opengl3_es"];
pub const XVFB_SERVER_ARGS: &str = "-screen 0 640x480x24 -nolisten tcp";

pub const DOWNLOAD_TIMEOUT_SECS: u64 = 120;
pub const GLIBC_MAX: (u32, u32) = (2, 41);
pub const RECORDS_MARK: &str = "PSIV-GODOT-RECORDS ";

/// Error returned by release commands when a step fails.
#[derive(Debug, Clone)]
pub struct ReleaseError(pub String);

impl Display for ReleaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for ReleaseError {}

impl From<std::io::Error> for ReleaseError {
    fn from(error: std::io::Error) -> Self {
        Self(error.to_string())
    }
}

/// Supported release target platforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformId {
    Linux,
    Windows,
    MacOs,
}

/// Static configuration for one release target platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform {
    pub id: PlatformId,
    pub name: &'static str,
    pub targets: &'static [&'static str],
    pub library: &'static str,
    pub builder: &'static str,
    pub preset: &'static str,
    pub export: &'static str,
    pub template: &'static str,
    pub executable: &'static str,
    pub arch: &'static str,
    pub suffix: &'static str,
    pub rustflags: &'static [&'static str],
}

pub const LINUX: Platform = Platform {
    id: PlatformId::Linux,
    name: "linux",
    targets: &["x86_64-unknown-linux-gnu"],
    library: "libpsiv_godot.so",
    builder: "psiv-pack",
    preset: "Linux",
    export: "psiv.x86_64",
    template: "linux_release.x86_64",
    executable: "psiv.x86_64",
    arch: "x86_64",
    suffix: ".tar.gz",
    rustflags: &["-C", "link-arg=-Wl,--build-id=sha1"],
};

pub const WINDOWS: Platform = Platform {
    id: PlatformId::Windows,
    name: "windows",
    targets: &["x86_64-pc-windows-msvc"],
    library: "psiv_godot.dll",
    builder: "psiv-pack.exe",
    preset: "Windows",
    export: "PSIV.exe",
    template: "windows_release_x86_64.exe",
    executable: "PSIV.exe",
    arch: "x86_64",
    suffix: ".zip",
    rustflags: &["-C", "target-feature=+crt-static"],
};

pub const MACOS: Platform = Platform {
    id: PlatformId::MacOs,
    name: "macos",
    targets: &["aarch64-apple-darwin", "x86_64-apple-darwin"],
    library: "libpsiv_godot.dylib",
    builder: "psiv-pack",
    preset: "macOS",
    export: "PSIV.zip",
    template: "macos.zip",
    executable: APP_EXECUTABLE,
    arch: "universal",
    suffix: ".zip",
    rustflags: &[],
};

pub const PLATFORMS: [Platform; 3] = [LINUX, WINDOWS, MACOS];

/// Look up a release platform by CLI name (`linux`, `windows`, `macos`).
pub fn platform_by_name(name: &str) -> Result<&'static Platform, ReleaseError> {
    PLATFORMS
        .iter()
        .find(|p| p.name == name)
        .ok_or_else(|| ReleaseError(format!("unknown platform: {name}")))
}

impl Platform {
    /// Archive folder stem: `PSIV-<version>-<platform>-<arch>`.
    #[must_use]
    pub fn archive_name(&self, version: &str) -> String {
        format!("PSIV-{version}-{}-{}", self.name, self.arch)
    }

    /// Relative file paths expected below the archive's root folder.
    #[must_use]
    pub fn files(&self) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        for (name, _) in PAPERS {
            set.insert(name.to_owned());
        }
        for name in notices::FILES {
            set.insert(name.to_owned());
        }
        if self.id == PlatformId::MacOs {
            for name in APP_FILES {
                set.insert((*name).to_owned());
            }
            set.insert(APP_EXECUTABLE.to_owned());
            set.insert(format!("{APP_BUILDER_DIRECTORY}/{}", self.builder));
        } else {
            set.insert(self.executable.to_owned());
            set.insert(self.library.to_owned());
            set.insert(self.builder.to_owned());
        }
        set
    }

    /// Relative file paths inside the archive that must have executable permissions.
    #[must_use]
    pub fn programs(&self) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        match self.id {
            PlatformId::Windows => {}
            PlatformId::MacOs => {
                set.insert(APP_EXECUTABLE.to_owned());
                set.insert(format!("{APP_BUILDER_DIRECTORY}/{}", self.builder));
            }
            PlatformId::Linux => {
                set.insert(self.executable.to_owned());
                set.insert(self.builder.to_owned());
            }
        }
        set
    }
}

/// Command specification passed to [`Runner`] / [`CaptureRunner`].
#[derive(Debug, Clone)]
pub struct CmdSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Option<BTreeMap<String, String>>,
    pub cwd: Option<PathBuf>,
    pub timeout_secs: Option<u64>,
}

impl CmdSpec {
    #[must_use]
    pub fn new(
        program: impl Into<String>,
        args: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            env: None,
            cwd: None,
            timeout_secs: None,
        }
    }

    #[must_use]
    pub fn with_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.env = Some(env);
        self
    }

    #[must_use]
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    #[must_use]
    pub fn with_timeout(mut self, secs: u64) -> Self {
        self.timeout_secs = Some(secs);
        self
    }

    #[must_use]
    pub fn argv(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(1 + self.args.len());
        out.push(self.program.clone());
        out.extend(self.args.iter().cloned());
        out
    }
}

/// Captured exit status and output from a child command.
#[derive(Debug, Clone)]
pub struct CmdOutput {
    pub returncode: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Process launch failure before obtaining an exit status.
#[derive(Debug, Clone)]
pub enum ExecError {
    Spawn(String),
    Timeout,
}

impl Display for ExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(msg) => f.write_str(msg),
            Self::Timeout => f.write_str("timed out"),
        }
    }
}

/// Runner that executes a command and checks for exit code 0.
pub type Runner<'a> = &'a mut dyn FnMut(&CmdSpec) -> Result<CmdOutput, ReleaseError>;

/// Runner that captures output and return codes without turning non-zero exits into errors.
pub type CaptureRunner<'a> = &'a mut dyn FnMut(&CmdSpec) -> Result<CmdOutput, ExecError>;

#[cfg(unix)]
fn status_returncode(status: &std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    status.code().or_else(|| status.signal().map(|sig| -sig))
}

#[cfg(not(unix))]
fn status_returncode(status: &std::process::ExitStatus) -> Option<i32> {
    status.code()
}

/// Execute `spec` using `std::process::Command`, waiting up to `spec.timeout_secs` if set.
pub fn system_capture(spec: &CmdSpec) -> Result<CmdOutput, ExecError> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = &spec.cwd {
        cmd.current_dir(cwd);
    }
    if let Some(env) = &spec.env {
        cmd.env_clear();
        cmd.envs(env);
    }
    let mut child = cmd.spawn().map_err(|e| ExecError::Spawn(e.to_string()))?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let status = if let Some(limit) = spec.timeout_secs {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(limit);
        loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) if std::time::Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return Err(ExecError::Timeout);
                }
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(25)),
                Err(e) => return Err(ExecError::Spawn(e.to_string())),
            }
        }
    } else {
        child.wait().map_err(|e| ExecError::Spawn(e.to_string()))?
    };
    let stdout_bytes = out_thread.join().unwrap_or_default();
    let stderr_bytes = err_thread.join().unwrap_or_default();
    Ok(CmdOutput {
        returncode: status_returncode(&status),
        stdout: String::from_utf8_lossy(&stdout_bytes).into_owned(),
        stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
    })
}

/// Run `spec`, returning [`ReleaseError`] with trailing output lines when it fails.
pub fn system_run(spec: &CmdSpec) -> Result<CmdOutput, ReleaseError> {
    let result = system_capture(spec).map_err(|e| ReleaseError(e.to_string()))?;
    check_cmd_success(spec, result)
}

/// Verify exit code 0 on a [`CmdOutput`], formatting Python-matching failure output otherwise.
pub fn check_cmd_success(spec: &CmdSpec, result: CmdOutput) -> Result<CmdOutput, ReleaseError> {
    if result.returncode == Some(0) {
        return Ok(result);
    }
    let code_str = result
        .returncode
        .map_or_else(|| "unknown".to_owned(), |c| c.to_string());
    let argv = spec.argv();
    let head = argv[..argv.len().min(4)].join(" ");
    let combined = format!("{}{}", result.stdout, result.stderr);
    let trimmed = combined.trim();
    let all_lines: Vec<&str> = if trimmed.is_empty() {
        Vec::new()
    } else {
        trimmed.lines().collect()
    };
    let tail_start = all_lines.len().saturating_sub(40);
    Err(ReleaseError(format!(
        "{head} ... exited {code_str}:\n{}",
        all_lines[tail_start..].join("\n")
    )))
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn hash_file<D: Digest>(path: &Path) -> Result<String, ReleaseError> {
    let mut file = File::open(path)?;
    let mut hasher = D::new();
    let mut buf = vec![0_u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_digest(&hasher.finalize()))
}

/// Lowercase hex SHA-256 of `path`.
pub fn sha256_file(path: &Path) -> Result<String, ReleaseError> {
    hash_file::<Sha256>(path)
}

/// Lowercase hex SHA-512 of `path`.
pub fn sha512_file(path: &Path) -> Result<String, ReleaseError> {
    hash_file::<Sha512>(path)
}

/// Serialize JSON identically to Python's `json.dumps(..., indent=2, sort_keys=True) + "\n"`.
pub fn json_pretty_line<T: serde::Serialize>(value: &T) -> Result<String, ReleaseError> {
    let mut text = serde_json::to_string_pretty(value)
        .map_err(|e| ReleaseError(format!("cannot serialize JSON: {e}")))?;
    text.push('\n');
    Ok(text)
}

/// Set or unset executable mode bits cross-platform (no-op on non-Unix).
pub fn set_executable(path: &Path, executable: bool) -> Result<(), ReleaseError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::metadata(path)?.permissions();
        let mode = perms.mode();
        let updated = if executable {
            mode | 0o111
        } else {
            mode & !0o111
        };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(updated))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, executable);
    }
    Ok(())
}

/// Whether `path` currently exists and is executable (or a regular file on non-Unix).
#[must_use]
pub fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Current host OS identifier matching Python `sys.platform` checks (`"linux"`, `"macos"`, etc.).
#[must_use]
pub const fn host_is_linux() -> bool {
    cfg!(target_os = "linux")
}

/// Path to `rust/psiv-release/godot_records.gd`.
#[must_use]
pub fn godot_records_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("godot_records.gd")
}

/// Check that Linux release flags keep `-Wl,--build-id=` and Cargo `[profile.release]` does not strip.
#[must_use]
pub fn release_profile_symbol_problems(
    manifest_toml: &str,
    linux_rustflags: &[&str],
) -> Vec<String> {
    let mut problems = Vec::new();
    let joined = linux_rustflags.join(" ");
    if !joined.contains("-Wl,--build-id=") {
        problems.push("Linux release rustflags must pass -Wl,--build-id=".to_owned());
    }
    let mut in_profile_release = false;
    for raw_line in manifest_toml.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_profile_release = line.trim_matches(['[', ']']).trim() == "profile.release";
            continue;
        }
        if in_profile_release
            && let Some((key, val)) = line.split_once('=')
            && key.trim() == "strip"
        {
            let v = val.trim();
            if v != "false" && v != "\"none\"" {
                problems.push(format!("[profile.release] must not set strip = {v}"));
            }
        }
    }
    problems
}

/// Check that `flake.nix` configures Mesa EGL vendor dirs, runtime env metadata, and EGL check.
#[must_use]
pub fn flake_egl_runtime_problems(flake_text: &str) -> Vec<String> {
    let checks = [
        (
            "--set __EGL_VENDOR_LIBRARY_DIRS",
            "godot wrapper must set __EGL_VENDOR_LIBRARY_DIRS",
        ),
        (
            "godot-runtime-env.json",
            "flake must emit godot-runtime-env.json",
        ),
        (
            "PSIV_LINUX_RUNTIME_ENV",
            "devShell must export PSIV_LINUX_RUNTIME_ENV",
        ),
        (
            "--rendering-driver opengl3_es",
            "godot-gl check must exercise EGL (opengl3_es)",
        ),
        (
            "EGL_EXT_platform_base not found",
            "godot-gl check must reject missing EGL vendor ICDs",
        ),
    ];
    checks
        .into_iter()
        .filter(|(needle, _)| !flake_text.contains(needle))
        .map(|(_, label)| label.to_owned())
        .collect()
}
