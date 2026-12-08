//! Configure Linux Mesa/GLX/EGL/nix-ld runtime env for exported PSIV binaries.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Map, Value};

use crate::{godot, host_is_linux};

/// Environment variable set by `flake.nix` pointing to `godot-runtime-env.json`.
pub const RUNTIME_ENV_VAR: &str = "PSIV_LINUX_RUNTIME_ENV";

/// Standard locations where libglvnd looks for EGL vendor ICD JSON files.
pub const DEFAULT_SYSTEM_EGL_DIRS: [&str; 3] = [
    "/etc/glvnd/egl_vendor.d",
    "/usr/share/glvnd/egl_vendor.d",
    "/run/opengl-driver/share/glvnd/egl_vendor.d",
];

/// Runtime environment keys recorded in smoke `failure.json` diagnostics.
pub const DIAGNOSTIC_ENV_KEYS: [&str; 8] = [
    "DISPLAY",
    "LD_LIBRARY_PATH",
    "LIBGL_DRIVERS_PATH",
    "LIBGL_ALWAYS_SOFTWARE",
    "__GLX_VENDOR_LIBRARY_NAME",
    "__EGL_VENDOR_LIBRARY_DIRS",
    "__EGL_VENDOR_LIBRARY_FILENAMES",
    "NIX_LD",
];

/// Testable options overriding host discovery for [`apply_linux_runtime_env`].
#[derive(Debug, Default, Clone)]
pub struct LinuxRuntimeOptions {
    pub source_env: Option<BTreeMap<String, String>>,
    pub system_egl_dirs: Option<Vec<PathBuf>>,
    pub runtime_env_file: Option<PathBuf>,
    pub is_linux: Option<bool>,
}

fn split_paths(value: Option<&str>) -> Vec<String> {
    let Some(text) = value else {
        return Vec::new();
    };
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    for (idx, &byte) in bytes.iter().enumerate() {
        if byte != b':' {
            continue;
        }
        // Keep Windows drive-letter prefixes (`C:\...` or `\\?\C:\...`) intact
        // so cross-platform unit tests passing Windows scratch paths do not
        // split the drive letter from the path.
        let is_drive_colon = ((idx == start + 1 && bytes[start].is_ascii_alphabetic())
            || (idx == start + 5
                && text[start..].starts_with(r"\\?\")
                && bytes[start + 4].is_ascii_alphabetic()))
            && bytes.get(idx + 1) == Some(&b'\\');
        if is_drive_colon {
            continue;
        }
        if idx > start {
            parts.push(text[start..idx].to_owned());
        }
        start = idx + 1;
    }
    if start < text.len() {
        parts.push(text[start..].to_owned());
    }
    parts
}

fn prepend_colon_paths(preferred: &str, existing: Option<&str>) -> String {
    let mut merged = Vec::new();
    let mut seen = BTreeSet::new();
    for part in split_paths(Some(preferred))
        .into_iter()
        .chain(split_paths(existing))
    {
        if seen.insert(part.clone()) {
            merged.push(part);
        }
    }
    merged.join(":")
}

fn has_json_files(directory: &Path) -> bool {
    let Ok(entries) = fs::read_dir(directory) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let p = entry.path();
        p.is_file() && p.extension().is_some_and(|ext| ext == "json")
    })
}

fn has_dri_drivers(directory: &Path) -> bool {
    let Ok(entries) = fs::read_dir(directory) else {
        return false;
    };
    entries
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().ends_with("_dri.so"))
}

fn derive_egl_vendor_dirs(env: &BTreeMap<String, String>) -> Vec<String> {
    let mut candidates = Vec::new();
    for dri_dir in split_paths(env.get("LIBGL_DRIVERS_PATH").map(String::as_str)) {
        if let Some(prefix) = Path::new(&dri_dir).parent().and_then(Path::parent) {
            candidates.push(prefix.join("share").join("glvnd").join("egl_vendor.d"));
        }
    }
    for lib_dir in split_paths(env.get("LD_LIBRARY_PATH").map(String::as_str)) {
        if let Some(prefix) = Path::new(&lib_dir).parent() {
            candidates.push(prefix.join("share").join("glvnd").join("egl_vendor.d"));
        }
    }
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    for candidate in candidates {
        let text = candidate.to_string_lossy().into_owned();
        if has_json_files(&candidate) && seen.insert(text.clone()) {
            found.push(text);
        }
    }
    found
}

fn derive_dri_dirs(env: &BTreeMap<String, String>) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    for lib_dir in split_paths(env.get("LD_LIBRARY_PATH").map(String::as_str)) {
        let candidate = Path::new(&lib_dir).join("dri");
        let text = candidate.to_string_lossy().into_owned();
        if has_dri_drivers(&candidate) && seen.insert(text.clone()) {
            found.push(text);
        }
    }
    found
}

fn load_runtime_env_file(path: Option<&Path>) -> BTreeMap<String, String> {
    let Some(path) = path.filter(|p| p.is_file()) else {
        return BTreeMap::new();
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) else {
        return BTreeMap::new();
    };
    obj.into_iter()
        .filter_map(|(k, v)| match v {
            Value::String(s) if !s.is_empty() => Some((k, s)),
            _ => None,
        })
        .collect()
}

/// Locate `godot-runtime-env.json` via `PSIV_LINUX_RUNTIME_ENV` or sibling flake wrapper.
#[must_use]
pub fn discover_runtime_env_file(source_env: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Some(named) = source_env.get(RUNTIME_ENV_VAR).map(|s| s.trim())
        && !named.is_empty()
    {
        let candidate = PathBuf::from(named);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if host_is_linux() {
        return godot::linux_runtime_env_file(source_env);
    }
    None
}

fn non_empty(env: &BTreeMap<String, String>, key: &str) -> bool {
    env.get(key).is_some_and(|v| !v.is_empty())
}

/// Return a copy of `env` with Nix/Mesa GLX and EGL runtime settings on Linux.
#[must_use]
pub fn apply_linux_runtime_env(
    env: &BTreeMap<String, String>,
    options: &LinuxRuntimeOptions,
) -> BTreeMap<String, String> {
    let mut result = env.clone();
    let is_linux = options.is_linux.unwrap_or_else(host_is_linux);
    if !is_linux {
        return result;
    }
    let lookup_env = options.source_env.as_ref().unwrap_or(env);
    let spec_path = options
        .runtime_env_file
        .clone()
        .or_else(|| discover_runtime_env_file(lookup_env));
    let spec = load_runtime_env_file(spec_path.as_deref());

    if !spec.is_empty() {
        if let Some(ld) = spec.get("LD_LIBRARY_PATH") {
            let merged = prepend_colon_paths(ld, result.get("LD_LIBRARY_PATH").map(String::as_str));
            result.insert("LD_LIBRARY_PATH".to_owned(), merged);
        }
        for key in ["LIBGL_DRIVERS_PATH", "__GLX_VENDOR_LIBRARY_NAME"] {
            if let Some(val) = spec.get(key)
                && !non_empty(&result, key)
            {
                result.insert(key.to_owned(), val.clone());
            }
        }
        if let Some(nix_ld) = spec.get("NIX_LD")
            && non_empty(&result, "NIX_LD")
            && Path::new(nix_ld).is_file()
        {
            result.insert("NIX_LD".to_owned(), nix_ld.clone());
        }
    }

    let sys_dirs: Vec<PathBuf> = options
        .system_egl_dirs
        .clone()
        .unwrap_or_else(|| DEFAULT_SYSTEM_EGL_DIRS.iter().map(PathBuf::from).collect());
    let has_system_egl = sys_dirs.iter().any(|dir| has_json_files(dir));

    if !non_empty(&result, "__EGL_VENDOR_LIBRARY_DIRS")
        && !non_empty(&result, "__EGL_VENDOR_LIBRARY_FILENAMES")
    {
        let derived_egl = derive_egl_vendor_dirs(&result);
        if let Some(spec_egl) = spec.get("__EGL_VENDOR_LIBRARY_DIRS") {
            if non_empty(env, "LIBGL_DRIVERS_PATH") && !derived_egl.is_empty() {
                result.insert(
                    "__EGL_VENDOR_LIBRARY_DIRS".to_owned(),
                    derived_egl.join(":"),
                );
            } else {
                result.insert("__EGL_VENDOR_LIBRARY_DIRS".to_owned(), spec_egl.clone());
            }
        } else if !has_system_egl && !derived_egl.is_empty() {
            result.insert(
                "__EGL_VENDOR_LIBRARY_DIRS".to_owned(),
                derived_egl.join(":"),
            );
        }
    }

    if !non_empty(&result, "LIBGL_DRIVERS_PATH") && !has_system_egl {
        let derived_dri = derive_dri_dirs(&result);
        if !derived_dri.is_empty() {
            result.insert("LIBGL_DRIVERS_PATH".to_owned(), derived_dri.join(":"));
            result
                .entry("__GLX_VENDOR_LIBRARY_NAME".to_owned())
                .or_insert_with(|| "mesa".to_owned());
        }
    }

    result
}

/// Safe loader and graphics driver env snapshot for smoke failure reports.
#[must_use]
pub fn diagnostic_runtime_env(env: &BTreeMap<String, String>) -> Value {
    let mut map = Map::new();
    for key in DIAGNOSTIC_ENV_KEYS {
        let val = env
            .get(key)
            .map_or(Value::Null, |s| Value::String(s.clone()));
        map.insert(key.to_owned(), val);
    }
    Value::Object(map)
}

/// Replace current process (on Unix) or run child process (non-Unix) under Linux runtime env.
pub fn run_exec(args: &[String]) -> i32 {
    let mut iter = args.iter().map(String::as_str);
    if iter.clone().next() == Some("--") {
        let _ = iter.next();
    }
    let rest: Vec<&str> = iter.collect();
    if rest.is_empty() {
        eprintln!("usage: psiv-release linux-runtime -- <executable> [args...]");
        return 2;
    }
    let current: BTreeMap<String, String> = std::env::vars().collect();
    let env = apply_linux_runtime_env(&current, &LinuxRuntimeOptions::default());
    let mut cmd = Command::new(rest[0]);
    cmd.args(&rest[1..])
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .env_clear()
        .envs(&env);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec();
        eprintln!("linux-runtime: cannot exec {}: {err}", rest[0]);
        1
    }
    #[cfg(not(unix))]
    {
        match cmd.status() {
            Ok(st) => st.code().unwrap_or(1),
            Err(err) => {
                eprintln!("linux-runtime: cannot spawn {}: {err}", rest[0]);
                1
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::split_paths;

    #[test]
    fn split_paths_preserves_windows_drive_colons_while_splitting_posix_lists() {
        assert_eq!(split_paths(Some(":/a::/b:")), vec!["/a", "/b"]);
        assert_eq!(split_paths(Some("a:/foo")), vec!["a", "/foo"]);
        assert_eq!(
            split_paths(Some(
                r"C:\Users\runner\mesa\lib:/nix/store/x11/lib:\\?\D:\other\lib"
            )),
            vec![
                r"C:\Users\runner\mesa\lib",
                "/nix/store/x11/lib",
                r"\\?\D:\other\lib",
            ]
        );
    }
}
