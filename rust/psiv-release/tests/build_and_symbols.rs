use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use psiv_release::symbols::BUILD_SYMBOLS_FILE;
use psiv_release::{
    BUILD_STARTED, BUILDER_PACKAGE, CmdOutput, CmdSpec, LINUX, MACOS, NOT_THE_ROM, PLATFORMS,
    Platform, PlatformId, RECORDS_MARK, ReleaseError, SETUP_SHOWN, WINDOWS, build,
    godot_records_script, release_profile_symbol_problems, smoke,
};
use psiv_testkit::{repo_root, scratch_dir};

type BuildCall = (Vec<String>, BTreeMap<String, String>);

fn run_mock_build(platform: &Platform) -> (psiv_testkit::TempDir, Vec<BuildCall>, Vec<PathBuf>) {
    let dir = scratch_dir("bld-mock");
    let target_dir = dir.join("t");
    for target in platform.targets {
        let made = target_dir.join(target).join("release");
        fs::create_dir_all(&made).unwrap();
        for name in [platform.library, platform.builder] {
            fs::write(made.join(name), target.as_bytes()).unwrap();
        }
    }
    let mut base_env = BTreeMap::new();
    base_env.insert(
        "CARGO_TARGET_DIR".to_owned(),
        target_dir.to_string_lossy().into_owned(),
    );
    let mut calls = Vec::new();
    let made = build::build_with(
        platform,
        &dir.join("out"),
        &repo_root(),
        &base_env,
        &mut |spec| {
            calls.push((spec.argv(), spec.env.clone().unwrap_or_default()));
            Ok(CmdOutput {
                returncode: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            })
        },
    )
    .expect("mock build");
    (dir, calls, made)
}

#[test]
fn windows_links_the_c_runtime_statically() {
    let (_dir, calls, _) = run_mock_build(&WINDOWS);
    assert_eq!(calls.len(), 1);
    let (cmd, env) = &calls[0];
    assert_eq!(
        env.get("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS")
            .map(String::as_str),
        Some("-C target-feature=+crt-static")
    );
    assert!(cmd.iter().any(|s| s == "psiv-pack"));
}

#[test]
fn linux_builds_its_one_target_with_explicit_build_id_flag() {
    let (_dir, calls, made) = run_mock_build(&LINUX);
    assert_eq!(calls.len(), 1);
    let (cmd, env) = &calls[0];
    assert_eq!(
        env.get("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS")
            .map(String::as_str),
        Some("-C link-arg=-Wl,--build-id=sha1")
    );
    assert!(cmd.iter().any(|s| s == "--config"));
    assert!(
        cmd.iter()
            .any(|s| s == "profile.release.debug=\"line-tables-only\"")
    );
    for path in made {
        assert_eq!(fs::read(path).unwrap(), b"x86_64-unknown-linux-gnu");
    }
}

#[test]
fn linux_build_preserves_existing_target_rustflags() {
    let dir = scratch_dir("bld-rustflags");
    let target_dir = dir.join("t");
    let made = target_dir.join(LINUX.targets[0]).join("release");
    fs::create_dir_all(&made).unwrap();
    for name in [LINUX.library, LINUX.builder] {
        fs::write(made.join(name), LINUX.targets[0].as_bytes()).unwrap();
    }
    let mut base_env = BTreeMap::new();
    base_env.insert(
        "CARGO_TARGET_DIR".to_owned(),
        target_dir.to_string_lossy().into_owned(),
    );
    base_env.insert(
        "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS".to_owned(),
        "-C lto=thin".to_owned(),
    );
    let mut seen_env = BTreeMap::new();
    build::build_with(
        &LINUX,
        &dir.join("out"),
        &repo_root(),
        &base_env,
        &mut |spec| {
            seen_env = spec.env.clone().unwrap_or_default();
            Ok(CmdOutput {
                returncode: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            })
        },
    )
    .unwrap();
    assert_eq!(
        seen_env
            .get("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS")
            .map(String::as_str),
        Some("-C lto=thin -C link-arg=-Wl,--build-id=sha1")
    );
}

#[test]
fn non_linux_builds_do_not_enable_release_debug_override() {
    for platform in [WINDOWS, MACOS] {
        let dir = scratch_dir("bld-non-linux");
        let target_dir = dir.join("t");
        for target in platform.targets {
            let made = target_dir.join(target).join("release");
            fs::create_dir_all(&made).unwrap();
            for name in [platform.library, platform.builder] {
                fs::write(made.join(name), target.as_bytes()).unwrap();
            }
        }
        let mut base_env = BTreeMap::new();
        base_env.insert(
            "CARGO_TARGET_DIR".to_owned(),
            target_dir.to_string_lossy().into_owned(),
        );
        let mut cmds = Vec::new();
        build::build_with(
            &platform,
            &dir.join("out"),
            &repo_root(),
            &base_env,
            &mut |spec| {
                cmds.push(spec.argv());
                Ok(CmdOutput {
                    returncode: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                })
            },
        )
        .unwrap();
        for cmd in cmds {
            assert!(
                !cmd.iter()
                    .any(|a| a == "profile.release.debug=\"line-tables-only\"")
            );
        }
    }
}

#[test]
fn macos_joins_both_architectures() {
    let dir = scratch_dir("bld-macos");
    let target_dir = dir.join("t");
    for target in MACOS.targets {
        let made = target_dir.join(target).join("release");
        fs::create_dir_all(&made).unwrap();
        for name in [MACOS.library, MACOS.builder] {
            fs::write(made.join(name), target.as_bytes()).unwrap();
        }
    }
    let mut base_env = BTreeMap::new();
    base_env.insert(
        "CARGO_TARGET_DIR".to_owned(),
        target_dir.to_string_lossy().into_owned(),
    );
    let mut calls = Vec::new();
    build::build_with(
        &MACOS,
        &dir.join("out"),
        &repo_root(),
        &base_env,
        &mut |spec| {
            calls.push(spec.argv());
            Ok(CmdOutput {
                returncode: Some(0),
                stdout: String::new(),
                stderr: String::new(),
            })
        },
    )
    .unwrap();
    let builds: Vec<_> = calls.iter().filter(|c| c[0] == "cargo").collect();
    let joins: Vec<_> = calls.iter().filter(|c| c[0] == "lipo").collect();
    assert_eq!(builds.len(), 2);
    assert_eq!(joins.len(), 2);
    for join in joins {
        assert_eq!(
            join.iter().filter(|p| p.contains("apple-darwin")).count(),
            2
        );
    }
}

fn check_glibc_map(versions: &BTreeMap<&str, &str>) -> Result<(), ReleaseError> {
    let paths = vec![
        PathBuf::from("libpsiv_godot.so"),
        PathBuf::from("psiv-pack"),
    ];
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
    map.insert("libpsiv_godot.so", "Name: GLIBC_2.9\nName: GLIBC_2.41\n");
    map.insert("psiv-pack", "Name: GLIBC_2.34\n");
    check_glibc_map(&map).expect("<= 2.41 should pass");
}

#[test]
fn either_binary_requiring_newer_glibc_fails() {
    for binary in ["libpsiv_godot.so", "psiv-pack"] {
        let mut map = BTreeMap::new();
        map.insert("libpsiv_godot.so", "Name: GLIBC_2.34\n");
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
        map.insert("libpsiv_godot.so", text);
        map.insert("psiv-pack", text);
        let err = check_glibc_map(&map).expect_err("missing/private must fail");
        assert!(err.0.contains("missing public"), "{}", err.0);
    }
}

#[test]
fn linux_release_flags_keep_debug_line_tables_and_cargo_does_not_strip() {
    let manifest = fs::read_to_string(repo_root().join("rust/Cargo.toml")).unwrap();
    assert_eq!(
        release_profile_symbol_problems(&manifest, LINUX.rustflags),
        Vec::<String>::new()
    );
    for non_linux in [WINDOWS, MACOS] {
        assert!(!non_linux.rustflags.join(" ").contains("debuginfo="));
    }
}

#[test]
fn negative_controls_catch_missing_debug_or_stripping() {
    let manifest = fs::read_to_string(repo_root().join("rust/Cargo.toml")).unwrap();
    assert!(!release_profile_symbol_problems(&manifest, &[]).is_empty());
    let stripped = format!("{manifest}\n[profile.release]\nstrip = \"debuginfo\"\n");
    assert!(!release_profile_symbol_problems(&stripped, LINUX.rustflags).is_empty());
}

struct MockElfState {
    build_id: Option<String>,
    sections: BTreeSet<String>,
}

fn make_elf_state() -> BTreeMap<String, MockElfState> {
    let mut map = BTreeMap::new();
    for (name, hex) in [("libpsiv_godot.so", "aa"), ("psiv-pack", "bb")] {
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
    let lib = dir.join("libpsiv_godot.so");
    let builder = dir.join("psiv-pack");
    fs::write(&lib, b"\x7fELFlib").unwrap();
    fs::write(&builder, b"\x7fELFpack").unwrap();
    let mut state = make_elf_state();
    let (debug_paths, manifest_path) =
        build::preserve_linux_symbols(&[lib, builder], Some(dir.path()), &mut |spec| {
            Ok(run_elf_tool(&mut state, spec, false))
        })
        .expect("split symbols");
    let names: Vec<_> = debug_paths
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["libpsiv_godot.so.debug", "psiv-pack.debug"]);
    assert_eq!(
        manifest_path.file_name().unwrap().to_string_lossy(),
        BUILD_SYMBOLS_FILE
    );
    let manifest: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
    assert_eq!(
        manifest["binaries"]["libpsiv_godot.so"]["build_id"],
        "aa".repeat(20)
    );
    assert_eq!(
        manifest["binaries"]["psiv-pack"]["build_id"],
        "bb".repeat(20)
    );
    let expected_sha = psiv_release::sha256_file(&dir.join("libpsiv_godot.so.debug")).unwrap();
    assert_eq!(
        manifest["binaries"]["libpsiv_godot.so"]["debug_sha256"],
        expected_sha
    );
    assert!(!state["libpsiv_godot.so"].sections.contains(".debug_line"));
    assert!(
        state["libpsiv_godot.so"]
            .sections
            .contains(".gnu_debuglink")
    );
}

#[test]
fn negative_control_missing_build_id_fails() {
    let dir = scratch_dir("sym-no-id");
    let lib = dir.join("libpsiv_godot.so");
    fs::write(&lib, b"\x7fELFlib").unwrap();
    let mut state = make_elf_state();
    state.get_mut("libpsiv_godot.so").unwrap().build_id = None;
    let err = build::preserve_linux_symbols(&[lib], Some(dir.path()), &mut |spec| {
        Ok(run_elf_tool(&mut state, spec, false))
    })
    .expect_err("missing build-id must fail");
    assert!(err.0.contains("missing ELF GNU build-id"), "{}", err.0);
}

#[test]
fn negative_control_missing_debug_line_fails() {
    let dir = scratch_dir("sym-no-dbg");
    let lib = dir.join("libpsiv_godot.so");
    fs::write(&lib, b"\x7fELFlib").unwrap();
    let mut state = make_elf_state();
    state
        .get_mut("libpsiv_godot.so")
        .unwrap()
        .sections
        .remove(".debug_line");
    let err = build::preserve_linux_symbols(&[lib], Some(dir.path()), &mut |spec| {
        Ok(run_elf_tool(&mut state, spec, false))
    })
    .expect_err("missing debug_line must fail");
    assert!(err.0.contains("missing DWARF debug symbols"), "{}", err.0);
}

#[test]
fn negative_control_mismatched_debug_build_id_fails() {
    let dir = scratch_dir("sym-mismatch");
    let lib = dir.join("libpsiv_godot.so");
    fs::write(&lib, b"\x7fELFlib").unwrap();
    let mut state = make_elf_state();
    let err = build::preserve_linux_symbols(&[lib], Some(dir.path()), &mut |spec| {
        Ok(run_elf_tool(&mut state, spec, true))
    })
    .expect_err("mismatched debug id must fail");
    assert!(err.0.contains("does not match"), "{}", err.0);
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
    for platform in PLATFORMS {
        let expected = if platform.id == PlatformId::Windows {
            format!("{name}.exe")
        } else {
            name.to_owned()
        };
        assert_eq!(platform.builder, expected);
    }
}

#[test]
fn every_preset_exists_and_writes_what_release_expects() {
    let presets = fs::read_to_string(repo_root().join("godot/export_presets.cfg")).unwrap();
    let mut found = BTreeMap::new();
    let mut current_name: Option<String> = None;
    for line in presets.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("name=\"")
            && let Some(val) = rest.strip_suffix('"')
        {
            current_name = Some(val.to_owned());
        } else if let Some(rest) = trimmed.strip_prefix("export_path=\"")
            && let Some(val) = rest.strip_suffix('"')
            && let Some(name) = current_name.as_ref()
        {
            found.insert(name.clone(), val.to_owned());
        }
    }
    for platform in PLATFORMS {
        let path = found
            .get(platform.preset)
            .unwrap_or_else(|| panic!("missing preset {}", platform.preset));
        let base = path.rsplit('/').next().unwrap();
        assert_eq!(base, platform.export);
    }
}

#[test]
fn the_extension_file_names_every_platforms_library() {
    let ext = fs::read_to_string(repo_root().join("godot/psiv.gdextension")).unwrap();
    for (plat, key) in [
        (LINUX, "linux.release.x86_64"),
        (WINDOWS, "windows.release.x86_64"),
        (MACOS, "macos.release"),
    ] {
        let needle = format!("{key} = \"res://../rust/target/release/{}\"", plat.library);
        assert!(ext.contains(&needle), "missing {needle}");
    }
}

#[test]
fn the_smoke_test_waits_for_lines_the_setup_screen_writes() {
    let setup = fs::read_to_string(repo_root().join("rust/psiv-godot/src/pack_setup.rs")).unwrap();
    let rom = fs::read_to_string(repo_root().join("rust/psiv-pack/src/rom.rs")).unwrap();
    for text in [SETUP_SHOWN.trim_end(), BUILD_STARTED.trim_end()] {
        assert!(setup.contains(text), "missing {text}");
    }
    assert!(rom.contains(NOT_THE_ROM), "missing {NOT_THE_ROM}");
}

#[test]
fn the_records_script_prints_the_mark_export_reads() {
    let script = fs::read_to_string(godot_records_script()).unwrap();
    assert!(script.contains(&format!("\"{RECORDS_MARK}\"")));
}

#[test]
fn a_first_run_sees_only_its_own_save_directory() {
    let mut source = BTreeMap::new();
    source.insert("PSIV_RUNTIME_PACK".to_owned(), "/pack".to_owned());
    source.insert("PSIV_SAVE_DIR".to_owned(), "/s".to_owned());
    let env = smoke::first_run_environment(
        &PathBuf::from("/home/first"),
        &PathBuf::from("/scratch/saves"),
        None,
        &source,
        None,
    );
    let psiv_only: BTreeMap<_, _> = env
        .iter()
        .filter(|(k, _)| k.starts_with("PSIV_"))
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(psiv_only.len(), 1);
    assert_eq!(psiv_only.get("PSIV_SAVE_DIR"), Some(&"/scratch/saves"));
    let expected_appdata = PathBuf::from("/home/first").join("AppData");
    assert_eq!(
        env.get("APPDATA").map(String::as_str),
        Some(expected_appdata.to_string_lossy().as_ref())
    );
}
