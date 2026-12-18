use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use psiv_release::archive::{ArchiveEntry, write_tar_gz_entries, write_zip_entries};
use psiv_release::bevy::smoke::{
    BEVY_SMOKE_REFUSAL_FRAMES, BEVY_SMOKE_SETUP_FRAMES, BevySmokeOptions,
};
use psiv_release::bevy::{
    BEVY_LINUX, BEVY_WINDOWS, BevyPlatform, MAX_FRAMES_REASON, PACK_SETUP_MODE, SANDBOX_FALLBACK,
    SELF_CHECK_CHECKS, SELF_CHECK_PASS, smoke,
};
use psiv_release::notices;
use psiv_release::symbols::FAILURE_REPORT_FILE;
use psiv_release::{
    BUILD_STARTED, CmdOutput, CmdSpec, ExecError, NOT_THE_ROM, NOT_THE_ROM_NAME, SETUP_SHOWN,
    XVFB_SERVER_ARGS,
};
use psiv_testkit::scratch_dir;

const VERSION: &str = "1.2.3";
const SHA: &str = "0123456789abcdef";

fn smoke_archive(dir: &Path, platform: &BevyPlatform) -> PathBuf {
    let stem = platform.archive_name(VERSION);
    let programs = platform.programs();
    let entries: Vec<ArchiveEntry<'_>> = platform
        .files()
        .into_iter()
        .map(|name| {
            let full = Box::leak(format!("{stem}/{name}").into_boxed_str());
            let data = if name == notices::NOTICES {
                b"1. Rust\nThe Rust Standard Library\n".as_slice()
            } else {
                b"x".as_slice()
            };
            ArchiveEntry {
                name: full,
                data,
                executable: programs.contains(&name),
            }
        })
        .collect();
    let arc = dir.join(format!("{stem}{}", platform.suffix));
    if platform.suffix == ".tar.gz" {
        write_tar_gz_entries(&arc, &entries).unwrap();
    } else {
        write_zip_entries(&arc, &entries).unwrap();
    }
    arc
}

fn self_check_report(fallback: bool, sha: &str) -> String {
    let pack = if fallback { SANDBOX_FALLBACK } else { "active" };
    let mut out = format!("{SELF_CHECK_PASS}\n");
    for check in SELF_CHECK_CHECKS {
        let name = check.trim_start_matches("[PASS] ");
        let detail = match name {
            "pack" => format!("{pack} (/scratch)"),
            "simulation" => format!("map=x cell=(0,0) frames=60 sha256={sha}"),
            "settings" => "format_version=3 round-trip ok".to_owned(),
            "save_dir" => "writable".to_owned(),
            "audio" => "device-free".to_owned(),
            other => panic!("unexpected check {other}"),
        };
        out.push_str(&format!("  {check}: {detail}\n"));
    }
    out
}

fn max_frames(argv: &[String]) -> Option<&str> {
    let idx = argv.iter().position(|arg| arg == "--max-frames")?;
    argv.get(idx + 1).map(String::as_str)
}

struct SmokeHarness {
    specs: Vec<CmdSpec>,
    fallback_sha: String,
    fail_pack_help: bool,
    create_runtime_pack: bool,
}

impl Default for SmokeHarness {
    fn default() -> Self {
        Self {
            specs: Vec::new(),
            fallback_sha: SHA.to_owned(),
            fail_pack_help: false,
            create_runtime_pack: false,
        }
    }
}

impl SmokeHarness {
    fn runner<'a>(&'a mut self) -> impl FnMut(&CmdSpec) -> Result<CmdOutput, ExecError> + 'a {
        move |spec: &CmdSpec| {
            self.specs.push(spec.clone());
            let argv = spec.argv();
            let ok = |stdout: String| {
                Ok(CmdOutput {
                    returncode: Some(0),
                    stdout,
                    stderr: String::new(),
                })
            };
            if argv.get(1).map(String::as_str) == Some("--help") {
                if self.fail_pack_help {
                    return Err(ExecError::Spawn("Exec format error".to_owned()));
                }
                return ok("Usage: psiv-pack <ROM> <pack-dir>\n".to_owned());
            }
            if argv.iter().any(|arg| arg == "--sandbox") {
                return ok(self_check_report(false, SHA));
            }
            if argv.iter().any(|arg| arg == "--self-check") {
                return ok(self_check_report(true, &self.fallback_sha));
            }
            if argv.first().map(String::as_str) == Some("xvfb-run") {
                if max_frames(&argv) == Some(BEVY_SMOKE_SETUP_FRAMES) {
                    return ok(format!(
                        "{SETUP_SHOWN}/tmp/runtime-pack\n\
                         launcher-exit reason=max-frames mode=pack_setup frames=4 setup_frames=4 steps=0 data_root=/tmp/data\n"
                    ));
                }
                if max_frames(&argv) == Some(BEVY_SMOKE_REFUSAL_FRAMES)
                    && argv.iter().any(|arg| arg.contains(NOT_THE_ROM_NAME))
                {
                    if self.create_runtime_pack
                        && let Some(env) = &spec.env
                        && let Some(data) = env.get("PSIV_DATA_DIR")
                    {
                        fs::create_dir_all(Path::new(data).join("runtime-pack")).unwrap();
                    }
                    return ok(format!(
                        "{BUILD_STARTED}/tmp/runtime-pack in-process from /tmp/{NOT_THE_ROM_NAME}\n\
                         pack builder: psiv-pack: error: {NOT_THE_ROM_NAME} {NOT_THE_ROM}\n\
                         launcher-exit reason=max-frames mode=pack_setup frames=20 setup_frames=20 steps=0 data_root=/tmp/data\n"
                    ));
                }
            }
            panic!("unexpected smoke command: {argv:?}");
        }
    }
}

fn default_opts() -> BevySmokeOptions {
    let mut base_env = BTreeMap::new();
    base_env.insert("PSIV_SAVE_DIR".to_owned(), "/developer/saves".to_owned());
    base_env.insert(
        "PSIV_DATA_DIR".to_owned(),
        "/home/dev/.local/share/PSIV".to_owned(),
    );
    base_env.insert(
        "PSIV_RUNTIME_PACK".to_owned(),
        "/repo/runtime-pack".to_owned(),
    );
    base_env.insert("PSIV_SETTINGS".to_owned(), "/repo/settings.json".to_owned());
    base_env.insert("HOME".to_owned(), "/home/dev".to_owned());
    base_env.insert(
        "XDG_DATA_HOME".to_owned(),
        "/home/dev/.local/share".to_owned(),
    );
    base_env.insert("APPDATA".to_owned(), "/home/dev/AppData".to_owned());
    base_env.insert("USERPROFILE".to_owned(), "/home/dev".to_owned());
    base_env.insert("XAUTHORITY".to_owned(), "/tmp/host-xauth".to_owned());
    base_env.insert("WAYLAND_DISPLAY".to_owned(), "wayland-1".to_owned());
    BevySmokeOptions {
        base_env: Some(base_env),
        is_linux: Some(true),
        has_xvfb: Some(true),
        use_ditto: Some(false),
        ..BevySmokeOptions::default()
    }
}

#[test]
fn xvfb_smoke_runs_every_step_in_isolated_scratch_env() {
    let dir = scratch_dir("bevy-smk-xvfb");
    let arc = smoke_archive(dir.path(), &BEVY_LINUX);
    let mut opts = default_opts();
    opts.display = "xvfb".to_owned();
    let mut harness = SmokeHarness::default();
    let shown =
        smoke::smoke_with(&arc, &BEVY_LINUX, &opts, &mut harness.runner()).expect("xvfb smoke");
    assert!(shown.iter().any(|line| line.contains(SELF_CHECK_PASS)));
    assert!(shown.iter().any(|line| line.contains("launcher-exit")));
    assert_eq!(harness.specs.len(), 5);

    let pack_help = &harness.specs[0];
    assert!(pack_help.program.contains("first run (portabilité)"));
    assert_eq!(pack_help.args, ["--help"]);
    let env = pack_help.env.as_ref().unwrap();
    let scratch_work = PathBuf::from(&env["HOME"]).parent().unwrap().to_path_buf();
    assert!(scratch_work.ends_with("first run (portabilité)"));
    assert!(
        scratch_work
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("psiv-bevy-smoke-")
    );
    for key in [
        "HOME",
        "XDG_DATA_HOME",
        "APPDATA",
        "USERPROFILE",
        "PSIV_SAVE_DIR",
        "PSIV_DATA_DIR",
    ] {
        let value = env.get(key).unwrap_or_else(|| panic!("missing {key}"));
        assert!(
            Path::new(value).starts_with(&scratch_work),
            "{key} = {value}"
        );
    }
    let psiv_keys: Vec<&String> = env.keys().filter(|key| key.starts_with("PSIV_")).collect();
    assert_eq!(psiv_keys.len(), 2, "{psiv_keys:?}");
    assert!(!env.contains_key("PSIV_RUNTIME_PACK"));
    assert!(!env.contains_key("PSIV_SETTINGS"));
    assert_eq!(pack_help.cwd.as_deref(), Some(scratch_work.as_path()));

    assert!(harness.specs[1].args.iter().any(|arg| arg == "--sandbox"));
    assert!(
        harness.specs[1]
            .args
            .iter()
            .any(|arg| arg == "--self-check")
    );
    assert!(
        harness.specs[2]
            .args
            .iter()
            .any(|arg| arg == "--self-check")
    );

    let setup = &harness.specs[3];
    assert_eq!(setup.program, "xvfb-run");
    assert_eq!(&setup.args[..3], ["-a", "-s", XVFB_SERVER_ARGS]);
    assert!(setup.args.iter().any(|arg| arg == "--software-vulkan"));
    assert_eq!(max_frames(&setup.args), Some(BEVY_SMOKE_SETUP_FRAMES));
    let xenv = setup.env.as_ref().unwrap();
    assert_eq!(
        xenv.get("LIBGL_ALWAYS_SOFTWARE").map(String::as_str),
        Some("1")
    );
    assert!(!xenv.contains_key("XAUTHORITY"));
    assert!(!xenv.contains_key("WAYLAND_DISPLAY"));
    assert_ne!(
        xenv.get("PSIV_DATA_DIR"),
        env.get("PSIV_DATA_DIR"),
        "first-run setup uses a fresh data root"
    );

    let refusal = &harness.specs[4];
    assert_eq!(refusal.program, "xvfb-run");
    assert!(
        refusal
            .args
            .iter()
            .any(|arg| arg.ends_with(NOT_THE_ROM_NAME))
    );
    assert_eq!(max_frames(&refusal.args), Some(BEVY_SMOKE_REFUSAL_FRAMES));
    assert!(refusal.args.iter().any(|arg| arg == "--software-vulkan"));

    assert!(!scratch_work.parent().unwrap().exists(), "scratch leaked");
}

#[test]
fn headless_smoke_runs_only_help_and_self_checks() {
    for platform in [BEVY_LINUX, BEVY_WINDOWS] {
        let dir = scratch_dir("bevy-smk-headless");
        let arc = smoke_archive(dir.path(), &platform);
        let mut opts = default_opts();
        opts.display = "headless".to_owned();
        opts.has_xvfb = Some(false);
        opts.is_linux = Some(platform.id == psiv_release::PlatformId::Linux);
        let mut harness = SmokeHarness::default();
        smoke::smoke_with(&arc, &platform, &opts, &mut harness.runner()).expect("headless smoke");
        assert_eq!(harness.specs.len(), 3);
        assert!(harness.specs.iter().all(|spec| spec.program != "xvfb-run"));
        let executable_name = if platform.id == psiv_release::PlatformId::Windows {
            "PSIV.exe"
        } else {
            "psiv"
        };
        assert!(
            harness.specs[1].program.ends_with(executable_name),
            "{}",
            harness.specs[1].program
        );
        assert!(harness.specs[0].program.ends_with(
            if platform.id == psiv_release::PlatformId::Windows {
                "psiv-pack.exe"
            } else {
                "psiv-pack"
            }
        ));
        let env = harness.specs[0].env.as_ref().unwrap();
        let scratch_root = PathBuf::from(&env["PSIV_SAVE_DIR"])
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        assert!(!scratch_root.exists(), "scratch leaked");
    }
}

#[test]
fn sha_mismatch_retains_structured_failure_report_and_symbols() {
    let dir = scratch_dir("bevy-smk-sha");
    let arc = smoke_archive(dir.path(), &BEVY_LINUX);
    let symbols = dir.path().join("symbols");
    fs::create_dir_all(&symbols).unwrap();
    fs::write(symbols.join("psiv.debug"), b"dwarf").unwrap();
    fs::write(symbols.join("build-symbols.json"), b"{\"binaries\":{}}\n").unwrap();
    let failure_dir = dir.path().join("smoke-failure");
    let mut opts = default_opts();
    opts.symbols_dir = Some(symbols);
    opts.failure_dir = Some(failure_dir.clone());
    let mut harness = SmokeHarness {
        fallback_sha: "fedcba9876543210".to_owned(),
        ..SmokeHarness::default()
    };
    let err = smoke::smoke_with(&arc, &BEVY_LINUX, &opts, &mut harness.runner())
        .expect_err("mismatched sha must fail");
    assert!(err.0.contains("retained failure directory:"), "{}", err.0);
    assert!(err.0.contains("0123456789abcdef"), "{}", err.0);
    let run_root = failure_dir.join("first run (portabilité)");
    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(run_root.join(FAILURE_REPORT_FILE)).unwrap())
            .unwrap();
    assert_eq!(report["platform"], "linux");
    assert_eq!(report["display"], "headless");
    assert_eq!(report["step"], "fallback-self-check");
    assert_eq!(report["returncode"], 0);
    assert!(report["reason"].as_str().unwrap().contains("sha256"));
    assert!(report["executable_sha256"].as_str().unwrap().len() == 64);
    assert!(report["builder_sha256"].as_str().unwrap().len() == 64);
    assert!(
        report["command"]
            .as_array()
            .unwrap()
            .iter()
            .any(|arg| arg == "--self-check")
    );
    assert!(Path::new(report["executable"].as_str().unwrap()).is_file());
    assert!(Path::new(report["stdout_file"].as_str().unwrap()).is_file());
    assert!(run_root.join("symbols/psiv.debug").is_file());
    assert!(run_root.join("symbols/build-symbols.json").is_file());
    assert_eq!(report["symbols"].as_array().unwrap().len(), 2);
    let logs = fs::read_to_string(report["stdout_file"].as_str().unwrap()).unwrap();
    assert!(logs.contains(SELF_CHECK_PASS), "{logs}");
}

#[test]
fn non_empty_failure_dir_is_refused_without_overwriting_existing_files() {
    let dir = scratch_dir("bevy-smk-nonempty");
    let arc = smoke_archive(dir.path(), &BEVY_LINUX);
    let existing = dir.path().join("prior-crash");
    fs::create_dir_all(&existing).unwrap();
    let kept_file = existing.join("earlier.log");
    fs::write(&kept_file, "earlier evidence\n").unwrap();
    let mut opts = default_opts();
    opts.failure_dir = Some(existing);
    let mut harness = SmokeHarness {
        fail_pack_help: true,
        ..SmokeHarness::default()
    };
    let err = smoke::smoke_with(&arc, &BEVY_LINUX, &opts, &mut harness.runner())
        .expect_err("non-empty failure dir must fail");
    assert!(err.0.contains("non-empty failure directory"), "{}", err.0);
    assert_eq!(
        fs::read_to_string(&kept_file).unwrap(),
        "earlier evidence\n"
    );
}

#[test]
fn spawn_failure_retains_report_and_can_clean_up() {
    let dir = scratch_dir("bevy-smk-spawn");
    let arc = smoke_archive(dir.path(), &BEVY_LINUX);
    let failure = dir.path().join("spawn-failure");
    let mut opts = default_opts();
    opts.failure_dir = Some(failure.clone());
    let mut harness = SmokeHarness {
        fail_pack_help: true,
        ..SmokeHarness::default()
    };
    let err = smoke::smoke_with(&arc, &BEVY_LINUX, &opts, &mut harness.runner())
        .expect_err("spawn error must fail");
    assert!(err.0.contains("Exec format error"), "{}", err.0);
    let run_root = failure.join("first run (portabilité)");
    let report: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(run_root.join(FAILURE_REPORT_FILE)).unwrap())
            .unwrap();
    assert_eq!(report["step"], "pack-help");
    assert!(report["returncode"].is_null());
    assert!(
        fs::read_to_string(report["stderr_file"].as_str().unwrap())
            .unwrap()
            .contains("Exec format error")
    );

    let mut opts = default_opts();
    opts.keep_on_failure = false;
    let err = smoke::smoke_with(&arc, &BEVY_LINUX, &opts, &mut harness.runner())
        .expect_err("spawn error must fail");
    assert!(!err.0.contains("retained failure directory:"), "{}", err.0);
    let cap_env = harness.specs.last().unwrap().env.as_ref().unwrap();
    let scratch_root = PathBuf::from(&cap_env["PSIV_SAVE_DIR"])
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    assert!(!scratch_root.exists(), "scratch leaked");
}

#[test]
fn signal_and_timeout_failures_retain_structured_reports() {
    let dir = scratch_dir("bevy-smk-signal-timeout");
    let arc = smoke_archive(dir.path(), &BEVY_LINUX);

    // Signal termination records returncode and human signal name.
    let signal_dir = dir.path().join("signal-failure");
    let mut opts = default_opts();
    opts.failure_dir = Some(signal_dir.clone());
    let mut signal_runner = |_spec: &CmdSpec| {
        Ok(CmdOutput {
            returncode: Some(-11),
            stdout: String::new(),
            stderr: "segmentation fault\n".to_owned(),
        })
    };
    let err = smoke::smoke_with(&arc, &BEVY_LINUX, &opts, &mut signal_runner)
        .expect_err("signal exit must fail");
    assert!(err.0.contains("-11"), "{}", err.0);
    let signal_report: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(
            signal_dir
                .join("first run (portabilité)")
                .join(FAILURE_REPORT_FILE),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(signal_report["returncode"], -11);
    assert_eq!(signal_report["signal"], "SIGSEGV");

    // Timeout retains failure.json with a null returncode.
    let timeout_dir = dir.path().join("timeout-failure");
    let mut opts = default_opts();
    opts.failure_dir = Some(timeout_dir.clone());
    let mut timeout_runner = |_spec: &CmdSpec| Err(ExecError::Timeout);
    let err = smoke::smoke_with(&arc, &BEVY_LINUX, &opts, &mut timeout_runner)
        .expect_err("timeout must fail");
    assert!(err.0.contains("did not end in 180 s"), "{}", err.0);
    let timeout_report: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(
            timeout_dir
                .join("first run (portabilité)")
                .join(FAILURE_REPORT_FILE),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(timeout_report["returncode"].is_null());
}

#[test]
fn refusal_creating_runtime_pack_fails_and_retains_diagnostics() {
    let dir = scratch_dir("bevy-smk-pack");
    let arc = smoke_archive(dir.path(), &BEVY_LINUX);
    let failure = dir.path().join("pack-failure");
    let mut opts = default_opts();
    opts.display = "xvfb".to_owned();
    opts.failure_dir = Some(failure.clone());
    let mut harness = SmokeHarness {
        create_runtime_pack: true,
        ..SmokeHarness::default()
    };
    let err = smoke::smoke_with(&arc, &BEVY_LINUX, &opts, &mut harness.runner())
        .expect_err("created runtime-pack must fail");
    assert!(err.0.contains("runtime-pack"), "{}", err.0);
    let report: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(
            failure
                .join("first run (portabilité)")
                .join(FAILURE_REPORT_FILE),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(report["step"], "refusal");
    assert!(report["reason"].as_str().unwrap().contains("runtime-pack"));
    assert_eq!(report["runtime_env"]["LIBGL_ALWAYS_SOFTWARE"], "1");
}

#[test]
fn negative_controls_reject_invalid_display_and_xvfb_combinations() {
    let dir = scratch_dir("bevy-smk-bad-disp");
    let arc = smoke_archive(dir.path(), &BEVY_LINUX);
    let mut noop = |_spec: &CmdSpec| unreachable!("should fail before launch");

    let mut opts = default_opts();
    opts.display = "wayland".to_owned();
    let err = smoke::smoke_with(&arc, &BEVY_LINUX, &opts, &mut noop).expect_err("bad display");
    assert!(err.0.contains("unsupported smoke display"), "{}", err.0);

    let mut opts = default_opts();
    opts.display = "xvfb".to_owned();
    let err =
        smoke::smoke_with(&arc, &BEVY_WINDOWS, &opts, &mut noop).expect_err("windows+xvfb fails");
    assert!(err.0.contains("Linux only"), "{}", err.0);

    let mut opts = default_opts();
    opts.display = "xvfb".to_owned();
    opts.has_xvfb = Some(false);
    let err =
        smoke::smoke_with(&arc, &BEVY_LINUX, &opts, &mut noop).expect_err("missing xvfb fails");
    assert!(err.0.contains("xvfb-run"), "{}", err.0);
}

#[test]
fn missing_sandbox_fallback_marker_fails_with_reason() {
    let dir = scratch_dir("bevy-smk-fallback");
    let arc = smoke_archive(dir.path(), &BEVY_LINUX);
    let mut opts = default_opts();
    opts.keep_on_failure = false;
    let mut runner = |spec: &CmdSpec| {
        let argv = spec.argv();
        if argv.get(1).map(String::as_str) == Some("--help") {
            return Ok(CmdOutput {
                returncode: Some(0),
                stdout: "usage\n".to_owned(),
                stderr: String::new(),
            });
        }
        Ok(CmdOutput {
            returncode: Some(0),
            stdout: self_check_report(false, SHA),
            stderr: String::new(),
        })
    };
    let err = smoke::smoke_with(&arc, &BEVY_LINUX, &opts, &mut runner)
        .expect_err("missing fallback marker must fail");
    assert!(err.0.contains(SANDBOX_FALLBACK), "{}", err.0);
    assert!(err.0.contains("never printed"), "{}", err.0);
}

#[test]
fn pack_setup_markers_come_from_the_first_run_window() {
    let dir = scratch_dir("bevy-smk-setup-markers");
    let arc = smoke_archive(dir.path(), &BEVY_LINUX);
    let mut opts = default_opts();
    opts.display = "xvfb".to_owned();
    opts.keep_on_failure = false;
    let mut runner = |spec: &CmdSpec| {
        let argv = spec.argv();
        if argv.get(1).map(String::as_str) == Some("--help") {
            return Ok(CmdOutput {
                returncode: Some(0),
                stdout: "usage\n".to_owned(),
                stderr: String::new(),
            });
        }
        if argv.iter().any(|arg| arg == "--sandbox") {
            return Ok(CmdOutput {
                returncode: Some(0),
                stdout: self_check_report(false, SHA),
                stderr: String::new(),
            });
        }
        if argv.iter().any(|arg| arg == "--self-check") {
            return Ok(CmdOutput {
                returncode: Some(0),
                stdout: self_check_report(true, SHA),
                stderr: String::new(),
            });
        }
        if max_frames(&argv) == Some(BEVY_SMOKE_SETUP_FRAMES) {
            return Ok(CmdOutput {
                returncode: Some(0),
                stdout: format!(
                    "{SETUP_SHOWN}/tmp/runtime-pack\nlauncher-exit reason=max-frames {PACK_SETUP_MODE} frames=4\n"
                ),
                stderr: String::new(),
            });
        }
        Ok(CmdOutput {
            returncode: Some(0),
            stdout: format!(
                "{BUILD_STARTED}/tmp/runtime-pack in-process from /tmp/{NOT_THE_ROM_NAME}\npack builder: {NOT_THE_ROM}\n"
            ),
            stderr: String::new(),
        })
    };
    let shown =
        smoke::smoke_with(&arc, &BEVY_LINUX, &opts, &mut runner).expect("all markers present");
    assert!(shown.iter().any(|line| line.contains(SETUP_SHOWN)));
    assert!(shown.iter().any(|line| line.contains(MAX_FRAMES_REASON)));
    assert!(shown.iter().any(|line| line.contains(BUILD_STARTED)));
    assert!(shown.iter().any(|line| line.contains(NOT_THE_ROM)));
}
