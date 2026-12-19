use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use psiv_release::bevy::{BEVY_LINUX, BEVY_MACOS, BEVY_PLATFORMS, BEVY_WINDOWS};
use psiv_release::symbols::{BUILD_SYMBOLS_FILE, SymbolError, move_failure_dir};
use psiv_release::{
    BUILD_STARTED, BUILDER_PACKAGE, CmdOutput, CmdSpec, NOT_THE_ROM, PlatformId, ReleaseError,
    SETUP_SHOWN, build, release_profile_symbol_problems,
};
use psiv_testkit::{repo_root, scratch_dir};

fn check_glibc_map(versions: &BTreeMap<&str, &str>) -> Result<(), ReleaseError> {
    let paths = vec![PathBuf::from("psiv"), PathBuf::from("psiv-pack")];
    build::check_glibc(&paths, &mut |spec: &CmdSpec| {
        assert_eq!(&spec.argv()[..3], &["readelf", "--version-info", "--wide"]);
        let fname = PathBuf::from(spec.argv().last().unwrap())
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        Ok(CmdOutput {
            returncode: Some(0),
            stdout: versions[fname.as_str()].to_owned(),
            stderr: String::new(),
        })
    })
}

#[test]
fn both_binaries_allow_the_ceiling_and_compare_versions_numerically() {
    let mut map = BTreeMap::new();
    map.insert("psiv", "Name: GLIBC_2.9\nName: GLIBC_2.41\n");
    map.insert("psiv-pack", "Name: GLIBC_2.34\n");
    check_glibc_map(&map).expect("<= 2.41 should pass");
}

#[test]
fn either_binary_requiring_newer_glibc_fails() {
    for binary in ["psiv", "psiv-pack"] {
        let mut map = BTreeMap::new();
        map.insert("psiv", "Name: GLIBC_2.34\n");
        map.insert("psiv-pack", "Name: GLIBC_2.34\n");
        let boosted = "Name: GLIBC_2.34\nName: GLIBC_2.42\n";
        map.insert(binary, boosted);
        let err = check_glibc_map(&map).expect_err("2.42 must fail");
        assert!(err.0.contains(binary), "{}", err.0);
    }
}

#[test]
fn missing_or_private_version_requirements_fail() {
    for text in ["", "Name: GLIBC_2.34\nName: GLIBC_PRIVATE\n"] {
        let mut map = BTreeMap::new();
        map.insert("psiv", text);
        map.insert("psiv-pack", text);
        let err = check_glibc_map(&map).expect_err("missing/private must fail");
        assert!(err.0.contains("missing public"), "{}", err.0);
    }
}

#[test]
fn linux_release_flags_keep_debug_line_tables_and_cargo_does_not_strip() {
    for manifest_rel in ["rust/Cargo.toml", "bevy/Cargo.toml"] {
        let manifest = fs::read_to_string(repo_root().join(manifest_rel)).unwrap();
        assert_eq!(
            release_profile_symbol_problems(&manifest, BEVY_LINUX.rustflags),
            Vec::<String>::new(),
            "{manifest_rel}"
        );
    }
    for non_linux in [BEVY_WINDOWS, BEVY_MACOS] {
        assert!(!non_linux.rustflags.join(" ").contains("debuginfo="));
    }
}

#[test]
fn negative_controls_catch_missing_debug_or_stripping() {
    let manifest = fs::read_to_string(repo_root().join("rust/Cargo.toml")).unwrap();
    assert!(!release_profile_symbol_problems(&manifest, &[]).is_empty());
    let stripped = format!("{manifest}\n[profile.release]\nstrip = \"debuginfo\"\n");
    assert!(!release_profile_symbol_problems(&stripped, BEVY_LINUX.rustflags).is_empty());
}

struct MockElfState {
    build_id: Option<String>,
    sections: BTreeSet<String>,
}

fn make_elf_state() -> BTreeMap<String, MockElfState> {
    let mut map = BTreeMap::new();
    for (name, hex) in [("psiv", "aa"), ("psiv-pack", "bb")] {
        let mut sections = BTreeSet::new();
        sections.insert(".note.gnu.build-id".to_owned());
        sections.insert(".debug_line".to_owned());
        sections.insert(".symtab".to_owned());
        map.insert(
            name.to_owned(),
            MockElfState {
                build_id: Some(hex.repeat(20)),
                sections,
            },
        );
    }
    map
}

fn run_elf_tool(
    state: &mut BTreeMap<String, MockElfState>,
    spec: &CmdSpec,
    mutate_debug_id: bool,
) -> CmdOutput {
    let argv = spec.argv();
    let tool = argv[0].as_str();
    let last_name = PathBuf::from(argv.last().unwrap())
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    if tool == "readelf" && argv.iter().any(|a| a == "--notes") {
        let stdout = match state.get(&last_name).and_then(|s| s.build_id.as_deref()) {
            Some(bid) => format!("  GNU  0x14  NT_GNU_BUILD_ID\n    Build ID: {bid}\n"),
            None => String::new(),
        };
        return CmdOutput {
            returncode: Some(0),
            stdout,
            stderr: String::new(),
        };
    }
    if tool == "readelf" && argv.iter().any(|a| a == "--section-headers") {
        let sections: Vec<String> = state
            .get(&last_name)
            .map(|s| s.sections.iter().cloned().collect())
            .unwrap_or_default();
        let stdout = sections
            .iter()
            .enumerate()
            .map(|(i, name)| format!("  [{:2}] {name:<20} PROGBITS", i + 1))
            .collect::<Vec<_>>()
            .join("\n");
        return CmdOutput {
            returncode: Some(0),
            stdout,
            stderr: String::new(),
        };
    }
    if tool == "objcopy" && argv[1] == "--only-keep-debug" {
        let src = PathBuf::from(&argv[2]);
        let dst = PathBuf::from(&argv[3]);
        let mut bytes = b"debug:".to_vec();
        bytes.extend_from_slice(&fs::read(&src).unwrap());
        fs::write(&dst, bytes).unwrap();
        let src_name = src.file_name().unwrap().to_string_lossy().into_owned();
        let dst_name = dst.file_name().unwrap().to_string_lossy().into_owned();
        let mut sections = BTreeSet::new();
        sections.insert(".note.gnu.build-id".to_owned());
        sections.insert(".debug_line".to_owned());
        let bid = if mutate_debug_id {
            Some("cc".repeat(20))
        } else {
            state[&src_name].build_id.clone()
        };
        state.insert(
            dst_name,
            MockElfState {
                build_id: bid,
                sections,
            },
        );
        return CmdOutput {
            returncode: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        };
    }
    if tool == "objcopy" && argv[1] == "--strip-debug" {
        let target = PathBuf::from(&argv[2]);
        let name = target.file_name().unwrap().to_string_lossy().into_owned();
        state.get_mut(&name).unwrap().sections.remove(".debug_line");
        let mut bytes = b"stripped:".to_vec();
        bytes.extend_from_slice(&fs::read(&target).unwrap());
        fs::write(&target, bytes).unwrap();
        return CmdOutput {
            returncode: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        };
    }
    if tool == "objcopy" && argv[1].starts_with("--add-gnu-debuglink=") {
        let target = PathBuf::from(&argv[2]);
        let name = target.file_name().unwrap().to_string_lossy().into_owned();
        state
            .get_mut(&name)
            .unwrap()
            .sections
            .insert(".gnu_debuglink".to_owned());
        return CmdOutput {
            returncode: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        };
    }
    panic!("unexpected command: {argv:?}");
}

#[test]
fn splits_debug_files_preserves_build_ids_and_writes_manifest() {
    let dir = scratch_dir("sym-split");
    let game = dir.join("psiv");
    let builder = dir.join("psiv-pack");
    fs::write(&game, b"\x7fELFgame").unwrap();
    fs::write(&builder, b"\x7fELFpack").unwrap();
    let mut state = make_elf_state();
    let (debug_paths, manifest_path) =
        build::preserve_linux_symbols(&[game, builder], Some(dir.path()), &mut |spec| {
            Ok(run_elf_tool(&mut state, spec, false))
        })
        .expect("split symbols");
    let names: Vec<_> = debug_paths
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["psiv.debug", "psiv-pack.debug"]);
    assert_eq!(
        manifest_path.file_name().unwrap().to_string_lossy(),
        BUILD_SYMBOLS_FILE
    );
    let manifest: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["binaries"]["psiv"]["build_id"], "aa".repeat(20));
    assert_eq!(
        manifest["binaries"]["psiv-pack"]["build_id"],
        "bb".repeat(20)
    );
    let expected_sha = psiv_release::sha256_file(&dir.join("psiv.debug")).unwrap();
    assert_eq!(manifest["binaries"]["psiv"]["debug_sha256"], expected_sha);
    assert!(!state["psiv"].sections.contains(".debug_line"));
    assert!(state["psiv"].sections.contains(".gnu_debuglink"));
}

#[test]
fn negative_control_missing_build_id_fails() {
    let dir = scratch_dir("sym-no-id");
    let game = dir.join("psiv");
    fs::write(&game, b"\x7fELFgame").unwrap();
    let mut state = make_elf_state();
    state.get_mut("psiv").unwrap().build_id = None;
    let err = build::preserve_linux_symbols(&[game], Some(dir.path()), &mut |spec| {
        Ok(run_elf_tool(&mut state, spec, false))
    })
    .expect_err("missing build-id must fail");
    assert!(err.0.contains("missing ELF GNU build-id"), "{}", err.0);
}

#[test]
fn negative_control_missing_debug_line_fails() {
    let dir = scratch_dir("sym-no-dbg");
    let game = dir.join("psiv");
    fs::write(&game, b"\x7fELFgame").unwrap();
    let mut state = make_elf_state();
    state
        .get_mut("psiv")
        .unwrap()
        .sections
        .remove(".debug_line");
    let err = build::preserve_linux_symbols(&[game], Some(dir.path()), &mut |spec| {
        Ok(run_elf_tool(&mut state, spec, false))
    })
    .expect_err("missing debug_line must fail");
    assert!(err.0.contains("missing DWARF debug symbols"), "{}", err.0);
}

#[test]
fn negative_control_mismatched_debug_build_id_fails() {
    let dir = scratch_dir("sym-mismatch");
    let game = dir.join("psiv");
    fs::write(&game, b"\x7fELFgame").unwrap();
    let mut state = make_elf_state();
    let err = build::preserve_linux_symbols(&[game], Some(dir.path()), &mut |spec| {
        Ok(run_elf_tool(&mut state, spec, true))
    })
    .expect_err("mismatched debug id must fail");
    assert!(err.0.contains("does not match"), "{}", err.0);
}

#[test]
fn move_failure_dir_refuses_non_empty_dir_and_keeps_both() {
    let dir = scratch_dir("smk-mv-refuse");
    let existing = dir.join("prior");
    fs::create_dir_all(&existing).unwrap();
    fs::write(existing.join("keep.txt"), "old\n").unwrap();
    let scratch = dir.join("scratch-new");
    fs::create_dir_all(&scratch).unwrap();
    fs::write(scratch.join("new.txt"), "new\n").unwrap();
    let err: SymbolError = move_failure_dir(&scratch, Some(&existing)).expect_err("must refuse");
    assert!(err.0.contains("refusing to overwrite"), "{}", err.0);
    assert_eq!(
        fs::read_to_string(existing.join("keep.txt")).unwrap(),
        "old\n"
    );
    assert_eq!(
        fs::read_to_string(scratch.join("new.txt")).unwrap(),
        "new\n"
    );
}

#[test]
fn the_builder_is_the_one_the_setup_screen_runs() {
    let pack_toml = fs::read_to_string(repo_root().join("rust/psiv-pack/Cargo.toml")).unwrap();
    let bin_section = pack_toml.split("[[bin]]").nth(1).expect("[[bin]] section");
    let name_line = bin_section
        .lines()
        .find(|l| l.trim_start().starts_with("name"))
        .expect("bin name line");
    let name = name_line.split('"').nth(1).expect("quoted bin name");
    assert_eq!(name, BUILDER_PACKAGE);
    let install = fs::read_to_string(repo_root().join("rust/psiv-shell/src/install.rs")).unwrap();
    assert!(install.contains(&format!("-p {name} --")));
    for platform in BEVY_PLATFORMS {
        let expected = match platform.id {
            PlatformId::Windows => format!("{name}.exe"),
            PlatformId::MacOs => format!("PSIV.app/Contents/MacOS/{name}"),
            PlatformId::Linux => name.to_owned(),
        };
        assert_eq!(platform.builder, expected);
    }
}

#[test]
fn the_smoke_test_waits_for_lines_the_launcher_and_builder_write() {
    let launcher = fs::read_to_string(repo_root().join("bevy/src/launcher.rs")).unwrap();
    let rom = fs::read_to_string(repo_root().join("rust/psiv-pack/src/rom.rs")).unwrap();
    for text in [SETUP_SHOWN.trim_end(), BUILD_STARTED.trim_end()] {
        assert!(launcher.contains(text), "missing {text}");
    }
    assert!(rom.contains(NOT_THE_ROM), "missing {NOT_THE_ROM}");
}
