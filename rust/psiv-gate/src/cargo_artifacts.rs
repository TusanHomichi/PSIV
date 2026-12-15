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
    library: Option<&'static str>,
    path: PathBuf,
}

impl Product {
    pub fn binary(package: &'static str, path: PathBuf) -> Self {
        Self {
            package,
            path,
            library: None,
        }
    }

    pub fn library(package: &'static str, target: &'static str, path: PathBuf) -> Self {
        Self {
            package,
            path,
            library: Some(target),
        }
    }

    fn matches(&self, root: &Path, message: &Value) -> bool {
        let Some(manifest) = message["manifest_path"].as_str() else {
            return false;
        };
        let expected = root.join("rust").join(self.package).join("Cargo.toml");
        if !paths_match(Path::new(manifest), &expected)
            || message["target"]["name"] != self.library.unwrap_or(self.package)
        {
            return false;
        }
        let matches = |s: &str| paths_match(Path::new(s), &self.path);
        if self.library.is_some() {
            message["filenames"]
                .as_array()
                .is_some_and(|paths| paths.iter().filter_map(Value::as_str).any(matches))
        } else {
            message["executable"].as_str().is_some_and(matches)
        }
    }
}

/// Require a complete successful report and a matching product from each
/// expected workspace manifest, including artifacts Cargo reused unchanged.
pub fn verify(mut report: File, root: &Path, products: &[Product]) -> Result<(), String> {
    report.rewind().map_err(|error| error.to_string())?;
    let mut found = vec![false; products.len()];
    let mut finished = false;
    for line in BufReader::new(report).lines() {
        let line = line.map_err(|error| error.to_string())?;
        let message: Value = serde_json::from_str(&line)
            .map_err(|error| format!("invalid build message: {error}"))?;
        match message["reason"].as_str() {
            Some("build-finished") => finished = message["success"] == true,
            Some("compiler-artifact") => {
                for (product, seen) in products.iter().zip(&mut found) {
                    if !*seen && product.matches(root, &message) {
                        *seen = true;
                    }
                }
            }
            _ => {}
        }
    }
    if !finished {
        return Err("missing successful build-finished message".to_owned());
    }
    for (product, seen) in products.iter().zip(found) {
        if !(seen && product.path.is_file()) {
            return Err(format!(
                "expected {} artifact at {}",
                product.package,
                product.path.display()
            ));
        }
    }
    Ok(())
}
