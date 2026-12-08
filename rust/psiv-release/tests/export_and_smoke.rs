use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use psiv_release::archive::{ArchiveEntry, write_tar_gz_entries};
use psiv_release::godot::{self, RunRoot};
use psiv_release::symbols::{
    BUILD_SYMBOLS_FILE, EXPORT_METADATA_FILE, FAILURE_REPORT_FILE, SymbolError, move_failure_dir,
};
use psiv_release::{
    BUILD_STARTED, CmdOutput, CmdSpec, ExecError, LINUX, NOT_THE_ROM, NOT_THE_ROM_NAME, PLATFORMS,
    RECORDS_MARK, ReleaseError, SETUP_SHOWN, WINDOWS, XVFB_SERVER_ARGS, build, sha256_file,
    smoke::{self, SmokeOptions},
};
use psiv_testkit::scratch_dir;

const VERSION: &str = "1.2.3";

fn make_libraries(dir: &Path) -> PathBuf {
    let libraries = dir.join("libraries");
    fs::create_dir_all(&libraries).unwrap();
    for platform in PLATFORMS {
        fs::write(libraries.join(platform.library), [0_u8]).unwrap();
    }
    libraries
}

fn mock_run_root(root: &Path, profile: &str, library: &Path) -> Result<RunRoot, ReleaseError> {
    let snapshot = root
        .join("lib")
        .join(profile)
        .join(library.file_name().unwrap());
    fs::create_dir_all(snapshot.parent().unwrap()).unwrap();
    fs::copy(library, &snapshot).unwrap();
    Ok(RunRoot {
        root: root.to_path_buf(),
        projects: vec![root.join("godot")],
        library: snapshot,
    })
}

fn mock_godot_runner(
    project: &Path,
    commands: &mut Vec<Vec<String>>,
    spec: &CmdSpec,
) -> Result<CmdOutput, ReleaseError> {
    let argv = spec.argv();
    commands.push(argv.clone());
    if let Some(idx) = argv.iter().position(|a| a == "--export-release") {
        let preset = argv[idx + 1].as_str();
        let platform = PLATFORMS
            .iter()
            .find(|p| p.preset == preset)
            .expect("matching preset");
        let last = PathBuf::from(argv.last().unwrap());
        let target = if last.is_absolute() {
            last
        } else {
            project.join(last)
        };
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, [0_u8]).unwrap();
        if platform.name != "macos" {
            fs::write(target.parent().unwrap().join(platform.library), [0_u8]).unwrap();
        }
        return Ok(CmdOutput {
            returncode: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        });
    }
    Ok(CmdOutput {
        returncode: Some(0),
        stdout: format!("{RECORDS_MARK}{{}}\n"),
        stderr: String::new(),
    })
}

#[test]
fn a_relative_destination_is_written_where_the_caller_is() {
    let dir = scratch_dir("exp-rel");
    let libraries = make_libraries(dir.path());
    let project = dir.join("run/godot");
    let mut commands = Vec::new();
    let mut run_root_dir: Option<PathBuf> = None;

    let mut req = || Ok(());
    let mut create = |root: &Path, profile: &str, lib: &Path| {
        run_root_dir = Some(root.to_path_buf());
        mock_run_root(root, profile, lib)
    };
    let mut remove = |_root: &Path| Ok(());
    let mut cmd = |_rr: &RunRoot, args: &[&str]| Ok(CmdSpec::new("godot", args.iter().copied()));
    let mut runner = |spec: &CmdSpec| mock_godot_runner(&project, &mut commands, spec);
    let mut env = build::ExportEnv {
        require: &mut req,
        create_run_root: &mut create,
        remove_run_root: &mut remove,
        make_cmd: &mut cmd,
        runner: &mut runner,
        cwd: Some(dir.path()),
        xdg_data_home: None,
    };

    let exports =
        build::export_with(&libraries, Path::new("out"), None, true, &mut env).expect("export");
    for platform in PLATFORMS {
        assert_eq!(
            exports.get(platform.name),
            Some(&dir.join("out").join(platform.name))
        );
        assert!(
            dir.join("out")
                .join(platform.name)
                .join(platform.export)
                .is_file()
        );
    }
    assert!(dir.join("out/godot.json").is_file());
    assert!(dir.join("out").join(EXPORT_METADATA_FILE).is_file());
    let scratch_root = run_root_dir.unwrap().parent().unwrap().to_path_buf();
    assert!(
        !scratch_root.exists(),
        "scratch dir leaked: {}",
        scratch_root.display()
    );
}

#[test]
fn export_records_template_version_sha_and_copies_sidecar_symbols() {
    let dir = scratch_dir("exp-meta");
    let libraries = make_libraries(dir.path());
    fs::write(libraries.join("libpsiv_godot.so.debug"), b"dwarf-symbols").unwrap();
    fs::write(libraries.join(BUILD_SYMBOLS_FILE), "{\"binaries\":{}}\n").unwrap();
    let xdg = dir.join("xdg");
    let pinned = godot::pinned_info_from_repo().unwrap();
    let tpl_dir = xdg
        .join("godot")
        .join("export_templates")
        .join(format!("{}.stable", pinned.version));
    fs::create_dir_all(&tpl_dir).unwrap();
    fs::write(
        tpl_dir.join("version.txt"),
        format!("{}.stable\n", pinned.version),
    )
    .unwrap();
    fs::write(tpl_dir.join(LINUX.template), b"linux-template-bytes").unwrap();

    let project = dir.join("run/godot");
    let mut commands = Vec::new();
    let mut req = || Ok(());
    let mut create = |root: &Path, profile: &str, lib: &Path| mock_run_root(root, profile, lib);
    let mut remove = |_root: &Path| Ok(());
    let mut cmd = |_rr: &RunRoot, args: &[&str]| Ok(CmdSpec::new("godot", args.iter().copied()));
    let mut runner = |spec: &CmdSpec| mock_godot_runner(&project, &mut commands, spec);
    let mut env = build::ExportEnv {
        require: &mut req,
        create_run_root: &mut create,
        remove_run_root: &mut remove,
        make_cmd: &mut cmd,
        runner: &mut runner,
        cwd: Some(dir.path()),
        xdg_data_home: Some(&xdg),
    };

    build::export_with(&libraries, Path::new("out"), None, true, &mut env).expect("export");
    let meta: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(dir.join("out").join(EXPORT_METADATA_FILE)).unwrap(),
    )
    .unwrap();
    assert_eq!(meta["godot_version"], pinned.version);
    assert_eq!(
        meta["templates"]["sha512"],
        pinned.templates.unwrap().sha512
    );
    assert_eq!(
        meta["templates"]["version_txt"],
        format!("{}.stable", pinned.version)
    );
    assert_eq!(
        meta["templates"]["files"]["linux"]["sha256"],
        sha256_file(&tpl_dir.join(LINUX.template)).unwrap()
    );
    let mut sym_files: Vec<String> = meta["symbols"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["file"].as_str().unwrap().to_owned())
        .collect();
    sym_files.sort();
    assert_eq!(
        sym_files,
        vec![BUILD_SYMBOLS_FILE, "libpsiv_godot.so.debug"]
    );
    assert!(dir.join("out/symbols/libpsiv_godot.so.debug").is_file());
}

#[test]
fn export_retains_failure_dir_on_crash_and_cleans_up_when_disabled() {
    let dir = scratch_dir("exp-crash");
    let libraries = make_libraries(dir.path());
    let kept_dir = dir.join("export-fail");
    let scratch_used: std::cell::RefCell<Option<PathBuf>> = std::cell::RefCell::new(None);

    let mut req = || Ok(());
    let mut create = |root: &Path, profile: &str, lib: &Path| {
        *scratch_used.borrow_mut() = Some(root.parent().unwrap().to_path_buf());
        mock_run_root(root, profile, lib)
    };
    let mut remove = |_root: &Path| Ok(());
    let mut cmd = |_rr: &RunRoot, args: &[&str]| Ok(CmdSpec::new("godot", args.iter().copied()));
    let mut crash =
        |_spec: &CmdSpec| Err(ReleaseError("godot --export-release crashed".to_owned()));
    let mut env = build::ExportEnv {
        require: &mut req,
        create_run_root: &mut create,
        remove_run_root: &mut remove,
        make_cmd: &mut cmd,
        runner: &mut crash,
        cwd: Some(dir.path()),
        xdg_data_home: None,
    };

    let err = build::export_with(
        &libraries,
        Path::new("out"),
        Some(&kept_dir),
        true,
        &mut env,
    )
    .expect_err("crash must fail");
    assert!(err.0.contains("retained failure directory:"), "{}", err.0);
    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(kept_dir.join(FAILURE_REPORT_FILE)).unwrap())
            .unwrap();
    assert_eq!(report["stage"], "export");
    assert_eq!(
        report["godot"]["version"],
        godot::pinned_info_from_repo().unwrap().version
    );

    *scratch_used.borrow_mut() = None;
    let err2 = build::export_with(&libraries, Path::new("out"), None, false, &mut env)
        .expect_err("crash without keep must fail");
    assert!(
        !err2.0.contains("retained failure directory:"),
        "{}",
        err2.0
    );
    let root = scratch_used.borrow().clone().unwrap();
    assert!(
        !root.exists(),
        "scratch dir not removed: {}",
        root.display()
    );
}

fn linux_smoke_archive(dir: &Path) -> PathBuf {
    let platform = LINUX;
    let folder = platform.archive_name(VERSION);
    let programs = platform.programs();
    let entries: Vec<ArchiveEntry<'_>> = platform
        .files()
        .into_iter()
        .map(|name| {
            let full = Box::leak(format!("{folder}/{name}").into_boxed_str());
            ArchiveEntry {
                name: full,
                data: b"x",
                executable: programs.contains(&name),
            }
        })
        .collect();
    let arc = dir.join(format!("{folder}{}", platform.suffix));
    write_tar_gz_entries(&arc, &entries).unwrap();
    arc
}

fn fake_game_runner<'a>(
    code: i32,
    logged: &'a str,
    commands: &'a mut Vec<Vec<String>>,
    envs: &'a mut Vec<BTreeMap<String, String>>,
) -> impl FnMut(&CmdSpec) -> Result<CmdOutput, ExecError> + 'a {
    move |spec: &CmdSpec| {
        let argv = spec.argv();
        commands.push(argv.clone());
        envs.push(spec.env.clone().unwrap_or_default());
        let idx = argv.iter().position(|a| a == "--log-file").unwrap();
        let log_path = PathBuf::from(&argv[idx + 1]);
        let content =
            format!("{logged}{SETUP_SHOWN}x\n{BUILD_STARTED}x\n{NOT_THE_ROM_NAME} {NOT_THE_ROM}\n");
        fs::write(&log_path, content).unwrap();
        Ok(CmdOutput {
            returncode: Some(code),
            stdout: String::new(),
            stderr: "Segmentation fault\n".to_owned(),
        })
    }
}

fn default_smoke_opts() -> SmokeOptions {
    let mut base_env = BTreeMap::new();
    base_env.insert("PSIV_SAVE_DIR".to_owned(), "/developer/saves".to_owned());
    SmokeOptions {
        base_env: Some(base_env),
        is_linux: Some(true),
        has_xvfb: Some(true),
        use_ditto: Some(false),
        ..SmokeOptions::default()
    }
}

#[test]
fn a_clean_exit_with_the_lines_passes() {
    let dir = scratch_dir("smk-clean");
    let arc = linux_smoke_archive(dir.path());
    let mut commands = Vec::new();
    let mut envs = Vec::new();
    let shown = smoke::smoke_with(
        &arc,
        &LINUX,
        &default_smoke_opts(),
        &mut fake_game_runner(0, "", &mut commands, &mut envs),
    )
    .expect("clean smoke");
    assert!(!shown.is_empty());
    let saves = PathBuf::from(&envs[0]["PSIV_SAVE_DIR"]);
    let scratch_root = saves.parent().unwrap().parent().unwrap();
    assert!(
        !scratch_root.exists(),
        "scratch dir not cleaned: {}",
        scratch_root.display()
    );
}

#[test]
fn a_first_run_that_logs_an_error_fails() {
    let dir = scratch_dir("smk-log-err");
    let arc = linux_smoke_archive(dir.path());
    let mut commands = Vec::new();
    let mut envs = Vec::new();
    let logged = "ERROR: runtime pack failed to load from /p: could not read /p/manifest.json: No such file or directory (os error 2)\n\
                  at: <psiv_godot::Field as INode2D>::ready (psiv-godot/src/lib.rs:371)\n";
    let mut opts = default_smoke_opts();
    opts.keep_on_failure = false;
    let err = smoke::smoke_with(
        &arc,
        &LINUX,
        &opts,
        &mut fake_game_runner(0, logged, &mut commands, &mut envs),
    )
    .expect_err("logged ERROR must fail");
    assert!(err.0.contains("setup run logged an error"), "{}", err.0);
}

#[test]
fn a_warning_is_not_an_error() {
    let dir = scratch_dir("smk-warn");
    let arc = linux_smoke_archive(dir.path());
    let mut commands = Vec::new();
    let mut envs = Vec::new();
    let logged = "WARNING: All audio drivers failed, falling back to the dummy driver.\n\
                  at: initialize (servers/audio/audio_server.cpp:258)\n";
    let shown = smoke::smoke_with(
        &arc,
        &LINUX,
        &default_smoke_opts(),
        &mut fake_game_runner(0, logged, &mut commands, &mut envs),
    )
    .expect("warning must pass");
    assert!(!shown.is_empty());
}

#[test]
fn a_crash_after_the_lines_fails_and_retains_unpacked_export_logs_and_symbols() {
    let dir = scratch_dir("smk-crash");
    let arc = linux_smoke_archive(dir.path());
    let sym_dir = dir.join("syms");
    fs::create_dir_all(&sym_dir).unwrap();
    fs::write(sym_dir.join("libpsiv_godot.so.debug"), b"dwarf-bytes").unwrap();
    let mut opts = default_smoke_opts();
    opts.symbols_dir = Some(sym_dir);
    let mut commands = Vec::new();
    let mut envs = Vec::new();

    let err = smoke::smoke_with(
        &arc,
        &LINUX,
        &opts,
        &mut fake_game_runner(-11, "", &mut commands, &mut envs),
    )
    .expect_err("crash must fail");
    assert!(err.0.contains("setup run exited -11"), "{}", err.0);
    let kept_str = err
        .0
        .lines()
        .find_map(|l| l.strip_prefix("retained failure directory: "))
        .expect("retained directory line");
    let kept = PathBuf::from(kept_str);
    assert!(kept.is_dir());
    let run_root = kept.join("first run (portabilité)");
    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(run_root.join(FAILURE_REPORT_FILE)).unwrap())
            .unwrap();
    assert_eq!(report["returncode"], -11);
    assert_eq!(report["signal"], "SIGSEGV");
    assert_eq!(
        report["godot"]["templates"]["sha512"],
        godot::pinned_info_from_repo()
            .unwrap()
            .templates
            .unwrap()
            .sha512
    );
    assert!(Path::new(report["executable"].as_str().unwrap()).is_file());
    assert!(Path::new(report["library"].as_str().unwrap()).is_file());
    assert!(Path::new(report["log_file"].as_str().unwrap()).is_file());
    assert!(
        fs::read_to_string(report["stderr_file"].as_str().unwrap())
            .unwrap()
            .contains("Segmentation fault")
    );
    assert!(run_root.join("symbols/libpsiv_godot.so.debug").is_file());
    let _ = fs::remove_dir_all(&kept);
}

#[test]
fn smoke_moves_retained_artifacts_to_requested_failure_dir() {
    let dir = scratch_dir("smk-move");
    let arc = linux_smoke_archive(dir.path());
    let target = dir.join("kept-crash");
    let mut opts = default_smoke_opts();
    opts.failure_dir = Some(target.clone());
    let mut commands = Vec::new();
    let mut envs = Vec::new();

    let err = smoke::smoke_with(
        &arc,
        &LINUX,
        &opts,
        &mut fake_game_runner(-11, "", &mut commands, &mut envs),
    )
    .expect_err("crash must fail");
    let canon_target = target.canonicalize().unwrap();
    assert!(
        err.0.contains(canon_target.to_string_lossy().as_ref()),
        "{}",
        err.0
    );
    let report: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(
            target
                .join("first run (portabilité)")
                .join(FAILURE_REPORT_FILE),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        report["retained_dir"],
        canon_target.to_string_lossy().as_ref()
    );
    assert!(
        report["executable"]
            .as_str()
            .unwrap()
            .starts_with(canon_target.to_string_lossy().as_ref())
    );
    assert!(Path::new(report["executable"].as_str().unwrap()).is_file());
    let saves = PathBuf::from(&envs[0]["PSIV_SAVE_DIR"]);
    let scratch_root = saves.parent().unwrap().parent().unwrap();
    assert!(!scratch_root.exists());
}

#[test]
fn smoke_refuses_non_empty_failure_dir_without_deleting_it() {
    let dir = scratch_dir("smk-refuse");
    let arc = linux_smoke_archive(dir.path());
    let existing = dir.join("prior-crash");
    fs::create_dir_all(&existing).unwrap();
    let kept_file = existing.join("earlier.log");
    fs::write(&kept_file, "earlier evidence\n").unwrap();
    let mut opts = default_smoke_opts();
    opts.failure_dir = Some(existing);
    let mut commands = Vec::new();
    let mut envs = Vec::new();

    let err = smoke::smoke_with(
        &arc,
        &LINUX,
        &opts,
        &mut fake_game_runner(-11, "", &mut commands, &mut envs),
    )
    .expect_err("non-empty failure dir must fail");
    assert!(err.0.contains("non-empty failure directory"), "{}", err.0);
    assert_eq!(
        fs::read_to_string(&kept_file).unwrap(),
        "earlier evidence\n"
    );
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
fn smoke_retains_artifacts_when_launch_raises_oserror() {
    let dir = scratch_dir("smk-oserr");
    let arc = linux_smoke_archive(dir.path());
    let target = dir.join("launch-fail");
    let mut opts = default_smoke_opts();
    opts.failure_dir = Some(target.clone());
    let mut bad_exec = |_spec: &CmdSpec| Err(ExecError::Spawn("Exec format error".to_owned()));

    let err = smoke::smoke_with(&arc, &LINUX, &opts, &mut bad_exec).expect_err("oserror fails");
    assert!(err.0.contains("Exec format error"), "{}", err.0);
    let report: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(
            target
                .join("first run (portabilité)")
                .join(FAILURE_REPORT_FILE),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(report["step"], "setup");
    assert!(report["returncode"].is_null());
    assert!(Path::new(report["executable"].as_str().unwrap()).is_file());
    assert!(
        fs::read_to_string(report["stderr_file"].as_str().unwrap())
            .unwrap()
            .contains("Exec format error")
    );
}

#[test]
fn negative_control_smoke_cleans_up_crash_when_keep_on_failure_is_false() {
    let dir = scratch_dir("smk-nokeep");
    let arc = linux_smoke_archive(dir.path());
    let mut opts = default_smoke_opts();
    opts.keep_on_failure = false;
    let mut commands = Vec::new();
    let mut envs = Vec::new();

    let err = smoke::smoke_with(
        &arc,
        &LINUX,
        &opts,
        &mut fake_game_runner(-11, "", &mut commands, &mut envs),
    )
    .expect_err("crash must fail");
    assert!(err.0.contains("setup run exited -11"), "{}", err.0);
    assert!(!err.0.contains("retained failure directory:"), "{}", err.0);
    let saves = PathBuf::from(&envs[0]["PSIV_SAVE_DIR"]);
    let scratch_root = saves.parent().unwrap().parent().unwrap();
    assert!(!scratch_root.exists());
}

#[test]
fn a_clean_exit_without_the_setup_screen_fails() {
    let dir = scratch_dir("smk-nosetup");
    let arc = linux_smoke_archive(dir.path());
    let mut opts = default_smoke_opts();
    opts.keep_on_failure = false;
    let mut no_setup = |_spec: &CmdSpec| {
        Ok(CmdOutput {
            returncode: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        })
    };
    let err = smoke::smoke_with(&arc, &LINUX, &opts, &mut no_setup).expect_err("must fail");
    assert!(err.0.contains("never showed"), "{}", err.0);
}

#[test]
fn executable_rom_and_saves_exercise_non_ascii_paths() {
    let dir = scratch_dir("smk-nonascii");
    let arc = linux_smoke_archive(dir.path());
    let mut commands = Vec::new();
    let mut envs = Vec::new();
    smoke::smoke_with(
        &arc,
        &LINUX,
        &default_smoke_opts(),
        &mut fake_game_runner(0, "", &mut commands, &mut envs),
    )
    .expect("clean smoke");
    for command in &commands {
        assert!(
            command[0].contains("first run (portabilité)"),
            "{command:?}"
        );
    }
    let last_arg = PathBuf::from(commands.last().unwrap().last().unwrap());
    assert_eq!(
        last_arg.file_name().unwrap().to_string_lossy(),
        NOT_THE_ROM_NAME
    );
}

#[test]
fn each_run_has_its_own_scratch_save_directory() {
    let dir = scratch_dir("smk-saves");
    let arc = linux_smoke_archive(dir.path());
    let mut commands = Vec::new();
    let mut envs = Vec::new();
    smoke::smoke_with(
        &arc,
        &LINUX,
        &default_smoke_opts(),
        &mut fake_game_runner(0, "", &mut commands, &mut envs),
    )
    .expect("clean smoke");
    assert_eq!(envs.len(), 2);
    for env in envs {
        let saves = PathBuf::from(env.get("PSIV_SAVE_DIR").unwrap());
        assert_eq!(saves.file_name().unwrap().to_string_lossy(), "saves");
        assert_eq!(
            saves
                .parent()
                .unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy(),
            "first run (portabilité)"
        );
        assert!(
            saves
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("psiv-smoke-")
        );
    }
}

#[test]
fn xvfb_mode_runs_under_xvfb_with_software_gl_and_records_runtime_env_on_crash() {
    let dir = scratch_dir("smk-xvfb");
    let arc = linux_smoke_archive(dir.path());
    let mut base_env = BTreeMap::new();
    base_env.insert("XAUTHORITY".to_owned(), "/tmp/host-xauth".to_owned());
    let mut opts = default_smoke_opts();
    opts.base_env = Some(base_env);
    opts.display = "xvfb".to_owned();
    opts.rendering_driver = Some("opengl3_es".to_owned());

    let mut seen_cmds = Vec::new();
    let mut seen_envs = Vec::new();
    smoke::smoke_with(
        &arc,
        &LINUX,
        &opts,
        &mut fake_game_runner(0, "", &mut seen_cmds, &mut seen_envs),
    )
    .expect("xvfb smoke");
    assert_eq!(
        &seen_cmds[0][..4],
        &["xvfb-run", "-a", "-s", XVFB_SERVER_ARGS]
    );
    assert!(seen_cmds[0].iter().any(|a| a == "--rendering-driver"));
    assert!(seen_cmds[0].iter().any(|a| a == "opengl3_es"));
    assert!(!seen_cmds[0].iter().any(|a| a == "--headless"));
    assert_eq!(
        seen_envs[0]
            .get("LIBGL_ALWAYS_SOFTWARE")
            .map(String::as_str),
        Some("1")
    );
    assert!(!seen_envs[0].contains_key("XAUTHORITY"));

    // Also verify runtime_env is recorded in failure.json on xvfb crash.
    let fail_dir = dir.join("xvfb-crash");
    opts.failure_dir = Some(fail_dir.clone());
    seen_cmds.clear();
    seen_envs.clear();
    let err = smoke::smoke_with(
        &arc,
        &LINUX,
        &opts,
        &mut fake_game_runner(-11, "", &mut seen_cmds, &mut seen_envs),
    )
    .expect_err("crash must fail");
    assert!(err.0.contains("setup run exited -11"));
    let report: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(
            fail_dir
                .join("first run (portabilité)")
                .join(FAILURE_REPORT_FILE),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(report["runtime_env"]["LIBGL_ALWAYS_SOFTWARE"], "1");
}

#[test]
fn negative_controls_reject_invalid_display_and_driver_combinations() {
    let dir = scratch_dir("smk-bad-disp");
    let arc = linux_smoke_archive(dir.path());
    let mut noop = |_spec: &CmdSpec| unreachable!("should fail before launch");

    let mut o1 = default_smoke_opts();
    o1.rendering_driver = Some("opengl3_es".to_owned());
    let err1 = smoke::smoke_with(&arc, &LINUX, &o1, &mut noop).expect_err("headless+driver fails");
    assert!(err1.0.contains("--display xvfb"), "{}", err1.0);

    let mut o2 = default_smoke_opts();
    o2.display = "xvfb".to_owned();
    let err2 = smoke::smoke_with(&arc, &WINDOWS, &o2, &mut noop).expect_err("windows+xvfb fails");
    assert!(err2.0.contains("Linux only"), "{}", err2.0);

    let mut o3 = default_smoke_opts();
    o3.display = "xvfb".to_owned();
    o3.has_xvfb = Some(false);
    let err3 = smoke::smoke_with(&arc, &LINUX, &o3, &mut noop).expect_err("missing xvfb fails");
    assert!(err3.0.contains("xvfb-run"), "{}", err3.0);
}
