//! Assemble per-platform release archives and verify their exact contents.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::{
    APP, APP_BUILDER_DIRECTORY, PAPERS, Platform, PlatformId, ReleaseError, Runner, archive,
    notices, set_executable, system_run,
};

/// Source directories supplied to [`assemble`].
#[derive(Debug, Clone, Copy)]
pub struct AssembleSources<'a> {
    pub export_dir: &'a Path,
    pub build_dir: &'a Path,
    pub notices_dir: &'a Path,
    pub repo_root: &'a Path,
}

/// Package exported binaries, builder CLI, papers, and notices into a release archive.
pub fn assemble(
    platform: &Platform,
    export_dir: &Path,
    build_dir: &Path,
    notices_dir: &Path,
    version: &str,
    out: &Path,
) -> Result<PathBuf, ReleaseError> {
    let root = psiv_testkit::repo_root();
    let sources = AssembleSources {
        export_dir,
        build_dir,
        notices_dir,
        repo_root: &root,
    };
    assemble_with(platform, &sources, version, out, &mut system_run)
}

pub fn assemble_with(
    platform: &Platform,
    sources: &AssembleSources<'_>,
    version: &str,
    out: &Path,
    runner: Runner<'_>,
) -> Result<PathBuf, ReleaseError> {
    let name = platform.archive_name(version);
    fs::create_dir_all(out)?;
    let scratch = psiv_testkit::scratch_dir("assemble");
    let folder = scratch.path().join(&name);
    fs::create_dir_all(&folder)?;

    let beside = if platform.id == PlatformId::MacOs {
        if !cfg!(target_os = "macos") {
            return Err(ReleaseError(
                "the macOS archive is signed and zipped on macOS".to_owned(),
            ));
        }
        let exp = sources.export_dir.join(platform.export);
        runner(&crate::CmdSpec::new(
            "ditto",
            [
                "-x",
                "-k",
                exp.to_string_lossy().as_ref(),
                folder.to_string_lossy().as_ref(),
            ],
        ))?;
        folder.join(APP_BUILDER_DIRECTORY)
    } else {
        for part in [platform.executable, platform.library] {
            fs::copy(sources.export_dir.join(part), folder.join(part))?;
        }
        folder.clone()
    };

    fs::create_dir_all(&beside)?;
    fs::copy(
        sources.build_dir.join(platform.builder),
        beside.join(platform.builder),
    )?;

    for (archived, rel_source) in PAPERS {
        fs::copy(sources.repo_root.join(rel_source), folder.join(archived))?;
    }
    for notice in notices::FILES {
        let dest = folder.join(notice);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(sources.notices_dir.join(notice), dest)?;
    }

    for program in platform.programs() {
        let prog_path = folder.join(&program);
        if prog_path.exists() {
            set_executable(&prog_path, true)?;
        }
    }

    let archive_path = out.join(format!("{name}{}", platform.suffix));
    if archive_path.exists() {
        fs::remove_file(&archive_path)?;
    }

    if platform.id == PlatformId::MacOs {
        let app_path = folder.join(APP);
        runner(&crate::CmdSpec::new(
            "codesign",
            [
                "--force",
                "--deep",
                "--sign",
                "-",
                app_path.to_string_lossy().as_ref(),
            ],
        ))?;
        runner(&crate::CmdSpec::new(
            "codesign",
            [
                "--verify",
                "--deep",
                "--strict",
                app_path.to_string_lossy().as_ref(),
            ],
        ))?;
        runner(&crate::CmdSpec::new(
            "ditto",
            [
                "-c",
                "-k",
                "--norsrc",
                "--keepParent",
                folder.to_string_lossy().as_ref(),
                archive_path.to_string_lossy().as_ref(),
            ],
        ))?;
    } else if platform.suffix == ".tar.gz" {
        archive::write_tar_gz_dir(&folder, &name, &archive_path)?;
    } else {
        archive::write_zip_dir(&folder, &name, &archive_path)?;
    }
    Ok(archive_path)
}

/// Verify an archive holds only the exact release layout and executable permissions.
pub fn check(archive_path: &Path, platform: &Platform) -> Result<Vec<String>, ReleaseError> {
    let fname = archive_path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let name = fname.strip_suffix(platform.suffix).unwrap_or(&fname);
    if !fname.ends_with(platform.suffix)
        || !name.starts_with("PSIV-")
        || !name.ends_with(&format!("-{}-{}", platform.name, platform.arch))
    {
        return Ok(vec![format!(
            "{fname} is not named as {}'s archive",
            platform.name
        )]);
    }

    let files = archive::archive_files(archive_path)?;
    let expected: BTreeSet<String> = platform
        .files()
        .into_iter()
        .map(|part| format!("{name}/{part}"))
        .collect();
    let actual: BTreeSet<String> = files.keys().cloned().collect();

    let mut problems = Vec::new();
    for path in actual.difference(&expected) {
        problems.push(format!("unexpected: {path}"));
    }
    for path in expected.difference(&actual) {
        problems.push(format!("missing: {path}"));
    }
    for program in platform.programs() {
        let key = format!("{name}/{program}");
        if files.get(&key) == Some(&false) {
            problems.push(format!("not executable: {key}"));
        }
    }
    Ok(problems)
}
