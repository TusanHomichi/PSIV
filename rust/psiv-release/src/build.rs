//! Linux glibc ceiling check and split debug symbol helpers for release builds.

use std::path::{Path, PathBuf};

use crate::{CmdSpec, GLIBC_MAX, ReleaseError, Runner, symbols};

fn parse_glibc_versions(stdout: &str) -> Vec<Vec<u32>> {
    let mut versions = Vec::new();
    let mut rest = stdout;
    while let Some(idx) = rest.find("Name: GLIBC_") {
        let after = &rest[idx + "Name: GLIBC_".len()..];
        let token: String = after
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let parts: Vec<u32> = token
            .split('.')
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<u32>().ok())
            .collect();
        if !parts.is_empty() {
            versions.push(parts);
        }
        rest = after;
    }
    versions
}

fn format_version(parts: &[u32]) -> String {
    parts
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

/// Reject Linux binaries requiring a newer glibc than SteamOS's 2.41.
pub fn check_glibc(paths: &[PathBuf], runner: Runner<'_>) -> Result<(), ReleaseError> {
    let max_vec = [GLIBC_MAX.0, GLIBC_MAX.1];
    for path in paths {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let res = runner(&CmdSpec::new(
            "readelf",
            ["--version-info", "--wide", path.to_string_lossy().as_ref()],
        ))?;
        let versions = parse_glibc_versions(&res.stdout);
        if versions.is_empty() || res.stdout.contains("Name: GLIBC_PRIVATE") {
            return Err(ReleaseError(format!(
                "{name}: missing public glibc version requirements"
            )));
        }
        let newest = versions.into_iter().max().expect("checked non-empty");
        if newest.as_slice() > &max_vec[..] {
            return Err(ReleaseError(format!(
                "{name} requires GLIBC_{}; SteamOS permits at most GLIBC_2.41",
                format_version(&newest)
            )));
        }
        eprintln!(
            "release: {name} requires at most GLIBC_{}",
            format_version(&newest)
        );
    }
    Ok(())
}

/// Split Linux `.debug` sidecars beside `paths` and verify ELF build-ids.
pub fn preserve_linux_symbols(
    paths: &[PathBuf],
    out: Option<&Path>,
    runner: Runner<'_>,
) -> Result<(Vec<PathBuf>, PathBuf), ReleaseError> {
    Ok(symbols::split_linux_symbols(paths, out, runner)?)
}
