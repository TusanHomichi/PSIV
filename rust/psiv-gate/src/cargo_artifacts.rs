//! Record Cargo's actual build products before launching them. Cargo may
//! insert a platform directory below the requested target directory, leaving
//! a previous build at a caller's expected path.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

/// Ask Cargo for machine-readable products and preserve human diagnostics.
pub const REPORT_FLAG: &str = "--message-format=json-render-diagnostics";

/// Allow a working tree or build directory reached through a symlink.
pub fn paths_match(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// Keep diagnostics on stderr. A nameless file lets supervision wait for
/// the child without blocking on EOF from inherited pipe descriptors.
pub fn capture(root: &Path, command: &mut Command) -> io::Result<File> {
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
    command.stdout(report.try_clone()?);
    Ok(report)
}

/// A workspace executable or library that will be used after the build.
pub struct Product {
    package: &'static str,
    target: &'static str,
    manifest: Option<PathBuf>,
    location: Location,
}

enum Location {
    Binary(PathBuf),
    Library(PathBuf),
    /// The caller consumes the executable Cargo reports under this private target.
    #[cfg(target_os = "linux")]
    Helper(PathBuf),
}

impl Product {
    pub fn binary(package: &'static str, path: PathBuf) -> Self {
        Self {
            package,
            target: package,
            manifest: None,
            location: Location::Binary(path),
        }
    }

    pub fn binary_from_manifest(
        package: &'static str,
        target: &'static str,
        manifest: PathBuf,
        path: PathBuf,
    ) -> Self {
        Self {
            package,
            target,
            manifest: Some(manifest),
            location: Location::Binary(path),
        }
    }

    pub fn library(package: &'static str, target: &'static str, path: PathBuf) -> Self {
        Self {
            package,
            target,
            manifest: None,
            location: Location::Library(path),
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn helper(package: &'static str, target: &'static str, dir: &Path) -> Self {
        Self {
            package,
            target,
            manifest: None,
            location: Location::Helper(dir.to_owned()),
        }
    }

    fn artifact(&self, root: &Path, message: &Value) -> Option<PathBuf> {
        let manifest = message["manifest_path"].as_str()?;
        let default_manifest;
        let expected = match self.manifest.as_deref() {
            Some(path) => path,
            None => {
                default_manifest = root.join("rust").join(self.package).join("Cargo.toml");
                &default_manifest
            }
        };
        if !paths_match(Path::new(manifest), expected) || message["target"]["name"] != self.target {
            return None;
        }
        match &self.location {
            Location::Library(path) => message["filenames"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .any(|s| paths_match(Path::new(s), path))
                .then(|| path.clone()),
            Location::Binary(path) => {
                paths_match(Path::new(message["executable"].as_str()?), path).then(|| path.clone())
            }
            #[cfg(target_os = "linux")]
            Location::Helper(dir) => {
                if message["profile"]["test"] != false
                    || message["target"]["kind"] != serde_json::json!(["bin"])
                {
                    return None;
                }
                let executable = Path::new(message["executable"].as_str()?);
                // A configured build target adds one platform directory. Never
                // substitute a pre-existing executable at the default address.
                if !executable.is_absolute() || executable.file_name()? != self.target {
                    return None;
                }
                let actual = executable.canonicalize().ok()?;
                let target = dir.canonicalize().ok()?;
                let relative = actual.strip_prefix(&target).ok()?;
                let tail = Path::new("debug").join(self.target);
                (relative == tail
                    || (relative.components().count() == 3 && relative.ends_with(&tail)))
                .then(|| executable.to_owned())
            }
        }
    }

    fn expected(&self) -> PathBuf {
        match &self.location {
            Location::Library(path) | Location::Binary(path) => path.clone(),
            #[cfg(target_os = "linux")]
            Location::Helper(dir) => dir.join("debug").join(self.target),
        }
    }
}

/// Require a complete successful report and a matching product from each
/// expected workspace manifest, including artifacts Cargo reused unchanged.
pub fn verify(report: File, root: &Path, products: &[Product]) -> Result<(), String> {
    locate(report, root, products).map(drop)
}

pub(crate) fn locate(
    mut report: File,
    root: &Path,
    products: &[Product],
) -> Result<Vec<PathBuf>, String> {
    report.rewind().map_err(|error| error.to_string())?;
    let mut found = vec![None; products.len()];
    let mut finished = false;
    for line in BufReader::new(report).lines() {
        let line = line.map_err(|error| error.to_string())?;
        let message: Value = serde_json::from_str(&line)
            .map_err(|error| format!("invalid build message: {error}"))?;
        match message["reason"].as_str() {
            Some("build-finished") => finished = message["success"] == true,
            Some("compiler-artifact") => {
                for (product, seen) in products.iter().zip(&mut found) {
                    if let Some(path) = product.artifact(root, &message) {
                        if seen.as_ref().is_some_and(|previous| previous != &path) {
                            return Err(format!("ambiguous {} artifacts", product.package));
                        }
                        *seen = Some(path);
                    }
                }
            }
            _ => {}
        }
    }
    if !finished {
        return Err("missing successful build-finished message".to_owned());
    }
    products
        .iter()
        .zip(found)
        .map(|(product, seen)| {
            seen.filter(|path| path.is_file()).ok_or_else(|| {
                format!(
                    "expected {} artifact at {}",
                    product.package,
                    product.expected().display()
                )
            })
        })
        .collect()
}
