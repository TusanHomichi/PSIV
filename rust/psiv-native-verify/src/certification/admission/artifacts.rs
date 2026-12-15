//! Bind the paths used by a capture to Cargo's actual build products.
//! A configured build target can add a path component even with --target-dir.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use super::paths_match;
use crate::run_root::{BuildProfile, library_path};

pub(in crate::certification) fn verifier_path(root: &Path) -> PathBuf {
    root.join("rust/target/debug/psiv-native-verify")
        .with_extension(std::env::consts::EXE_EXTENSION)
}

/// Keep diagnostics on stderr. A nameless file lets supervision wait for
/// the child without blocking on EOF from inherited pipe descriptors.
pub(super) fn capture(root: &Path, command: &mut Command) -> io::Result<File> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let build = root.join("build");
    fs::create_dir_all(&build)?;
    let path = build.join(format!(
        "psiv-cargo-report-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = File::options();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let report = options.open(&path)?;
    fs::remove_file(path)?;
    command
        .arg("--message-format=json-render-diagnostics")
        .stdout(report.try_clone()?);
    Ok(report)
}

pub(super) fn verify(mut report: File, root: &Path, packages: &[&str]) -> Result<(), String> {
    report.rewind().map_err(|error| error.to_string())?;
    let worker = verifier_path(root);
    let library = library_path(root, BuildProfile::Debug);
    let worker_manifest = root.join("rust/psiv-native-verify/Cargo.toml");
    let library_manifest = root.join("rust/psiv-godot/Cargo.toml");
    let mut saw_worker = false;
    let mut saw_library = false;
    let mut finished = false;
    for line in BufReader::new(report).lines() {
        let line = line.map_err(|error| error.to_string())?;
        let message: Value = serde_json::from_str(&line)
            .map_err(|error| format!("invalid build message: {error}"))?;
        match message["reason"].as_str() {
            Some("build-finished") => finished = message["success"] == true,
            Some("compiler-artifact") => {
                let Some(manifest) = message["manifest_path"].as_str().map(Path::new) else {
                    continue;
                };
                match message["target"]["name"].as_str() {
                    Some("psiv-native-verify") if paths_match(manifest, &worker_manifest) => {
                        saw_worker |= message["executable"]
                            .as_str()
                            .is_some_and(|path| paths_match(Path::new(path), &worker));
                    }
                    Some("psiv_godot") if paths_match(manifest, &library_manifest) => {
                        saw_library |= message["filenames"].as_array().is_some_and(|paths| {
                            paths
                                .iter()
                                .filter_map(Value::as_str)
                                .any(|path| paths_match(Path::new(path), &library))
                        });
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if !finished {
        return Err("missing successful build-finished message".to_owned());
    }
    for (name, path, reported) in [
        ("psiv-native-verify", worker, saw_worker),
        ("psiv-godot", library, saw_library),
    ] {
        if packages.contains(&name) && !(reported && path.is_file()) {
            return Err(format!("expected {name} artifact at {}", path.display()));
        }
    }
    Ok(())
}
