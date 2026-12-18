//! Third-party notices for the Bevy release archives, with no Godot Engine section.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::notices::{self, CargoMetadata, MetadataPackage, NoticeError, Texts};
use crate::{ReleaseError, system_capture, system_run};

use super::{BEVY_PACKAGE, BUILDER_PACKAGE};

/// Every target the Bevy hosts and pack builder ship for.
pub const ALL_TARGETS: [&str; 4] = [
    "x86_64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
];

/// Overrides for deterministic tests of [`write_bevy_notices`].
#[derive(Debug, Default)]
pub struct BevyNoticesOptions<'a> {
    pub metadata: Option<(CargoMetadata, CargoMetadata)>,
    pub rust_toolchain: Option<(String, PathBuf)>,
    pub psiv_commit: Option<&'a str>,
    pub kept_licenses: Option<&'a Path>,
}

fn validate_commit(commit: &str) -> Result<(), NoticeError> {
    if commit.len() != 40 || !commit.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
        return Err(NoticeError(
            "the PSIV source revision must be a full commit hash".to_owned(),
        ));
    }
    Ok(())
}

fn combined_packages(
    bevy: &CargoMetadata,
    rust: &CargoMetadata,
) -> Result<Vec<MetadataPackage>, NoticeError> {
    let mut packages: BTreeMap<(String, String, String), MetadataPackage> = BTreeMap::new();
    let bevy_roots = [BEVY_PACKAGE];
    let rust_roots = [BUILDER_PACKAGE];
    for (metadata, roots) in [(bevy, &bevy_roots[..]), (rust, &rust_roots[..])] {
        for package in notices::linked(metadata, roots)? {
            let key = (
                package.name.clone(),
                package.version.clone(),
                package.source.clone().unwrap_or_default(),
            );
            packages.entry(key).or_insert(package);
        }
    }
    Ok(packages.into_values().collect())
}

/// Write `THIRD-PARTY-NOTICES.txt` combining the Bevy host and `psiv-pack`
/// Rust dependency graphs, without a Godot Engine section.
pub fn write_bevy_notices(
    out: &Path,
    opts: BevyNoticesOptions<'_>,
) -> Result<Vec<PathBuf>, NoticeError> {
    let root = psiv_testkit::repo_root();
    let commit = match opts.psiv_commit {
        Some(commit) => commit.to_owned(),
        None => notices::psiv_commit(&root)?,
    };
    validate_commit(&commit)?;

    let (bevy_metadata, rust_metadata) = match opts.metadata {
        Some(pair) => pair,
        None => {
            let bevy = notices::cargo_metadata(
                &ALL_TARGETS,
                &root.join("bevy/Cargo.toml"),
                &mut system_capture,
            )?;
            let rust = notices::cargo_metadata(
                &ALL_TARGETS,
                &root.join("rust/Cargo.toml"),
                &mut system_capture,
            )?;
            (bevy, rust)
        }
    };
    let packages = combined_packages(&bevy_metadata, &rust_metadata)?;

    let kept_owned = notices::kept_licenses_dir();
    let kept = opts.kept_licenses.unwrap_or(&kept_owned);
    let (rustc, sysroot) = match opts.rust_toolchain {
        Some(pair) => pair,
        None => notices::toolchain(&root.join("rust"), &mut system_run)?,
    };

    let mut texts = Texts::new();
    let rust_section = notices::rust_section_packages(
        &packages,
        notices::RUST_SECTION_BEVY,
        &rustc,
        &sysroot,
        kept,
        &mut texts,
    )?;
    let body = notices::render(&commit, &[("Rust", rust_section)], &texts);
    fs::create_dir_all(out)?;
    fs::write(out.join(notices::NOTICES), body)?;
    Ok(notices::FILES.iter().map(|name| out.join(name)).collect())
}

/// High-level `psiv-release bevy-notices` wrapper.
pub fn notices_cmd(out: &Path) -> Result<Vec<PathBuf>, ReleaseError> {
    Ok(write_bevy_notices(out, BevyNoticesOptions::default())?)
}
