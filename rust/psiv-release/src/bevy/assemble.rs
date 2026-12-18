//! Assemble Bevy release archives and verify their exact contents.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::{
    APP, PAPERS, PlatformId, ReleaseError, Runner, archive, notices, set_executable, system_run,
};

use super::{APP_INFO_PLIST, APP_PKG_INFO, BevyPlatform};

/// Source directories supplied to [`assemble_with`].
#[derive(Debug, Clone, Copy)]
pub struct BevyAssembleSources<'a> {
    pub build_dir: &'a Path,
    pub notices_dir: &'a Path,
    pub repo_root: &'a Path,
}

/// Write the macOS app bundle's `Info.plist` for `version`.
#[must_use]
pub fn macos_info_plist(version: &str) -> String {
    let version = version
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>CFBundleDevelopmentRegion</key>\n\
         \t<string>en</string>\n\
         \t<key>CFBundleExecutable</key>\n\
         \t<string>PSIV</string>\n\
         \t<key>CFBundleIdentifier</key>\n\
         \t<string>com.tusanhomichi.psiv</string>\n\
         \t<key>CFBundleInfoDictionaryVersion</key>\n\
         \t<string>6.0</string>\n\
         \t<key>CFBundleName</key>\n\
         \t<string>PSIV</string>\n\
         \t<key>CFBundlePackageType</key>\n\
         \t<string>APPL</string>\n\
         \t<key>CFBundleShortVersionString</key>\n\
         \t<string>{version}</string>\n\
         \t<key>CFBundleVersion</key>\n\
         \t<string>{version}</string>\n\
         \t<key>LSMinimumSystemVersion</key>\n\
         \t<string>11.0</string>\n\
         \t<key>NSHighResolutionCapable</key>\n\
         \t<true/>\n\
         </dict>\n\
         </plist>\n"
    )
}

fn cargo_artifact_names(platform: &BevyPlatform) -> (&'static str, &'static str) {
    match platform.id {
        PlatformId::Windows => ("psiv-bevy.exe", "psiv-pack.exe"),
        PlatformId::Linux | PlatformId::MacOs => ("psiv-bevy", "psiv-pack"),
    }
}

/// Package built binaries, builder CLI, papers, and notices into a Bevy archive.
pub fn assemble(
    platform: &BevyPlatform,
    build_dir: &Path,
    notices_dir: &Path,
    version: &str,
    out: &Path,
) -> Result<PathBuf, ReleaseError> {
    let root = psiv_testkit::repo_root();
    let sources = BevyAssembleSources {
        build_dir,
        notices_dir,
        repo_root: &root,
    };
    assemble_with(platform, &sources, version, out, &mut system_run)
}

pub fn assemble_with(
    platform: &BevyPlatform,
    sources: &BevyAssembleSources<'_>,
    version: &str,
    out: &Path,
    runner: Runner<'_>,
) -> Result<PathBuf, ReleaseError> {
    if platform.id == PlatformId::MacOs && !cfg!(target_os = "macos") {
        return Err(ReleaseError(
            "the macOS Bevy archive is signed and zipped on macOS".to_owned(),
        ));
    }
    let name = platform.archive_name(version);
    fs::create_dir_all(out)?;
    let scratch = psiv_testkit::scratch_dir("bevy-assemble");
    let folder = scratch.path().join(&name);
    fs::create_dir_all(&folder)?;

    let (bevy_src, pack_src) = cargo_artifact_names(platform);
    let bevy_dest = folder.join(platform.executable);
    let pack_dest = folder.join(platform.builder);
    for dest in [&bevy_dest, &pack_dest] {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::copy(sources.build_dir.join(bevy_src), &bevy_dest)?;
    fs::copy(sources.build_dir.join(pack_src), &pack_dest)?;

    if platform.id == PlatformId::MacOs {
        fs::write(folder.join(APP_INFO_PLIST), macos_info_plist(version))?;
        fs::write(folder.join(APP_PKG_INFO), b"APPL????")?;
    }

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
        let path = folder.join(&program);
        if path.exists() {
            set_executable(&path, true)?;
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

fn archive_stem(fname: &str, platform: &BevyPlatform) -> Result<String, String> {
    let Some(stem) = fname.strip_suffix(platform.suffix) else {
        return Err(format!(
            "{fname} is not named as {}'s Bevy archive",
            platform.name
        ));
    };
    let expected_tail = format!("-{}-{}", platform.name, platform.arch);
    let Some(version) = stem
        .strip_prefix("PSIV-bevy-")
        .and_then(|rest| rest.strip_suffix(&expected_tail))
    else {
        return Err(format!(
            "{fname} is not named as {}'s Bevy archive",
            platform.name
        ));
    };
    if version.is_empty() || version.contains('/') || version.contains('\\') {
        return Err(format!(
            "{fname} is not named as {}'s Bevy archive",
            platform.name
        ));
    }
    Ok(stem.to_owned())
}

/// Problems with a Bevy release's `THIRD-PARTY-NOTICES.txt`.
#[must_use]
pub fn notices_problems(text: &str) -> Vec<String> {
    let mut problems = Vec::new();
    if text.trim().is_empty() {
        problems.push("THIRD-PARTY-NOTICES.txt is empty".to_owned());
        return problems;
    }
    if !text.contains("Rust") {
        problems.push("THIRD-PARTY-NOTICES.txt has no Rust section".to_owned());
    }
    if text.to_ascii_lowercase().contains("godot") {
        problems.push("THIRD-PARTY-NOTICES.txt mentions Godot".to_owned());
    }
    problems
}

fn read_archive_entry(archive_path: &Path, entry_name: &str) -> Result<Vec<u8>, ReleaseError> {
    if archive_path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().ends_with(".tar.gz"))
    {
        archive::read_tar_gz_entry(archive_path, entry_name)
    } else {
        archive::read_zip_entry(archive_path, entry_name)
    }
}

/// Verify a Bevy archive's name, exact contents, executable bits and notices.
pub fn check(archive_path: &Path, platform: &BevyPlatform) -> Result<Vec<String>, ReleaseError> {
    let fname = archive_path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let stem = match archive_stem(&fname, platform) {
        Ok(stem) => stem,
        Err(problem) => return Ok(vec![problem]),
    };
    let files = archive::archive_files(archive_path)?;
    let expected: BTreeSet<String> = platform
        .files()
        .into_iter()
        .map(|part| format!("{stem}/{part}"))
        .collect();
    let optional: BTreeSet<String> = platform
        .optional_files()
        .into_iter()
        .map(|part| format!("{stem}/{part}"))
        .collect();
    let actual: BTreeSet<String> = files.keys().cloned().collect();

    let mut problems = Vec::new();
    for path in actual.difference(&expected) {
        if !optional.contains(path) {
            problems.push(format!("unexpected: {path}"));
        }
    }
    for path in expected.difference(&actual) {
        problems.push(format!("missing: {path}"));
    }
    for program in platform.programs() {
        let key = format!("{stem}/{program}");
        if files.get(&key) == Some(&false) {
            problems.push(format!("not executable: {key}"));
        }
    }
    let notice_key = format!("{stem}/{}", notices::NOTICES);
    if files.contains_key(&notice_key) {
        let raw = read_archive_entry(archive_path, &notice_key)?;
        let text = String::from_utf8_lossy(&raw);
        problems.extend(notices_problems(&text));
    }
    Ok(problems)
}
