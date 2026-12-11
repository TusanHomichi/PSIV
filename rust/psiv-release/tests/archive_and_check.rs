use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use psiv_release::archive::{
    ArchiveEntry, read_tar_gz_entry, write_tar_gz_entries, write_zip_entries,
};
use psiv_release::{LINUX, MACOS, PLATFORMS, Platform, PlatformId, WINDOWS, assemble, notices};
use psiv_testkit::{repo_root, scratch_dir};

const VERSION: &str = "1.2.3";

fn release_files(platform: &Platform) -> BTreeMap<String, bool> {
    let folder = platform.archive_name(VERSION);
    let programs = platform.programs();
    platform
        .files()
        .into_iter()
        .map(|name| {
            let is_exec = programs.contains(&name);
            (format!("{folder}/{name}"), is_exec)
        })
        .collect()
}

fn write_synthetic_archive(
    dir: &Path,
    platform: &Platform,
    files: &BTreeMap<String, bool>,
) -> PathBuf {
    let path = dir.join(format!(
        "{}{}",
        platform.archive_name(VERSION),
        platform.suffix
    ));
    let entries: Vec<ArchiveEntry<'_>> = files
        .iter()
        .map(|(name, &executable)| ArchiveEntry {
            name: name.as_str(),
            data: b"x",
            executable,
        })
        .collect();
    if platform.suffix == ".tar.gz" {
        write_tar_gz_entries(&path, &entries).expect("write synthetic tar.gz");
    } else {
        write_zip_entries(&path, &entries).expect("write synthetic zip");
    }
    path
}

#[test]
fn each_platforms_release_passes() {
    let dir = scratch_dir("chk-pass");
    for platform in PLATFORMS {
        let arc = write_synthetic_archive(dir.path(), &platform, &release_files(&platform));
        assert_eq!(
            assemble::check(&arc, &platform).expect("check"),
            Vec::<String>::new()
        );
    }
}

#[test]
fn a_pack_rom_or_oracle_file_is_refused() {
    let dir = scratch_dir("chk-extra");
    for platform in PLATFORMS {
        let folder = platform.archive_name(VERSION);
        for extra in [
            "runtime-pack/manifest.json",
            "Phantasy Star IV (USA).md",
            "oracle/core/genesis_plus_gx_libretro.so",
        ] {
            let mut files = release_files(&platform);
            files.insert(format!("{folder}/{extra}"), false);
            let arc = write_synthetic_archive(dir.path(), &platform, &files);
            assert_eq!(
                assemble::check(&arc, &platform).expect("check"),
                vec![format!("unexpected: {folder}/{extra}")]
            );
        }
    }
}

#[test]
fn a_program_that_lost_its_executable_bit_is_refused() {
    let dir = scratch_dir("chk-noexec");
    for platform in [LINUX, MACOS] {
        let folder = platform.archive_name(VERSION);
        for program in platform.programs() {
            let mut files = release_files(&platform);
            files.insert(format!("{folder}/{program}"), false);
            let arc = write_synthetic_archive(dir.path(), &platform, &files);
            assert_eq!(
                assemble::check(&arc, &platform).expect("check"),
                vec![format!("not executable: {folder}/{program}")]
            );
        }
    }
}

#[test]
fn a_missing_file_is_refused() {
    let dir = scratch_dir("chk-missing");
    let platform = WINDOWS;
    let folder = platform.archive_name(VERSION);
    let mut files = release_files(&platform);
    files.remove(&format!("{folder}/{}", notices::FILES[0]));
    let arc = write_synthetic_archive(dir.path(), &platform, &files);
    assert_eq!(
        assemble::check(&arc, &platform).expect("check"),
        vec![format!("missing: {folder}/{}", notices::FILES[0])]
    );
}

#[test]
fn an_archive_carrying_a_c_sound_core_is_refused() {
    // The FM synthesizer is the MIT `opn2` crate compiled into the
    // extension; no release carries the old LGPL Nuked OPN2 sources.
    for platform in PLATFORMS {
        let dir = scratch_dir("chk-sound-core");
        let folder = platform.archive_name(VERSION);
        assert!(
            platform.files().iter().all(|name| !name.contains("nuked")),
            "{}",
            platform.name
        );
        let mut files = release_files(&platform);
        for name in ["ym3438.c", "ym3438.h"] {
            files.insert(format!("{folder}/nuked-opn2/{name}"), false);
        }
        let arc = write_synthetic_archive(dir.path(), &platform, &files);
        assert_eq!(
            assemble::check(&arc, &platform).expect("check"),
            vec![
                format!("unexpected: {folder}/nuked-opn2/ym3438.c"),
                format!("unexpected: {folder}/nuked-opn2/ym3438.h"),
            ]
        );
    }
}

#[test]
fn another_platforms_archive_is_refused_by_name() {
    let dir = scratch_dir("chk-wrong-name");
    let win_arc = write_synthetic_archive(dir.path(), &WINDOWS, &release_files(&WINDOWS));
    let renamed = win_arc.with_file_name(
        win_arc
            .file_name()
            .unwrap()
            .to_string_lossy()
            .replace(".zip", ".tar.gz"),
    );
    fs::rename(&win_arc, &renamed).expect("rename archive");
    assert_eq!(assemble::check(&renamed, &LINUX).expect("check").len(), 1);
}

#[test]
fn the_command_exits_non_zero_on_a_refusal() {
    let dir = scratch_dir("chk-cli");
    let bin = env!("CARGO_BIN_EXE_psiv-release");
    let good = write_synthetic_archive(dir.path(), &LINUX, &release_files(&LINUX));
    let ok = Command::new(bin)
        .args(["check", good.to_str().unwrap(), "--platform", "linux"])
        .output()
        .expect("run psiv-release check");
    assert_eq!(ok.status.code(), Some(0));

    let folder = LINUX.archive_name(VERSION);
    let mut bad_files = release_files(&LINUX);
    bad_files.insert(format!("{folder}/saves/x"), false);
    let bad = write_synthetic_archive(dir.path(), &LINUX, &bad_files);
    let fail = Command::new(bin)
        .args(["check", bad.to_str().unwrap(), "--platform", "linux"])
        .output()
        .expect("run psiv-release check bad");
    assert_eq!(fail.status.code(), Some(1));
}

fn setup_notices(dir: &Path) -> PathBuf {
    let notices_dir = dir.join("notices");
    for name in notices::FILES {
        let p = notices_dir.join(name);
        fs::create_dir_all(p.parent().unwrap()).expect("mkdir notices");
        fs::write(&p, "notice\n").expect("write notice");
    }
    notices_dir
}

fn run_assemble_standin(
    dir: &Path,
    platform: &Platform,
) -> Result<PathBuf, psiv_release::ReleaseError> {
    let export_dir = dir.join("export").join(platform.name);
    fs::create_dir_all(&export_dir).expect("mkdir export");
    if platform.id == PlatformId::MacOs {
        fs::write(export_dir.join(platform.export), [0_u8]).unwrap();
    } else {
        fs::write(export_dir.join(platform.executable), [0_u8]).unwrap();
        fs::write(export_dir.join(platform.library), [0_u8]).unwrap();
    }
    let build_dir = dir.join("build");
    fs::create_dir_all(&build_dir).expect("mkdir build");
    fs::write(build_dir.join(platform.builder), [0_u8]).unwrap();
    let notices_dir = setup_notices(dir);
    assemble::assemble(
        platform,
        &export_dir,
        &build_dir,
        &notices_dir,
        VERSION,
        &dir.join("archives"),
    )
}

#[test]
fn linux_and_windows_archives_pass_the_check() {
    let dir = scratch_dir("asm-pass");
    for platform in [LINUX, WINDOWS] {
        let arc = run_assemble_standin(dir.path(), &platform).expect("assemble");
        assert_eq!(
            arc.file_name().unwrap().to_string_lossy(),
            format!("PSIV-{VERSION}-{}-x86_64{}", platform.name, platform.suffix)
        );
        assert_eq!(
            assemble::check(&arc, &platform).expect("check"),
            Vec::<String>::new()
        );
    }
}

#[test]
fn the_archive_carries_the_guide_and_the_notices() {
    let dir = scratch_dir("asm-papers");
    let arc = run_assemble_standin(dir.path(), &LINUX).expect("assemble");
    let folder = LINUX.archive_name(VERSION);
    let guide = read_tar_gz_entry(&arc, &format!("{folder}/README.txt")).expect("read README");
    let notice =
        read_tar_gz_entry(&arc, &format!("{folder}/{}", notices::FILES[0])).expect("read notices");
    assert_eq!(
        guide,
        fs::read(repo_root().join("docs/PLAYING.md")).unwrap()
    );
    assert_eq!(notice, b"notice\n");
}

#[cfg(not(target_os = "macos"))]
#[test]
fn macos_is_assembled_on_macos_only() {
    let dir = scratch_dir("asm-macos-refusal");
    let err = run_assemble_standin(dir.path(), &MACOS).expect_err("must refuse macOS assemble");
    assert!(err.0.contains("on macOS"), "{}", err.0);
}
