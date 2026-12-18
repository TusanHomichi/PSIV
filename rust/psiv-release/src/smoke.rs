//! Unpack a release archive and smoke-run first launch + non-ROM refusal.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{
    APP, BUILD_STARTED, CaptureRunner, CmdSpec, ExecError, LOGGED_ERROR, NOT_THE_ROM,
    NOT_THE_ROM_NAME, Platform, PlatformId, ReleaseError, SETUP_SHOWN, SMOKE_DISPLAYS,
    SMOKE_REFUSAL_FRAMES, SMOKE_RENDERING_DRIVERS, SMOKE_SETUP_FRAMES, SMOKE_TIMEOUT_SECS,
    XVFB_SERVER_ARGS, archive, godot, host_is_linux, json_pretty_line,
    linux_runtime::{self, LinuxRuntimeOptions},
    sha256_file,
    symbols::{self, FAILURE_REPORT_FILE, SidecarEntry},
    system_capture, system_run,
};

/// Options controlling `smoke` display mode and crash artifact retention.
#[derive(Debug, Clone)]
pub struct SmokeOptions {
    pub failure_dir: Option<PathBuf>,
    pub keep_on_failure: bool,
    pub symbols_dir: Option<PathBuf>,
    pub display: String,
    pub rendering_driver: Option<String>,
    pub is_linux: Option<bool>,
    pub has_xvfb: Option<bool>,
    pub base_env: Option<BTreeMap<String, String>>,
    pub use_ditto: Option<bool>,
}

impl Default for SmokeOptions {
    fn default() -> Self {
        Self {
            failure_dir: None,
            keep_on_failure: true,
            symbols_dir: None,
            display: "headless".to_owned(),
            rendering_driver: None,
            is_linux: None,
            has_xvfb: None,
            base_env: None,
            use_ditto: None,
        }
    }
}

/// Environment for a player who has never run PSIV before.
#[must_use]
pub fn first_run_environment(
    home: &Path,
    saves: &Path,
    platform: Option<&Platform>,
    source_env: &BTreeMap<String, String>,
    is_linux: Option<bool>,
) -> BTreeMap<String, String> {
    let mut environment: BTreeMap<String, String> = source_env
        .iter()
        .filter(|(k, _)| !k.starts_with("PSIV_"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    environment.insert(
        "XDG_DATA_HOME".to_owned(),
        home.join("data").to_string_lossy().into_owned(),
    );
    environment.insert(
        "APPDATA".to_owned(),
        home.join("AppData").to_string_lossy().into_owned(),
    );
    environment.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
    environment.insert(
        "PSIV_SAVE_DIR".to_owned(),
        saves.to_string_lossy().into_owned(),
    );
    if platform.is_some_and(|p| p.id == PlatformId::Linux) {
        let opts = LinuxRuntimeOptions {
            source_env: Some(source_env.clone()),
            is_linux,
            ..LinuxRuntimeOptions::default()
        };
        environment = linux_runtime::apply_linux_runtime_env(&environment, &opts);
    }
    environment
}

fn unpacked_library(folder: &Path, platform: &Platform) -> PathBuf {
    if platform.id == PlatformId::MacOs {
        folder
            .join(APP)
            .join("Contents/Frameworks")
            .join(platform.library)
    } else {
        folder.join(platform.library)
    }
}

pub(crate) fn has_xvfb_on_path(env: &BTreeMap<String, String>) -> bool {
    let Some(path_var) = env.get("PATH") else {
        return false;
    };
    std::env::split_paths(path_var).any(|dir| dir.join("xvfb-run").is_file())
}

#[derive(Serialize)]
struct SmokeFailureReport {
    archive: String,
    command: Vec<String>,
    display: String,
    executable: Option<String>,
    executable_sha256: Option<String>,
    godot: godot::PinnedGodotInfo,
    library: Option<String>,
    library_build_id: Option<String>,
    library_sha256: Option<String>,
    log_file: Option<String>,
    platform: &'static str,
    reason: String,
    rendering_driver: Option<String>,
    retained_dir: Option<String>,
    returncode: Option<i32>,
    runtime_env: Option<serde_json::Value>,
    signal: Option<String>,
    stage: &'static str,
    step: String,
    stderr_file: Option<String>,
    stdout_file: Option<String>,
    symbols: Vec<SidecarEntry>,
    unpacked_dir: Option<String>,
}

struct FailArgs<'a> {
    archive: &'a Path,
    platform: &'a Platform,
    opts: &'a SmokeOptions,
    scratch_guard: psiv_testkit::TempDir,
    scratch_path: &'a Path,
    folder: &'a Path,
    game: &'a Path,
    step: &'a str,
    reason: String,
    command: Vec<String>,
    returncode: Option<i32>,
    stdout: &'a str,
    stderr: &'a str,
    log: Option<&'a Path>,
    env: Option<&'a BTreeMap<String, String>>,
}

fn fail_smoke(args: FailArgs<'_>) -> Result<Vec<String>, ReleaseError> {
    let stdout_log = args.scratch_path.join(format!("{}.stdout.log", args.step));
    let stderr_log = args.scratch_path.join(format!("{}.stderr.log", args.step));
    fs::write(&stdout_log, args.stdout)?;
    fs::write(&stderr_log, args.stderr)?;

    let scratch = args.scratch_guard.path().to_path_buf();
    let lib_path = unpacked_library(args.folder, args.platform);
    let copied_symbols = match &args.opts.symbols_dir {
        Some(dir) => symbols::copy_sidecar_symbols(dir, &args.scratch_path.join("symbols"))?,
        None => Vec::new(),
    };
    let retained_root = match (args.opts.keep_on_failure, &args.opts.failure_dir) {
        (true, Some(dir)) => symbols::resolve_failure_target(dir)?,
        _ => scratch.clone(),
    };
    let final_path = |path: &Path| -> Option<String> {
        let rel = path.strip_prefix(&scratch).ok()?;
        Some(retained_root.join(rel).to_string_lossy().into_owned())
    };

    let build_id = if args.platform.id == PlatformId::Linux && lib_path.is_file() {
        let mut sys = system_run;
        symbols::try_read_build_id(&lib_path, &mut sys)
    } else {
        None
    };
    let runtime_env = if args.platform.id == PlatformId::Linux {
        args.env.map(linux_runtime::diagnostic_runtime_env)
    } else {
        None
    };

    let report = SmokeFailureReport {
        stage: "smoke",
        archive: args.archive.to_string_lossy().into_owned(),
        platform: args.platform.name,
        display: args.opts.display.clone(),
        rendering_driver: args.opts.rendering_driver.clone(),
        step: args.step.to_owned(),
        reason: args.reason.clone(),
        command: args.command,
        returncode: args.returncode,
        signal: symbols::signal_name(args.returncode),
        retained_dir: args
            .opts
            .keep_on_failure
            .then(|| retained_root.to_string_lossy().into_owned()),
        unpacked_dir: final_path(args.folder),
        executable: final_path(args.game),
        executable_sha256: args
            .game
            .is_file()
            .then(|| sha256_file(args.game))
            .transpose()?,
        library: final_path(&lib_path),
        library_sha256: lib_path
            .is_file()
            .then(|| sha256_file(&lib_path))
            .transpose()?,
        library_build_id: build_id,
        runtime_env,
        log_file: args.log.and_then(final_path),
        stdout_file: final_path(&stdout_log),
        stderr_file: final_path(&stderr_log),
        symbols: copied_symbols,
        godot: godot::pinned_info_from_repo()?,
    };
    fs::write(
        args.scratch_path.join(FAILURE_REPORT_FILE),
        json_pretty_line(&report)?,
    )?;

    if args.opts.keep_on_failure {
        let kept_src = args.scratch_guard.keep();
        let kept = symbols::move_failure_dir(&kept_src, args.opts.failure_dir.as_deref())
            .map_err(|e| ReleaseError(format!("{}\n{e}", args.reason)))?;
        return Err(ReleaseError(format!(
            "{}\nretained failure directory: {}",
            args.reason,
            kept.display()
        )));
    }
    Err(ReleaseError(args.reason))
}

/// Run the unpacked game as a first run does, returning the logged setup lines.
pub fn smoke(
    archive_path: &Path,
    platform: &Platform,
    opts: &SmokeOptions,
) -> Result<Vec<String>, ReleaseError> {
    let mut runner = system_capture;
    smoke_with(archive_path, platform, opts, &mut runner)
}

pub fn smoke_with(
    archive_path: &Path,
    platform: &Platform,
    opts: &SmokeOptions,
    runner: CaptureRunner<'_>,
) -> Result<Vec<String>, ReleaseError> {
    if !SMOKE_DISPLAYS.contains(&opts.display.as_str()) {
        return Err(ReleaseError(format!(
            "unsupported smoke display {:?}; choose from {SMOKE_DISPLAYS:?}",
            opts.display
        )));
    }
    if let Some(driver) = &opts.rendering_driver {
        if opts.display != "xvfb" {
            return Err(ReleaseError(
                "--rendering-driver requires --display xvfb".to_owned(),
            ));
        }
        if !SMOKE_RENDERING_DRIVERS.contains(&driver.as_str()) {
            return Err(ReleaseError(format!(
                "unsupported rendering driver {driver:?}"
            )));
        }
    }
    let current_env: BTreeMap<String, String> = opts
        .base_env
        .clone()
        .unwrap_or_else(|| std::env::vars().collect());
    let is_linux = opts.is_linux.unwrap_or_else(host_is_linux);
    if opts.display == "xvfb" {
        if platform.id != PlatformId::Linux || !is_linux {
            return Err(ReleaseError(
                "--display xvfb is supported on Linux only".to_owned(),
            ));
        }
        let xvfb_available = opts
            .has_xvfb
            .unwrap_or_else(|| has_xvfb_on_path(&current_env));
        if !xvfb_available {
            return Err(ReleaseError(
                "--display xvfb requires `xvfb-run` on PATH".to_owned(),
            ));
        }
    }
    if opts.keep_on_failure {
        symbols::validate_failure_dir(opts.failure_dir.as_deref())?;
    }

    let scratch_guard = psiv_testkit::scratch_dir("smoke");
    let scratch = scratch_guard.path();
    let scratch_path = scratch.join("first run (portabilité)");
    fs::create_dir_all(&scratch_path)?;

    let fname = archive_path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let stem = fname.strip_suffix(platform.suffix).unwrap_or(&fname);
    let game_root = scratch_path.join("game");
    let folder = game_root.join(stem);
    let game = folder.join(platform.executable);

    let use_ditto = opts.use_ditto.unwrap_or(cfg!(target_os = "macos"));
    archive::unpack_with(archive_path, &game_root, use_ditto, &mut system_run)?;

    let not_the_rom = scratch_path.join(NOT_THE_ROM_NAME);
    fs::write(&not_the_rom, vec![0_u8; 4096])?;
    let home = scratch_path.join("home");
    let saves = scratch_path.join("saves");
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&saves)?;

    let refusal_marker = format!("{NOT_THE_ROM_NAME} {NOT_THE_ROM}");
    let steps = [
        (
            "setup",
            SMOKE_SETUP_FRAMES,
            Vec::<String>::new(),
            vec![SETUP_SHOWN.to_owned()],
        ),
        (
            "refusal",
            SMOKE_REFUSAL_FRAMES,
            vec![not_the_rom.to_string_lossy().into_owned()],
            vec![
                SETUP_SHOWN.to_owned(),
                BUILD_STARTED.to_owned(),
                refusal_marker,
            ],
        ),
    ];

    let mut shown = Vec::new();
    for (step, frames, extra, wanted) in steps {
        let log = scratch_path.join(format!("{step}.log"));
        let mut env =
            first_run_environment(&home, &saves, Some(platform), &current_env, opts.is_linux);
        let mut args: Vec<String> = Vec::new();
        let program: String;
        if opts.display == "xvfb" {
            env.remove("XAUTHORITY");
            env.insert("LIBGL_ALWAYS_SOFTWARE".to_owned(), "1".to_owned());
            program = "xvfb-run".to_owned();
            args.extend([
                "-a".to_owned(),
                "-s".to_owned(),
                XVFB_SERVER_ARGS.to_owned(),
                game.to_string_lossy().into_owned(),
                "--display-driver".to_owned(),
                "x11".to_owned(),
                "--audio-driver".to_owned(),
                "Dummy".to_owned(),
            ]);
            if let Some(driver) = &opts.rendering_driver {
                args.push("--rendering-driver".to_owned());
                args.push(driver.clone());
            }
        } else {
            program = game.to_string_lossy().into_owned();
            args.push("--headless".to_owned());
        }
        args.extend([
            "--max-fps".to_owned(),
            "60".to_owned(),
            "--quit-after".to_owned(),
            frames.to_owned(),
            "--log-file".to_owned(),
            log.to_string_lossy().into_owned(),
        ]);
        args.extend(extra);

        let spec = CmdSpec::new(program, args)
            .with_env(env.clone())
            .with_timeout(SMOKE_TIMEOUT_SECS);
        let command = spec.argv();
        let res = match runner(&spec) {
            Ok(out) => out,
            Err(ExecError::Timeout) => {
                return fail_smoke(FailArgs {
                    archive: archive_path,
                    platform,
                    opts,
                    scratch_guard,
                    scratch_path: &scratch_path,
                    folder: &folder,
                    game: &game,
                    step,
                    reason: format!("the {step} run did not end in {SMOKE_TIMEOUT_SECS} s"),
                    command,
                    returncode: None,
                    stdout: "",
                    stderr: "",
                    log: Some(&log),
                    env: Some(&env),
                });
            }
            Err(ExecError::Spawn(msg)) => {
                let err_text = format!("{msg}\n");
                return fail_smoke(FailArgs {
                    archive: archive_path,
                    platform,
                    opts,
                    scratch_guard,
                    scratch_path: &scratch_path,
                    folder: &folder,
                    game: &game,
                    step,
                    reason: format!("could not launch {step} run: {msg}"),
                    command,
                    returncode: None,
                    stdout: "",
                    stderr: &err_text,
                    log: Some(&log),
                    env: Some(&env),
                });
            }
        };

        let log_text = if log.is_file() {
            String::from_utf8_lossy(&fs::read(&log)?).into_owned()
        } else {
            String::new()
        };
        let lines: Vec<String> = log_text.lines().map(str::to_owned).collect();

        if res.returncode != Some(0) {
            let code_label = res
                .returncode
                .map_or_else(|| "unknown".to_owned(), |c| c.to_string());
            let combined = format!("{}{}", res.stdout, res.stderr);
            let output_lines: Vec<String> = if combined.trim().is_empty() {
                Vec::new()
            } else {
                combined.trim().lines().map(str::to_owned).collect()
            };
            let mut tail: Vec<String> = lines[lines.len().saturating_sub(40)..].to_vec();
            tail.extend_from_slice(&output_lines[output_lines.len().saturating_sub(40)..]);
            return fail_smoke(FailArgs {
                archive: archive_path,
                platform,
                opts,
                scratch_guard,
                scratch_path: &scratch_path,
                folder: &folder,
                game: &game,
                step,
                reason: format!(
                    "the {step} run exited {code_label}; it logged:\n{}",
                    tail.join("\n")
                ),
                command,
                returncode: res.returncode,
                stdout: &res.stdout,
                stderr: &res.stderr,
                log: Some(&log),
                env: Some(&env),
            });
        }

        let missing: Vec<&str> = wanted
            .iter()
            .filter(|needle| !lines.iter().any(|line| line.contains(needle.as_str())))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            let tail = &lines[lines.len().saturating_sub(40)..];
            return fail_smoke(FailArgs {
                archive: archive_path,
                platform,
                opts,
                scratch_guard,
                scratch_path: &scratch_path,
                folder: &folder,
                game: &game,
                step,
                reason: format!(
                    "the {step} run never showed {missing:?}; it logged:\n{}",
                    tail.join("\n")
                ),
                command,
                returncode: res.returncode,
                stdout: &res.stdout,
                stderr: &res.stderr,
                log: Some(&log),
                env: Some(&env),
            });
        }

        let errors: Vec<&str> = lines
            .iter()
            .filter(|l| l.starts_with(LOGGED_ERROR))
            .map(String::as_str)
            .collect();
        if !errors.is_empty() {
            return fail_smoke(FailArgs {
                archive: archive_path,
                platform,
                opts,
                scratch_guard,
                scratch_path: &scratch_path,
                folder: &folder,
                game: &game,
                step,
                reason: format!(
                    "the {step} run logged an error; it logged:\n{}",
                    errors[..errors.len().min(40)].join("\n")
                ),
                command,
                returncode: res.returncode,
                stdout: &res.stdout,
                stderr: &res.stderr,
                log: Some(&log),
                env: Some(&env),
            });
        }

        shown.extend(
            lines
                .into_iter()
                .filter(|l| l.starts_with("pack setup:") || l.starts_with("pack builder:")),
        );
    }

    Ok(shown)
}
