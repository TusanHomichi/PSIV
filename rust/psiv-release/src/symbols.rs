//! ELF build-id, separate debug symbols, and crash-artifact helpers for releases.

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt::{self, Display};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{CmdSpec, ReleaseError, Runner, json_pretty_line, sha256_file};

pub const ELF_MAGIC: [u8; 4] = *b"\x7fELF";
pub const BUILD_SYMBOLS_FILE: &str = "build-symbols.json";
pub const EXPORT_METADATA_FILE: &str = "export-metadata.json";
pub const FAILURE_REPORT_FILE: &str = "failure.json";

/// Error when extracting or verifying ELF symbols or staging crash directories.
#[derive(Debug, Clone)]
pub struct SymbolError(pub String);

impl Display for SymbolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for SymbolError {}

impl From<SymbolError> for ReleaseError {
    fn from(err: SymbolError) -> Self {
        Self(err.0)
    }
}

impl From<std::io::Error> for SymbolError {
    fn from(err: std::io::Error) -> Self {
        Self(err.to_string())
    }
}

impl From<ReleaseError> for SymbolError {
    fn from(err: ReleaseError) -> Self {
        Self(err.0)
    }
}

/// One sidecar file entry recorded in `export-metadata.json` or `failure.json`.
#[derive(Debug, Clone, Serialize)]
pub struct SidecarEntry {
    pub file: String,
    pub sha256: String,
}

#[derive(Serialize)]
struct BinarySymbolEntry {
    build_id: String,
    debug_file: String,
    debug_sha256: String,
    file: String,
    sha256: String,
}

#[derive(Serialize)]
struct BuildSymbolsManifest {
    binaries: std::collections::BTreeMap<String, BinarySymbolEntry>,
}

fn file_name_str(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

fn extract_build_id(stdout: &str) -> Option<String> {
    let idx = stdout.find("Build ID:")?;
    let rest = stdout[idx + "Build ID:".len()..].trim_start();
    let hex: String = rest
        .chars()
        .take_while(char::is_ascii_hexdigit)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if hex.is_empty() { None } else { Some(hex) }
}

/// Read the ELF GNU build-id hex string of `path` using `readelf`.
pub fn read_build_id(path: &Path, runner: Runner<'_>) -> Result<String, SymbolError> {
    let spec = CmdSpec::new(
        "readelf",
        ["--notes", "--wide", path.to_string_lossy().as_ref()],
    );
    let result = runner(&spec)?;
    extract_build_id(&result.stdout).ok_or_else(|| {
        SymbolError(format!(
            "{}: missing ELF GNU build-id (.note.gnu.build-id)",
            file_name_str(path)
        ))
    })
}

/// Best-effort ELF GNU build-id for metadata; `None` when non-ELF or unreadable.
pub fn try_read_build_id(path: &Path, runner: Runner<'_>) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut magic = [0_u8; 4];
    file.read_exact(&mut magic).ok()?;
    if magic != ELF_MAGIC {
        return None;
    }
    read_build_id(path, runner).ok()
}

/// Parse section names reported by `readelf --section-headers --wide`.
pub fn read_elf_sections(path: &Path, runner: Runner<'_>) -> Result<BTreeSet<String>, SymbolError> {
    let spec = CmdSpec::new(
        "readelf",
        [
            "--section-headers",
            "--wide",
            path.to_string_lossy().as_ref(),
        ],
    );
    let result = runner(&spec)?;
    let mut sections = BTreeSet::new();
    for line in result.stdout.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with('[') {
            continue;
        }
        let Some((_, after_bracket)) = trimmed.split_once(']') else {
            continue;
        };
        let after_num = trimmed[1..].split(']').next().unwrap_or("").trim();
        if !after_num.chars().all(|c| c.is_ascii_digit()) || after_num.is_empty() {
            continue;
        }
        if let Some(name) = after_bracket.split_whitespace().next() {
            sections.insert(name.to_owned());
        }
    }
    Ok(sections)
}

/// Extract `<binary>.debug` beside each Linux binary, strip debug sections, and write `build-symbols.json`.
pub fn split_linux_symbols(
    paths: &[PathBuf],
    out: Option<&Path>,
    runner: Runner<'_>,
) -> Result<(Vec<PathBuf>, PathBuf), SymbolError> {
    if paths.is_empty() {
        return Err(SymbolError(
            "no Linux binaries provided for symbol extraction".to_owned(),
        ));
    }
    let out_dir = out
        .or_else(|| paths[0].parent())
        .ok_or_else(|| SymbolError("cannot determine symbol output directory".to_owned()))?;
    fs::create_dir_all(out_dir)?;

    let mut debug_paths = Vec::with_capacity(paths.len());
    let mut binaries = std::collections::BTreeMap::new();

    for binary in paths {
        let name = file_name_str(binary);
        let build_id = read_build_id(binary, runner)?;
        let sections = read_elf_sections(binary, runner)?;
        if !sections.contains(".debug_line") {
            return Err(SymbolError(format!(
                "{name}: missing DWARF debug symbols (.debug_line)"
            )));
        }

        let debug_name = format!("{name}.debug");
        let debug_path = out_dir.join(&debug_name);
        if debug_path.exists() {
            fs::remove_file(&debug_path)?;
        }

        runner(&CmdSpec::new(
            "objcopy",
            [
                "--only-keep-debug",
                binary.to_string_lossy().as_ref(),
                debug_path.to_string_lossy().as_ref(),
            ],
        ))?;
        #[cfg(unix)]
        if debug_path.is_file() {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&debug_path, fs::Permissions::from_mode(0o644))?;
        }
        runner(&CmdSpec::new(
            "objcopy",
            ["--strip-debug", binary.to_string_lossy().as_ref()],
        ))?;
        runner(&CmdSpec::new(
            "objcopy",
            [
                &format!("--add-gnu-debuglink={}", debug_path.display()),
                binary.to_string_lossy().as_ref(),
            ],
        ))?;

        let post_build_id = read_build_id(binary, runner)?;
        if post_build_id != build_id {
            return Err(SymbolError(format!(
                "{name}: build-id changed after stripping ({build_id} -> {post_build_id})"
            )));
        }
        let post_sections = read_elf_sections(binary, runner)?;
        if !post_sections.contains(".gnu_debuglink") {
            return Err(SymbolError(format!(
                "{name}: missing .gnu_debuglink after symbol split"
            )));
        }
        if post_sections.contains(".debug_line") {
            return Err(SymbolError(format!(
                "{name}: still contains .debug_line after stripping"
            )));
        }

        let debug_build_id = read_build_id(&debug_path, runner)?;
        if debug_build_id != build_id {
            return Err(SymbolError(format!(
                "{debug_name}: build-id {debug_build_id} does not match {name} ({build_id})"
            )));
        }
        let debug_sections = read_elf_sections(&debug_path, runner)?;
        if !debug_sections.contains(".debug_line") {
            return Err(SymbolError(format!(
                "{debug_name}: missing .debug_line in extracted debug file"
            )));
        }

        let bin_sha = if binary.is_file() {
            sha256_file(binary)?
        } else {
            String::new()
        };
        let dbg_sha = if debug_path.is_file() {
            sha256_file(&debug_path)?
        } else {
            String::new()
        };
        binaries.insert(
            name.clone(),
            BinarySymbolEntry {
                file: name,
                debug_file: debug_name,
                build_id,
                sha256: bin_sha,
                debug_sha256: dbg_sha,
            },
        );
        debug_paths.push(debug_path);
    }

    let manifest_path = out_dir.join(BUILD_SYMBOLS_FILE);
    fs::write(
        &manifest_path,
        json_pretty_line(&BuildSymbolsManifest { binaries })?,
    )?;
    Ok((debug_paths, manifest_path))
}

/// Copy `.debug` files and `build-symbols.json` from `source_dir` into `dest_dir`.
pub fn copy_sidecar_symbols(
    source_dir: &Path,
    dest_dir: &Path,
) -> Result<Vec<SidecarEntry>, SymbolError> {
    if !source_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut candidates: Vec<PathBuf> = fs::read_dir(source_dir)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path.file_name().is_some_and(|n| {
                    let s = n.to_string_lossy();
                    s.ends_with(".debug") || s == BUILD_SYMBOLS_FILE
                })
        })
        .collect();
    candidates.sort();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    fs::create_dir_all(dest_dir)?;
    let mut copied = Vec::with_capacity(candidates.len());
    for path in candidates {
        let name = file_name_str(&path);
        let target = dest_dir.join(&name);
        fs::copy(&path, &target)?;
        copied.push(SidecarEntry {
            file: name,
            sha256: sha256_file(&target)?,
        });
    }
    Ok(copied)
}

/// Unix signal name (such as `"SIGSEGV"`) for a negative return code, else `None`.
#[must_use]
pub fn signal_name(returncode: Option<i32>) -> Option<String> {
    let code = returncode?;
    if code >= 0 {
        return None;
    }
    let sig = -code;
    let known = match sig {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        7 => "SIGBUS",
        8 => "SIGFPE",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        14 => "SIGALRM",
        15 => "SIGTERM",
        _ => return Some(format!("SIG{sig}")),
    };
    Some(known.to_owned())
}

/// Absolutize `failure_dir` by canonicalizing existing parents while preserving the final leaf.
pub fn resolve_failure_target(failure_dir: &Path) -> Result<PathBuf, SymbolError> {
    let name = failure_dir
        .file_name()
        .ok_or_else(|| SymbolError(format!("invalid failure dir {}", failure_dir.display())))?;
    let parent = failure_dir.parent().unwrap_or_else(|| Path::new("."));
    let resolved_parent = if parent.as_os_str().is_empty() {
        std::env::current_dir()?.canonicalize()?
    } else if parent.exists() {
        parent.canonicalize()?
    } else if parent.is_absolute() {
        parent.to_path_buf()
    } else {
        std::env::current_dir()?.join(parent)
    };
    Ok(resolved_parent.join(name))
}

fn is_symlink_or_non_dir(target: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(target) else {
        return false;
    };
    meta.file_type().is_symlink() || !meta.is_dir()
}

/// Validate that `failure_dir` does not already hold files or non-directory paths.
pub fn validate_failure_dir(failure_dir: Option<&Path>) -> Result<Option<PathBuf>, SymbolError> {
    let Some(dir) = failure_dir else {
        return Ok(None);
    };
    let target = resolve_failure_target(dir)?;
    if is_symlink_or_non_dir(&target) {
        return Err(SymbolError(format!(
            "refusing to overwrite existing path {} with failure artifacts",
            target.display()
        )));
    }
    if target.is_dir() && fs::read_dir(&target)?.next().is_some() {
        return Err(SymbolError(format!(
            "refusing to overwrite non-empty failure directory {}",
            target.display()
        )));
    }
    Ok(Some(target))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), std::io::Error> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Keep `scratch` in place, or move it into `failure_dir` when requested.
pub fn move_failure_dir(
    scratch: &Path,
    failure_dir: Option<&Path>,
) -> Result<PathBuf, SymbolError> {
    let Some(dir) = failure_dir else {
        return Ok(scratch.to_path_buf());
    };
    let target = resolve_failure_target(dir)?;
    if is_symlink_or_non_dir(&target) {
        return Err(SymbolError(format!(
            "refusing to overwrite existing path {}; failure artifacts kept at {}",
            target.display(),
            scratch.display()
        )));
    }
    if target.is_dir() && fs::remove_dir(&target).is_err() {
        return Err(SymbolError(format!(
            "refusing to overwrite non-empty failure directory {}; failure artifacts kept at {}",
            target.display(),
            scratch.display()
        )));
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::rename(scratch, &target).is_err() {
        copy_dir_recursive(scratch, &target)?;
        fs::remove_dir_all(scratch)?;
    }
    Ok(target)
}
