use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use psiv_release::archive::{
    ArchiveEntry, archive_files, read_tar_gz_entry, read_zip_entry, write_tar_gz_entries,
    write_zip_entries,
};
use psiv_release::bevy::assemble::{macos_info_plist, notices_problems};
use psiv_release::bevy::build::{finalize_linux, workspace_target_directory};
use psiv_release::bevy::notices::{ALL_TARGETS, BevyNoticesOptions, write_bevy_notices};
use psiv_release::bevy::{
    BEVY_LINUX, BEVY_MACOS, BEVY_PLATFORMS, BEVY_WINDOWS, BevyPlatform, assemble, check,
};
use psiv_release::notices::{
    self, CargoMetadata, CargoResolve, DepKind, MetadataPackage, MetadataTarget, NodeDep,
    ResolveNode,
};
use psiv_release::{CmdOutput, CmdSpec, ReleaseError};
use psiv_testkit::{repo_root, scratch_dir};

const VERSION: &str = "1.2.3";

type BuildCall = (Vec<String>, BTreeMap<String, String>);

fn prepopulate_targets(root: &Path, base_env: &BTreeMap<String, String>, platform: &BevyPlatform) {
    let bevy_target = workspace_target_directory(base_env, &root.join("bevy"));
    let rust_target = workspace_target_directory(base_env, &root.join("rust"));
    for target in platform.targets {
        let bevy_release = bevy_target.join(target).join("release");
        let rust_release = rust_target.join(target).join("release");
        fs::create_dir_all(&bevy_release).unwrap();
        fs::create_dir_all(&rust_release).unwrap();
        fs::write(bevy_release.join(platform.cargo_bevy), target).unwrap();
        fs::write(rust_release.join(platform.cargo_builder), target).unwrap();
    }
}

fn run_mock_build(
    platform: &BevyPlatform,
    target_dir_override: bool,
) -> (
    psiv_testkit::TempDir,
    Vec<BuildCall>,
    Vec<PathBuf>,
    BTreeMap<String, String>,
) {
    let dir = scratch_dir("bevy-bld-mock");
    let root = dir.path().join("repo");
    fs::create_dir_all(root.join("bevy")).unwrap();
    fs::create_dir_all(root.join("rust")).unwrap();
    let mut base_env = BTreeMap::new();
    if target_dir_override {
        base_env.insert(
            "CARGO_TARGET_DIR".to_owned(),
            dir.path()
                .join("shared-target")
                .to_string_lossy()
                .into_owned(),
        );
    }
    prepopulate_targets(&root, &base_env, platform);
    let mut calls = Vec::new();
    let made = psiv_release::bevy::build_with(
        platform,
        &dir.path().join("out"),
        &root,
        &base_env,
        &mut |spec: &CmdSpec| {
            calls.push((spec.argv(), spec.env.clone().unwrap_or_default()));
            if spec.program == "lipo" {
                let argv = spec.argv();
                let output = PathBuf::from(&argv[3]);
                let mut bytes = Vec::new();
                for input in &argv[4..] {
                    bytes.extend(fs::read(input)?);
                }
                fs::write(output, bytes)?;
            }
            Ok(CmdOutput {
                returncode: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            })
        },
    )
    .expect("mock build");
    (dir, calls, made, base_env)
}

#[test]
fn linux_builds_both_workspaces_with_symbol_debug_and_build_id() {
    let (_dir, calls, made, _env) = run_mock_build(&BEVY_LINUX, false);
    assert_eq!(calls.len(), 2);
    let bevy_manifest = Path::new("bevy").join("Cargo.toml");
    let rust_manifest = Path::new("rust").join("Cargo.toml");
    let bevy = calls
        .iter()
        .find(|(argv, _)| {
            argv.iter()
                .any(|arg| Path::new(arg).ends_with(&bevy_manifest))
        })
        .expect("bevy cargo build");
    let rust = calls
        .iter()
        .find(|(argv, _)| {
            argv.iter()
                .any(|arg| Path::new(arg).ends_with(&rust_manifest))
        })
        .expect("rust cargo build");
    assert!(bevy.0.windows(2).any(|w| w == ["--bin", "psiv-bevy"]));
    assert!(rust.0.windows(2).any(|w| w == ["-p", "psiv-pack"]));
    for (argv, env) in [bevy, rust] {
        assert_eq!(&argv[..3], &["cargo", "build", "--release"]);
        assert!(argv.iter().any(|arg| arg == "--locked"));
        assert!(
            argv.windows(2)
                .any(|w| w == ["--target", "x86_64-unknown-linux-gnu"])
        );
        assert!(
            argv.iter()
                .any(|arg| arg == "profile.release.debug=\"line-tables-only\"")
        );
        assert_eq!(
            env.get("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS")
                .map(String::as_str),
            Some("-C link-arg=-Wl,--build-id=sha1")
        );
    }
    assert_eq!(made.len(), 2);
    assert_eq!(fs::read(&made[0]).unwrap(), b"x86_64-unknown-linux-gnu");
    assert_eq!(made[0].file_name().unwrap().to_string_lossy(), "psiv");
    assert_eq!(made[1].file_name().unwrap().to_string_lossy(), "psiv-pack");
}

#[test]
fn workspace_target_dirs_default_to_each_manifest_and_honor_cargo_target_dir() {
    let root = PathBuf::from("/tmp/repo");
    let empty = BTreeMap::new();
    assert_eq!(
        workspace_target_directory(&empty, &root.join("bevy")),
        root.join("bevy/target")
    );
    assert_eq!(
        workspace_target_directory(&empty, &root.join("rust")),
        root.join("rust/target")
    );
    let mut env = BTreeMap::new();
    env.insert("CARGO_TARGET_DIR".to_owned(), "/shared/target".to_owned());
    assert_eq!(
        workspace_target_directory(&env, &root.join("bevy")),
        PathBuf::from("/shared/target")
    );
    assert_eq!(
        workspace_target_directory(&env, &root.join("rust")),
        PathBuf::from("/shared/target")
    );

    let (_dir, calls, made, _) = run_mock_build(&BEVY_WINDOWS, true);
    assert_eq!(calls.len(), 2);
    for (_, env) in &calls {
        assert_eq!(
            env.get("CARGO_TARGET_DIR").map(String::as_str),
            Some(_dir.path().join("shared-target").to_string_lossy().as_ref())
        );
        assert_eq!(
            env.get("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS")
                .map(String::as_str),
            Some("-C target-feature=+crt-static")
        );
        assert!(
            env.get("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS")
                .is_none()
        );
    }
    assert_eq!(
        made.iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
        ["PSIV.exe", "psiv-pack.exe"]
    );
}

#[test]
fn linux_build_keeps_existing_target_rustflags() {
    let dir = scratch_dir("bevy-bld-flags");
    let root = dir.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    let mut base_env = BTreeMap::new();
    base_env.insert(
        "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS".to_owned(),
        "-C lto=thin".to_owned(),
    );
    prepopulate_targets(&root, &base_env, &BEVY_LINUX);
    let mut seen = Vec::new();
    psiv_release::bevy::build_with(
        &BEVY_LINUX,
        &dir.path().join("out"),
        &root,
        &base_env,
        &mut |spec: &CmdSpec| {
            seen.push(spec.env.clone().unwrap_or_default());
            Ok(CmdOutput {
                returncode: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            })
        },
    )
    .unwrap();
    for env in seen {
        assert_eq!(
            env.get("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS")
                .map(String::as_str),
            Some("-C lto=thin -C link-arg=-Wl,--build-id=sha1")
        );
    }
}

#[test]
fn macos_builds_both_targets_and_lipo_joins_each_binary() {
    let (_dir, calls, made, _env) = run_mock_build(&BEVY_MACOS, false);
    let cargo: Vec<_> = calls
        .iter()
        .filter(|(argv, _)| argv[0] == "cargo")
        .collect();
    let lipo: Vec<_> = calls.iter().filter(|(argv, _)| argv[0] == "lipo").collect();
    assert_eq!(cargo.len(), 4);
    assert_eq!(lipo.len(), 2);
    for target in BEVY_MACOS.targets {
        let count = cargo
            .iter()
            .filter(|(argv, _)| {
                argv.windows(2)
                    .any(|w| w[0] == "--target" && w[1] == *target)
            })
            .count();
        assert_eq!(count, 2, "missing builds for {target}");
    }
    for (argv, _) in &cargo {
        assert!(!argv.iter().any(|arg| arg == "--config"));
    }
    for (argv, _) in &lipo {
        assert_eq!(&argv[..3], &["lipo", "-create", "-output"]);
        assert_eq!(
            argv.iter()
                .filter(|arg| arg.contains("apple-darwin"))
                .count(),
            2
        );
    }
    assert_eq!(made.len(), 2);
    for path in &made {
        let name = path.file_name().unwrap().to_string_lossy();
        assert!(name == "PSIV" || name == "psiv-pack");
        let bytes = fs::read(path).unwrap();
        assert!(
            bytes
                .windows("aarch64-apple-darwin".len())
                .any(|w| w == b"aarch64-apple-darwin")
        );
        assert!(
            bytes
                .windows("x86_64-apple-darwin".len())
                .any(|w| w == b"x86_64-apple-darwin")
        );
    }
}

#[test]
fn linux_finalize_splits_symbols_and_enforces_glibc_ceiling() {
    let dir = scratch_dir("bevy-bld-final");
    let out = dir.path().join("out");
    fs::create_dir_all(&out).unwrap();
    let binaries = vec![out.join("psiv"), out.join("psiv-pack")];
    for binary in &binaries {
        fs::write(binary, b"\x7fELFfake").unwrap();
    }
    let run = |glibc: &str| {
        let mut stripped = HashSet::new();
        let mut debuglinks = HashSet::new();
        let mut runner = |spec: &CmdSpec| -> Result<CmdOutput, ReleaseError> {
            let argv = spec.argv();
            let stdout = match argv[0].as_str() {
                "readelf" => {
                    let path = PathBuf::from(argv.last().unwrap());
                    if argv.iter().any(|arg| arg == "--notes") {
                        "  Build ID: 0123456789abcdef0123456789abcdef01234567\n".to_owned()
                    } else if argv.iter().any(|arg| arg == "--version-info") {
                        format!("Name: GLIBC_2.17\nName: GLIBC_{glibc}\n")
                    } else if argv.iter().any(|arg| arg == "--section-headers") {
                        let is_debug = path.to_string_lossy().ends_with(".debug");
                        let mut text = String::new();
                        if is_debug || !stripped.contains(&path) {
                            text.push_str("  [ 1] .debug_line    PROGBITS 0 0 0 0 0\n");
                        }
                        if !is_debug && debuglinks.contains(&path) {
                            text.push_str("  [ 2] .gnu_debuglink PROGBITS 0 0 0 0 0\n");
                        }
                        text
                    } else {
                        String::new()
                    }
                }
                "objcopy" => {
                    if argv.get(1).map(String::as_str) == Some("--only-keep-debug") {
                        fs::copy(&argv[2], &argv[3])?;
                    } else if argv.get(1).map(String::as_str) == Some("--strip-debug") {
                        stripped.insert(PathBuf::from(&argv[2]));
                    } else if argv
                        .get(1)
                        .is_some_and(|a| a.starts_with("--add-gnu-debuglink="))
                    {
                        debuglinks.insert(PathBuf::from(&argv[2]));
                    }
                    String::new()
                }
                _ => String::new(),
            };
            Ok(CmdOutput {
                returncode: Some(0),
                stdout,
                stderr: String::new(),
            })
        };
        finalize_linux(&binaries, &out, &mut runner)
    };
    let symbols = run("2.41").expect("symbols and glibc <= 2.41");
    assert_eq!(symbols.len(), 3, "{symbols:?}");
    for name in ["psiv.debug", "psiv-pack.debug", "build-symbols.json"] {
        assert!(out.join(name).is_file(), "missing {name}");
    }
    let manifest: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("build-symbols.json")).unwrap()).unwrap();
    assert!(manifest["binaries"]["psiv"].is_object());
    assert!(manifest["binaries"]["psiv-pack"].is_object());

    let err = run("2.42").expect_err("GLIBC_2.42 must be rejected");
    assert!(err.0.contains("GLIBC_2.42"), "{}", err.0);
}

fn make_pkg(
    name: &str,
    version: &str,
    source: Option<&str>,
    manifest: &Path,
    license: Option<&str>,
) -> MetadataPackage {
    let id = format!("{}#{}@{}", source.unwrap_or("local"), name, version);
    MetadataPackage {
        id,
        name: name.to_owned(),
        version: version.to_owned(),
        source: source.map(str::to_owned),
        targets: vec![MetadataTarget {
            kind: vec!["lib".to_owned()],
        }],
        manifest_path: manifest.to_string_lossy().into_owned(),
        license: license.map(str::to_owned),
        license_file: None,
        repository: None,
    }
}

fn dep(pkg: &MetadataPackage) -> NodeDep {
    NodeDep {
        pkg: pkg.id.clone(),
        dep_kinds: vec![DepKind { kind: None }],
    }
}

fn metadata(
    packages: Vec<MetadataPackage>,
    member_names: &[&str],
    edges: &[(&str, Vec<&MetadataPackage>)],
) -> CargoMetadata {
    let members: Vec<String> = packages
        .iter()
        .filter(|p| member_names.contains(&p.name.as_str()))
        .map(|p| p.id.clone())
        .collect();
    let edge_map: BTreeMap<&str, Vec<&MetadataPackage>> =
        edges.iter().map(|(k, v)| (*k, v.clone())).collect();
    let nodes = packages
        .iter()
        .map(|p| ResolveNode {
            id: p.id.clone(),
            deps: edge_map
                .get(p.name.as_str())
                .map(|deps| deps.iter().map(|d| dep(d)).collect())
                .unwrap_or_default(),
        })
        .collect();
    CargoMetadata {
        packages,
        workspace_members: members,
        resolve: CargoResolve { nodes },
    }
}

#[test]
fn bevy_notices_combines_both_workspaces_without_godot() {
    let dir = scratch_dir("bevy-ntc-synth");
    let sysroot = dir.path().join("sysroot");
    let rust_licenses = sysroot.join("share/doc/rust/licenses");
    fs::create_dir_all(&rust_licenses).unwrap();
    fs::write(rust_licenses.join("MIT.txt"), "std MIT\n").unwrap();
    fs::write(rust_licenses.join("Apache-2.0.txt"), "std Apache\n").unwrap();

    let bevy_dep_dir = dir.path().join("bevy-dep");
    fs::create_dir_all(&bevy_dep_dir).unwrap();
    fs::write(bevy_dep_dir.join("Cargo.toml"), "").unwrap();
    fs::write(bevy_dep_dir.join("LICENSE-MIT"), "bevy-dep license\n").unwrap();
    let bevy_dep = make_pkg(
        "bevy-dep",
        "1.0.0",
        Some(notices::CRATES_IO),
        &bevy_dep_dir.join("Cargo.toml"),
        Some("MIT"),
    );
    let shared = make_pkg(
        "shared",
        "1.0.0",
        Some(notices::CRATES_IO),
        &dir.path().join("missing-shared").join("Cargo.toml"),
        Some("MIT"),
    );
    let core = make_pkg(
        "psiv-core",
        "1.0.0",
        None,
        &dir.path().join("rust/psiv-core/Cargo.toml"),
        Some("MIT"),
    );
    let checkout = dir.path().join("checkout");
    let kit_manifest = checkout
        .join("shell")
        .join("crates")
        .join("kit-audio")
        .join("Cargo.toml");
    fs::create_dir_all(kit_manifest.parent().unwrap()).unwrap();
    fs::write(&kit_manifest, "").unwrap();
    fs::write(checkout.join("LICENSE"), "checkout kit license\n").unwrap();
    let kit_audio = make_pkg(
        "kit-audio",
        "1.0.0",
        Some("git+https://github.com/TusanHomichi/reborn-kit?rev=abc#abc"),
        &kit_manifest,
        Some("MIT"),
    );
    let bevy_root = make_pkg(
        "psiv-bevy-preview",
        "1.0.0",
        None,
        &dir.path().join("bevy/Cargo.toml"),
        Some("MIT"),
    );
    let bevy_meta = metadata(
        vec![
            bevy_root,
            core.clone(),
            bevy_dep.clone(),
            shared.clone(),
            kit_audio.clone(),
        ],
        &["psiv-bevy-preview"],
        &[
            ("psiv-bevy-preview", vec![&core, &bevy_dep, &kit_audio]),
            ("psiv-core", vec![&shared]),
        ],
    );

    let pack_root = make_pkg(
        "psiv-pack",
        "1.0.0",
        None,
        &dir.path().join("rust/psiv-pack/Cargo.toml"),
        Some("MIT"),
    );
    let serde = make_pkg(
        "serde",
        "1.0.0",
        Some(notices::CRATES_IO),
        &dir.path().join("missing-serde").join("Cargo.toml"),
        Some("MIT OR Apache-2.0"),
    );
    let rust_meta = metadata(
        vec![pack_root, serde.clone()],
        &["psiv-pack"],
        &[("psiv-pack", vec![&serde])],
    );

    let commit = "d".repeat(40);
    let out = dir.path().join("notices");
    let written = write_bevy_notices(
        &out,
        BevyNoticesOptions {
            metadata: Some((bevy_meta, rust_meta)),
            rust_toolchain: Some(("rustc 9.9.9".to_owned(), sysroot)),
            psiv_commit: Some(&commit),
            kept_licenses: Some(&notices::kept_licenses_dir()),
        },
    )
    .expect("synthetic bevy notices");
    assert_eq!(written, vec![out.join(notices::NOTICES)]);
    let text = fs::read_to_string(&written[0]).unwrap();
    for present in [
        "1. Rust",
        "psiv and psiv-pack",
        "bevy-dep 1.0.0",
        "bevy-dep license",
        "shared 1.0.0",
        "kit-audio 1.0.0",
        "checkout kit license",
        "serde 1.0.0",
        "rustc 9.9.9",
        "Permission is hereby granted",
    ] {
        assert!(text.contains(present), "missing {present}");
    }
    assert!(!text.contains("psiv-core 1.0.0"), "{text}");
    assert!(!text.to_ascii_lowercase().contains("godot"), "{text}");
    assert_eq!(notices_problems(&text), Vec::<String>::new());
}

#[test]
fn live_bevy_notices_resolve_every_transitive_license() {
    let dir = scratch_dir("bevy-ntc-live");
    let out = dir.path().join("notices");
    let commit = "d".repeat(40);
    let result = write_bevy_notices(
        &out,
        BevyNoticesOptions {
            psiv_commit: Some(&commit),
            ..BevyNoticesOptions::default()
        },
    );
    let written = match result {
        Ok(paths) => paths,
        Err(err)
            if err.0.contains("offline")
                || err.0.contains("no matching package")
                || err.0.contains("failed to load source")
                || err.0.contains("failed to get")
                || err.0.contains("failed to select a version") =>
        {
            eprintln!("skipping live bevy metadata in offline sandbox: {}", err.0);
            return;
        }
        Err(err) => panic!("live bevy notices failed: {}", err.0),
    };
    assert_eq!(ALL_TARGETS.len(), 4);
    let text = fs::read_to_string(&written[0]).unwrap();
    assert!(text.len() > 10_000);
    for present in [
        "1. Rust",
        "psiv and psiv-pack",
        "bevy 0.20.1",
        "Boost Software License - Version 1.0",
        "MIT License",
    ] {
        assert!(text.contains(present), "missing {present}");
    }
    assert!(!text.to_ascii_lowercase().contains("godot"));
    assert_eq!(notices_problems(&text), Vec::<String>::new());
}

fn write_notices_dir(dir: &Path, text: &str) -> PathBuf {
    let notices_dir = dir.join("notices");
    fs::create_dir_all(&notices_dir).unwrap();
    fs::write(notices_dir.join(notices::NOTICES), text).unwrap();
    notices_dir
}

fn write_build_dir(dir: &Path, platform: &BevyPlatform) -> PathBuf {
    let build_dir = dir.join("build");
    fs::create_dir_all(&build_dir).unwrap();
    let (bevy, pack) = match platform.name {
        "linux" => ("psiv", "psiv-pack"),
        "windows" => ("PSIV.exe", "psiv-pack.exe"),
        _ => ("PSIV", "psiv-pack"),
    };
    fs::write(build_dir.join(bevy), b"bevy-binary").unwrap();
    fs::write(build_dir.join(pack), b"pack-binary").unwrap();
    build_dir
}

fn valid_notices_text() -> &'static str {
    "PSIV third-party notices\n1. Rust\nThe Rust Standard Library\n"
}

#[test]
fn linux_and_windows_archives_assemble_and_pass_check() {
    for platform in [BEVY_LINUX, BEVY_WINDOWS] {
        let dir = scratch_dir(&format!("bevy-asm-{}", platform.name));
        let build = write_build_dir(dir.path(), &platform);
        let notices_dir = write_notices_dir(dir.path(), valid_notices_text());
        let out = dir.path().join("archives");
        let archive = assemble(&platform, &build, &notices_dir, VERSION, &out).expect("assemble");
        assert_eq!(
            archive.file_name().unwrap().to_string_lossy(),
            format!(
                "PSIV-{VERSION}-{}-{}{}",
                platform.name, platform.arch, platform.suffix
            )
        );
        assert_eq!(
            check(&archive, &platform).expect("check"),
            Vec::<String>::new()
        );
        let stem = platform.archive_name(VERSION);
        let files = archive_files(&archive).unwrap();
        let expected: BTreeSet<String> = platform
            .files()
            .into_iter()
            .map(|name| format!("{stem}/{name}"))
            .collect();
        assert_eq!(files.keys().cloned().collect::<BTreeSet<_>>(), expected);
        for program in platform.programs() {
            assert_eq!(
                files.get(&format!("{stem}/{program}")),
                Some(&true),
                "{program}"
            );
        }
        let readme = if platform.suffix == ".tar.gz" {
            read_tar_gz_entry(&archive, &format!("{stem}/README.txt")).unwrap()
        } else {
            read_zip_entry(&archive, &format!("{stem}/README.txt")).unwrap()
        };
        assert_eq!(
            readme,
            fs::read(repo_root().join("docs/PLAYING.md")).unwrap()
        );
        let license = if platform.suffix == ".tar.gz" {
            read_tar_gz_entry(&archive, &format!("{stem}/LICENSE.txt")).unwrap()
        } else {
            read_zip_entry(&archive, &format!("{stem}/LICENSE.txt")).unwrap()
        };
        assert_eq!(license, fs::read(repo_root().join("LICENSE")).unwrap());
    }
}

fn synthetic_entries<'a>(files: &'a BTreeMap<String, (Vec<u8>, bool)>) -> Vec<ArchiveEntry<'a>> {
    files
        .iter()
        .map(|(name, (data, executable))| ArchiveEntry {
            name: name.as_str(),
            data: data.as_slice(),
            executable: *executable,
        })
        .collect()
}

fn write_synthetic_archive(
    dir: &Path,
    platform: &BevyPlatform,
    files: &BTreeMap<String, (Vec<u8>, bool)>,
) -> PathBuf {
    let path = dir.join(format!(
        "{}{}",
        platform.archive_name(VERSION),
        platform.suffix
    ));
    let entries = synthetic_entries(files);
    if platform.suffix == ".tar.gz" {
        write_tar_gz_entries(&path, &entries).unwrap();
    } else {
        write_zip_entries(&path, &entries).unwrap();
    }
    path
}

fn default_archive_files(platform: &BevyPlatform) -> BTreeMap<String, (Vec<u8>, bool)> {
    let stem = platform.archive_name(VERSION);
    let programs = platform.programs();
    let mut files = BTreeMap::new();
    for name in platform.files() {
        let data = if name == notices::NOTICES {
            valid_notices_text().as_bytes().to_vec()
        } else {
            vec![b'x']
        };
        let executable = programs.contains(&name);
        files.insert(format!("{stem}/{name}"), (data, executable));
    }
    files
}

#[test]
fn check_rejects_wrong_names_extras_missing_files_and_bad_notices() {
    let dir = scratch_dir("bevy-chk-neg");
    let platform = BEVY_LINUX;
    let stem = platform.archive_name(VERSION);
    let good = write_synthetic_archive(dir.path(), &platform, &default_archive_files(&platform));
    assert_eq!(check(&good, &platform).unwrap(), Vec::<String>::new());

    for bad_name in [
        format!("PSIV-{VERSION}-linux-x86_64.zip"),
        format!("PSIV-{VERSION}-windows-x86_64.tar.gz"),
        format!("OTHER-{VERSION}-linux-x86_64.tar.gz"),
        "PSIV--linux-x86_64.tar.gz".to_owned(),
    ] {
        let wrong = dir.join(&bad_name);
        fs::rename(&good, &wrong).unwrap();
        let problems = check(&wrong, &platform).unwrap();
        assert_eq!(problems.len(), 1, "{bad_name}: {problems:?}");
        assert!(
            problems[0].contains("not named"),
            "{bad_name}: {problems:?}"
        );
        fs::rename(&wrong, &good).unwrap();
    }

    let mut extra = default_archive_files(&platform);
    extra.insert(
        format!("{stem}/runtime-pack/manifest.json"),
        (b"{}".to_vec(), false),
    );
    let extra_arc = write_synthetic_archive(&dir.path().join("extra"), &platform, &extra);
    assert_eq!(
        check(&extra_arc, &platform).unwrap(),
        vec![format!("unexpected: {stem}/runtime-pack/manifest.json")]
    );

    let mut sound_core = default_archive_files(&platform);
    for name in ["ym3438.c", "ym3438.h"] {
        sound_core.insert(format!("{stem}/nuked-opn2/{name}"), (b"c".to_vec(), false));
    }
    let sound_arc = write_synthetic_archive(&dir.path().join("sound-core"), &platform, &sound_core);
    assert_eq!(
        check(&sound_arc, &platform).unwrap(),
        vec![
            format!("unexpected: {stem}/nuked-opn2/ym3438.c"),
            format!("unexpected: {stem}/nuked-opn2/ym3438.h"),
        ]
    );

    let mut missing = default_archive_files(&platform);
    missing.remove(&format!("{stem}/LICENSE.txt"));
    let missing_arc = write_synthetic_archive(&dir.path().join("missing"), &platform, &missing);
    assert_eq!(
        check(&missing_arc, &platform).unwrap(),
        vec![format!("missing: {stem}/LICENSE.txt")]
    );

    let mut noexec = default_archive_files(&platform);
    noexec.insert(format!("{stem}/psiv"), (b"x".to_vec(), false));
    let noexec_arc = write_synthetic_archive(&dir.path().join("noexec"), &platform, &noexec);
    let problem_text = check(&noexec_arc, &platform).unwrap().join("\n");
    assert!(problem_text.contains("not executable"), "{problem_text}");

    for (label, notices_text, needle) in [
        ("empty", "", "empty"),
        ("no-rust", "PSIV notices\n", "no Rust section"),
        ("godot", "1. Rust\nGodot Engine 4.7\n", "mentions Godot"),
    ] {
        let mut files = default_archive_files(&platform);
        files.insert(
            format!("{stem}/{}", notices::NOTICES),
            (notices_text.as_bytes().to_vec(), false),
        );
        let arc = write_synthetic_archive(&dir.path().join(label), &platform, &files);
        let problems = check(&arc, &platform).unwrap();
        assert!(
            problems.iter().any(|p| p.contains(needle)),
            "{label}: {problems:?}"
        );
    }
}

#[test]
fn macos_layout_and_archive_name_are_checked_without_requiring_code_resources() {
    let platform = BEVY_MACOS;
    let dir = scratch_dir("bevy-chk-macos");
    let stem = platform.archive_name(VERSION);
    let files = default_archive_files(&platform);
    assert!(files.contains_key(&format!("{stem}/PSIV.app/Contents/MacOS/PSIV")));
    assert!(files.contains_key(&format!("{stem}/PSIV.app/Contents/MacOS/psiv-pack")));
    assert!(files.contains_key(&format!("{stem}/PSIV.app/Contents/Info.plist")));
    let arc = write_synthetic_archive(dir.path(), &platform, &files);
    assert_eq!(check(&arc, &platform).unwrap(), Vec::<String>::new());

    let mut signed = default_archive_files(&platform);
    signed.insert(
        format!("{stem}/PSIV.app/Contents/_CodeSignature/CodeResources"),
        (b"sig".to_vec(), false),
    );
    let signed_arc = write_synthetic_archive(&dir.path().join("signed"), &platform, &signed);
    assert_eq!(check(&signed_arc, &platform).unwrap(), Vec::<String>::new());

    let mut extra = default_archive_files(&platform);
    extra.insert(
        format!("{stem}/PSIV.app/Contents/MacOS/other"),
        (b"x".to_vec(), true),
    );
    let extra_arc = write_synthetic_archive(&dir.path().join("extra"), &platform, &extra);
    assert_eq!(
        check(&extra_arc, &platform).unwrap(),
        vec![format!("unexpected: {stem}/PSIV.app/Contents/MacOS/other")]
    );
}

#[test]
fn macos_plist_names_the_correct_executable_and_version() {
    let plist = macos_info_plist("1.2.3-test");
    for expected in [
        "CFBundleExecutable",
        "<string>PSIV</string>",
        "com.tusanhomichi.psiv",
        "<string>1.2.3-test</string>",
        "NSHighResolutionCapable",
    ] {
        assert!(plist.contains(expected), "missing {expected}");
    }
    assert!(macos_info_plist("a&b").contains("a&amp;b"));
}

#[cfg(not(target_os = "macos"))]
#[test]
fn macos_is_assembled_on_macos_only() {
    let dir = scratch_dir("bevy-asm-mac-refusal");
    let build = write_build_dir(dir.path(), &BEVY_MACOS);
    let notices_dir = write_notices_dir(dir.path(), valid_notices_text());
    let err = assemble(
        &BEVY_MACOS,
        &build,
        &notices_dir,
        VERSION,
        &dir.path().join("out"),
    )
    .expect_err("macOS assemble must refuse on other hosts");
    assert!(err.0.contains("on macOS"), "{}", err.0);
}

#[test]
fn check_cli_exits_zero_on_valid_and_one_on_refusal_and_rejects_retired_commands() {
    let dir = scratch_dir("bevy-chk-cli");
    let platform = BEVY_LINUX;
    let stem = platform.archive_name(VERSION);
    let bin = env!("CARGO_BIN_EXE_psiv-release");

    let good = write_synthetic_archive(
        &dir.path().join("good"),
        &platform,
        &default_archive_files(&platform),
    );
    let ok = Command::new(bin)
        .args(["check", good.to_str().unwrap(), "--platform", "linux"])
        .output()
        .expect("run psiv-release check");
    assert_eq!(ok.status.code(), Some(0));

    let mut files = default_archive_files(&platform);
    files.insert(format!("{stem}/saves/x"), (b"x".to_vec(), false));
    let arc = write_synthetic_archive(dir.path(), &platform, &files);
    let fail = Command::new(bin)
        .args(["check", arc.to_str().unwrap(), "--platform", "linux"])
        .output()
        .expect("run psiv-release check bad");
    assert_eq!(fail.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&fail.stderr);
    assert!(stderr.contains("unexpected:"), "{stderr}");

    for retired in [
        "bevy-build",
        "bevy-notices",
        "bevy-assemble",
        "bevy-check",
        "bevy-smoke",
        "install-godot",
        "export",
        "linux-runtime",
    ] {
        let out = Command::new(bin)
            .arg(retired)
            .output()
            .expect("run retired command");
        assert_eq!(
            out.status.code(),
            Some(2),
            "retired subcommand {retired} must exit 2"
        );
    }
}

#[test]
fn every_platform_name_resolves_and_has_its_layout() {
    for platform in BEVY_PLATFORMS {
        let found = psiv_release::bevy::platform_by_name(platform.name).expect("platform lookup");
        assert_eq!(found.name, platform.name);
        assert!(found.files().contains(notices::NOTICES));
        assert!(found.files().contains("README.txt"));
        assert!(found.files().contains("LICENSE.txt"));
    }
    let err = psiv_release::bevy::platform_by_name("steamdeck").expect_err("unknown");
    assert!(err.0.contains("unknown platform"), "{}", err.0);
}
