//! Unpack a Bevy archive and smoke-run its self-checks and first-run flows.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::{
    BUILD_STARTED, CaptureRunner, CmdOutput, CmdSpec, ExecError, NOT_THE_ROM, NOT_THE_ROM_NAME,
    PlatformId, ReleaseError, SETUP_SHOWN, SMOKE_DISPLAYS, SMOKE_TIMEOUT_SECS, XVFB_SERVER_ARGS,
    archive, diagnostic_runtime_env, host_is_linux, json_pretty_line, sha256_file,
    symbols::{self, FAILURE_REPORT_FILE, SidecarEntry},
    system_run,
};

use super::{
    BevyPlatform, MAX_FRAMES_REASON, PACK_SETUP_MODE, SANDBOX_FALLBACK, SELF_CHECK_CHECKS,
    SELF_CHECK_PASS,
};

pub const BEVY_SMOKE_SETUP_FRAMES: &str = "4";
pub const BEVY_SMOKE_REFUSAL_FRAMES: &str = "20";

/// Options controlling `smoke`'s display mode and failure retention.
#[derive(Debug, Clone)]
pub struct BevySmokeOptions {
    pub failure_dir: Option<PathBuf>,
    pub keep_on_failure: bool,
    pub symbols_dir: Option<PathBuf>,
    pub display: String,
    pub is_linux: Option<bool>,
    pub has_xvfb: Option<bool>,
    pub base_env: Option<BTreeMap<String, String>>,
    pub use_ditto: Option<bool>,
}

impl Default for BevySmokeOptions {
    fn default() -> Self {
        Self {
            failure_dir: None,
            keep_on_failure: true,
            symbols_dir: None,
            display: "headless".to_owned(),
            is_linux: None,
            has_xvfb: None,
            base_env: None,
            use_ditto: None,
        }
    }
}

#[derive(Serialize)]
struct BevySmokeFailureReport {
    archive: String,
    platform: &'static str,
    display: String,
    step: String,
    reason: String,
    command: Vec<String>,
    returncode: Option<i32>,
    signal: Option<String>,
    retained_dir: Option<String>,
    unpacked_dir: Option<String>,
    executable: Option<String>,
    executable_sha256: Option<String>,
    builder: Option<String>,
    builder_sha256: Option<String>,
    stdout_file: Option<String>,
    stderr_file: Option<String>,
    symbols: Vec<SidecarEntry>,
    runtime_env: Option<serde_json::Value>,
}

struct SmokeContext<'a> {
    archive: &'a Path,
    platform: &'a BevyPlatform,
    opts: &'a BevySmokeOptions,
    scratch_guard: Option<psiv_testkit::TempDir>,
    scratch: PathBuf,
    work: PathBuf,
    folder: PathBuf,
    game: PathBuf,
    builder: PathBuf,
}

struct SmokeFailureInput<'a> {
    step: &'a str,
    reason: String,
    command: Vec<String>,
    returncode: Option<i32>,
    stdout: &'a str,
    stderr: &'a str,
    env: Option<&'a BTreeMap<String, String>>,
}

struct StepFailure {
    step: &'static str,
    reason: String,
    command: Vec<String>,
    returncode: Option<i32>,
    stdout: String,
    stderr: String,
}

impl SmokeContext<'_> {
    fn fail(mut self, input: SmokeFailureInput<'_>) -> Result<Vec<String>, ReleaseError> {
        let stdout_log = self.work.join(format!("{}.stdout.log", input.step));
        let stderr_log = self.work.join(format!("{}.stderr.log", input.step));
        fs::write(&stdout_log, input.stdout)?;
        fs::write(&stderr_log, input.stderr)?;
        let copied_symbols = match &self.opts.symbols_dir {
            Some(dir) => symbols::copy_sidecar_symbols(dir, &self.work.join("symbols"))?,
            None => Vec::new(),
        };
        let retained_root = match (self.opts.keep_on_failure, &self.opts.failure_dir) {
            (true, Some(dir)) => symbols::resolve_failure_target(dir)?,
            _ => self.scratch.clone(),
        };
        let final_path = |path: &Path| -> Option<String> {
            let rel = path.strip_prefix(&self.scratch).ok()?;
            Some(retained_root.join(rel).to_string_lossy().into_owned())
        };
        let runtime_env = if self.platform.id == PlatformId::Linux {
            input.env.map(diagnostic_runtime_env)
        } else {
            None
        };
        let report = BevySmokeFailureReport {
            archive: self.archive.to_string_lossy().into_owned(),
            platform: self.platform.name,
            display: self.opts.display.clone(),
            step: input.step.to_owned(),
            reason: input.reason.clone(),
            command: input.command,
            returncode: input.returncode,
            signal: symbols::signal_name(input.returncode),
            retained_dir: self
                .opts
                .keep_on_failure
                .then(|| retained_root.to_string_lossy().into_owned()),
            unpacked_dir: final_path(&self.folder),
            executable: final_path(&self.game),
            executable_sha256: self
                .game
                .is_file()
                .then(|| sha256_file(&self.game))
                .transpose()?,
            builder: final_path(&self.builder),
            builder_sha256: self
                .builder
                .is_file()
                .then(|| sha256_file(&self.builder))
                .transpose()?,
            stdout_file: final_path(&stdout_log),
            stderr_file: final_path(&stderr_log),
            symbols: copied_symbols,
            runtime_env,
        };
        fs::write(
            self.work.join(FAILURE_REPORT_FILE),
            json_pretty_line(&report)?,
        )?;
        if self.opts.keep_on_failure {
            let kept_src = self
                .scratch_guard
                .take()
                .expect("scratch guard is present")
                .keep();
            let kept = symbols::move_failure_dir(&kept_src, self.opts.failure_dir.as_deref())
                .map_err(|e| ReleaseError(format!("{}\n{e}", input.reason)))?;
            return Err(ReleaseError(format!(
                "{}\nretained failure directory: {}",
                input.reason,
                kept.display()
            )));
        }
        Err(ReleaseError(input.reason))
    }

    fn fail_step(
        self,
        failure: StepFailure,
        env: &BTreeMap<String, String>,
    ) -> Result<Vec<String>, ReleaseError> {
        self.fail(SmokeFailureInput {
            step: failure.step,
            reason: failure.reason,
            command: failure.command,
            returncode: failure.returncode,
            stdout: &failure.stdout,
            stderr: &failure.stderr,
            env: Some(env),
        })
    }
}

fn combined(out: &CmdOutput) -> String {
    format!("{}{}", out.stdout, out.stderr)
}

fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(40)..].join("\n")
}

fn failure_from_output(
    step: &'static str,
    spec: &CmdSpec,
    out: &CmdOutput,
    reason: String,
) -> StepFailure {
    StepFailure {
        step,
        reason,
        command: spec.argv(),
        returncode: out.returncode,
        stdout: out.stdout.clone(),
        stderr: out.stderr.clone(),
    }
}

fn finish_command(
    step: &'static str,
    spec: &CmdSpec,
    result: Result<CmdOutput, ExecError>,
) -> Result<CmdOutput, StepFailure> {
    let command = spec.argv();
    match result {
        Ok(out) if out.returncode == Some(0) => Ok(out),
        Ok(out) => {
            let code = out
                .returncode
                .map_or_else(|| "unknown".to_owned(), |c| c.to_string());
            let reason = format!(
                "the {step} run exited {code}; it printed:\n{}",
                tail(&combined(&out))
            );
            Err(failure_from_output(step, spec, &out, reason))
        }
        Err(ExecError::Timeout) => Err(StepFailure {
            step,
            reason: format!(
                "the {step} run did not end in {} s",
                spec.timeout_secs.unwrap_or(SMOKE_TIMEOUT_SECS)
            ),
            command,
            returncode: None,
            stdout: String::new(),
            stderr: String::new(),
        }),
        Err(ExecError::Spawn(msg)) => Err(StepFailure {
            step,
            reason: format!("could not launch {step} run: {msg}"),
            command,
            returncode: None,
            stdout: String::new(),
            stderr: format!("{msg}\n"),
        }),
    }
}

fn missing_markers(text: &str, wanted: &[&str]) -> Vec<String> {
    wanted
        .iter()
        .filter(|needle| !text.contains(**needle))
        .map(|needle| (*needle).to_owned())
        .collect()
}

fn markers_failure(
    step: &'static str,
    spec: &CmdSpec,
    out: &CmdOutput,
    wanted: &[&str],
) -> Option<StepFailure> {
    let text = combined(out);
    let missing = missing_markers(&text, wanted);
    if missing.is_empty() {
        return None;
    }
    Some(failure_from_output(
        step,
        spec,
        out,
        format!(
            "the {step} run never printed {missing:?}; it printed:\n{}",
            tail(&text)
        ),
    ))
}

fn simulation_sha256(text: &str) -> Option<String> {
    text.lines()
        .find(|line| line.trim_start().starts_with("[PASS] simulation"))
        .and_then(|line| line.split_once("sha256="))
        .map(|(_, rest)| {
            rest.split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('\r')
                .to_owned()
        })
        .filter(|value| !value.is_empty())
}

fn self_check_wanted(require_fallback: bool) -> Vec<&'static str> {
    let mut wanted: Vec<&'static str> = vec![SELF_CHECK_PASS];
    wanted.extend(SELF_CHECK_CHECKS);
    if require_fallback {
        wanted.push(SANDBOX_FALLBACK);
    }
    wanted
}

fn has_xvfb_on_path(env: &BTreeMap<String, String>) -> bool {
    let Some(path_var) = env.get("PATH") else {
        return false;
    };
    std::env::split_paths(path_var).any(|dir| dir.join("xvfb-run").is_file())
}

fn isolate_env(
    home: &Path,
    saves: &Path,
    data: &Path,
    current_env: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = current_env
        .iter()
        .filter(|(k, _)| !k.starts_with("PSIV_"))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    env.insert(
        "XDG_DATA_HOME".to_owned(),
        home.join("data").to_string_lossy().into_owned(),
    );
    env.insert(
        "APPDATA".to_owned(),
        home.join("AppData").to_string_lossy().into_owned(),
    );
    env.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
    env.insert(
        "PSIV_SAVE_DIR".to_owned(),
        saves.to_string_lossy().into_owned(),
    );
    env.insert(
        "PSIV_DATA_DIR".to_owned(),
        data.to_string_lossy().into_owned(),
    );
    env.insert(
        "USERPROFILE".to_owned(),
        home.to_string_lossy().into_owned(),
    );
    env
}

fn collect_shown(text: &str, shown: &mut Vec<String>) {
    for line in text.lines() {
        if line.starts_with("PSIV self-check:")
            || line.starts_with("[PASS]")
            || line.starts_with("launcher-exit ")
            || line.starts_with("pack setup:")
            || line.starts_with("pack builder:")
        {
            shown.push(line.to_owned());
        }
    }
}

/// Run the Bevy smoke checks against `archive_path`.
pub fn smoke(
    archive_path: &Path,
    platform: &BevyPlatform,
    opts: &BevySmokeOptions,
) -> Result<Vec<String>, ReleaseError> {
    smoke_with(archive_path, platform, opts, &mut crate::system_capture)
}

pub fn smoke_with(
    archive_path: &Path,
    platform: &BevyPlatform,
    opts: &BevySmokeOptions,
    runner: CaptureRunner<'_>,
) -> Result<Vec<String>, ReleaseError> {
    if !SMOKE_DISPLAYS.contains(&opts.display.as_str()) {
        return Err(ReleaseError(format!(
            "unsupported smoke display {:?}; choose from {SMOKE_DISPLAYS:?}",
            opts.display
        )));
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
        let available = opts
            .has_xvfb
            .unwrap_or_else(|| has_xvfb_on_path(&current_env));
        if !available {
            return Err(ReleaseError(
                "--display xvfb requires `xvfb-run` on PATH".to_owned(),
            ));
        }
    }
    if opts.keep_on_failure {
        symbols::validate_failure_dir(opts.failure_dir.as_deref())?;
    }

    let scratch_guard = psiv_testkit::scratch_dir("bevy-smoke");
    let scratch = scratch_guard.path().to_path_buf();
    let work = scratch.join("first run (portabilité)");
    fs::create_dir_all(&work)?;
    let fname = archive_path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let stem = fname
        .strip_suffix(platform.suffix)
        .unwrap_or(&fname)
        .to_owned();
    let game_root = work.join("game");
    let folder = game_root.join(&stem);
    let game = folder.join(platform.executable);
    let builder = folder.join(platform.builder);

    let ctx = SmokeContext {
        archive: archive_path,
        platform,
        opts,
        scratch_guard: Some(scratch_guard),
        scratch,
        work: work.clone(),
        folder,
        game,
        builder,
    };

    let use_ditto = opts.use_ditto.unwrap_or(cfg!(target_os = "macos"));
    if let Err(error) = archive::unpack_with(archive_path, &game_root, use_ditto, &mut system_run) {
        return ctx.fail(SmokeFailureInput {
            step: "unpack",
            reason: format!("could not unpack the Bevy archive: {error}"),
            command: vec![
                "unpack".to_owned(),
                archive_path.to_string_lossy().into_owned(),
            ],
            returncode: None,
            stdout: "",
            stderr: "",
            env: None,
        });
    }

    let bad_rom = work.join(NOT_THE_ROM_NAME);
    fs::write(&bad_rom, vec![0_u8; 4096])?;
    let home = work.join("home");
    let saves = work.join("saves");
    let data = work.join("data");
    let first_run_data = work.join("first-run-data");
    for dir in [&home, &saves, &data, &first_run_data] {
        fs::create_dir_all(dir)?;
    }
    let env = isolate_env(&home, &saves, &data, &current_env);
    let mut shown = Vec::new();

    // 1. Bundled psiv-pack --help.
    let spec = CmdSpec::new(ctx.builder.to_string_lossy().into_owned(), ["--help"])
        .with_env(env.clone())
        .with_cwd(&ctx.work)
        .with_timeout(SMOKE_TIMEOUT_SECS);
    let out = match finish_command("pack-help", &spec, runner(&spec)) {
        Ok(out) => out,
        Err(failure) => return ctx.fail_step(failure, &env),
    };
    collect_shown(&combined(&out), &mut shown);

    // 2a. Bundled psiv-bevy --sandbox --self-check.
    let sandbox_spec = CmdSpec::new(
        ctx.game.to_string_lossy().into_owned(),
        ["--sandbox", "--self-check"],
    )
    .with_env(env.clone())
    .with_cwd(&ctx.work)
    .with_timeout(SMOKE_TIMEOUT_SECS);
    let sandbox_out =
        match finish_command("sandbox-self-check", &sandbox_spec, runner(&sandbox_spec)) {
            Ok(out) => out,
            Err(failure) => return ctx.fail_step(failure, &env),
        };
    let wanted = self_check_wanted(false);
    if let Some(failure) =
        markers_failure("sandbox-self-check", &sandbox_spec, &sandbox_out, &wanted)
    {
        return ctx.fail_step(failure, &env);
    }
    let sandbox_sha = simulation_sha256(&combined(&sandbox_out)).map_or_else(
        || {
            let failure = failure_from_output(
                "sandbox-self-check",
                &sandbox_spec,
                &sandbox_out,
                "the sandbox-self-check run reported no simulation sha256".to_owned(),
            );
            Err(failure)
        },
        Ok,
    );
    let sandbox_sha = match sandbox_sha {
        Ok(sha) => sha,
        Err(failure) => return ctx.fail_step(failure, &env),
    };
    collect_shown(&combined(&sandbox_out), &mut shown);

    // 2b. Bundled psiv-bevy --self-check resolves the sandbox pack as a fallback.
    let fallback_spec = CmdSpec::new(ctx.game.to_string_lossy().into_owned(), ["--self-check"])
        .with_env(env.clone())
        .with_cwd(&ctx.work)
        .with_timeout(SMOKE_TIMEOUT_SECS);
    let fallback_out = match finish_command(
        "fallback-self-check",
        &fallback_spec,
        runner(&fallback_spec),
    ) {
        Ok(out) => out,
        Err(failure) => return ctx.fail_step(failure, &env),
    };
    let wanted = self_check_wanted(true);
    if let Some(failure) = markers_failure(
        "fallback-self-check",
        &fallback_spec,
        &fallback_out,
        &wanted,
    ) {
        return ctx.fail_step(failure, &env);
    }
    let fallback_sha = simulation_sha256(&combined(&fallback_out));
    if fallback_sha.as_deref() != Some(sandbox_sha.as_str()) {
        let failure = failure_from_output(
            "fallback-self-check",
            &fallback_spec,
            &fallback_out,
            format!(
                "the fallback-self-check run reported simulation sha256 {:?}, expected {sandbox_sha}",
                fallback_sha
            ),
        );
        return ctx.fail_step(failure, &env);
    }
    collect_shown(&combined(&fallback_out), &mut shown);

    // 3. Windowed first-run PackSetup and non-ROM refusal under Xvfb on Linux.
    if opts.display == "xvfb" {
        let mut xenv = env.clone();
        xenv.insert(
            "PSIV_DATA_DIR".to_owned(),
            first_run_data.to_string_lossy().into_owned(),
        );
        xenv.remove("XAUTHORITY");
        xenv.remove("WAYLAND_DISPLAY");
        xenv.insert("LIBGL_ALWAYS_SOFTWARE".to_owned(), "1".to_owned());

        let game_path = ctx.game.to_string_lossy().into_owned();
        let setup_spec = CmdSpec::new(
            "xvfb-run",
            [
                "-a",
                "-s",
                XVFB_SERVER_ARGS,
                game_path.as_str(),
                "--software-vulkan",
                "--max-frames",
                BEVY_SMOKE_SETUP_FRAMES,
            ],
        )
        .with_env(xenv.clone())
        .with_cwd(&ctx.work)
        .with_timeout(SMOKE_TIMEOUT_SECS);
        let setup_out = match finish_command("setup", &setup_spec, runner(&setup_spec)) {
            Ok(out) => out,
            Err(failure) => return ctx.fail_step(failure, &xenv),
        };
        let wanted = [SETUP_SHOWN, PACK_SETUP_MODE, MAX_FRAMES_REASON];
        if let Some(failure) = markers_failure("setup", &setup_spec, &setup_out, &wanted) {
            return ctx.fail_step(failure, &xenv);
        }
        collect_shown(&combined(&setup_out), &mut shown);

        let bad_rom_path = bad_rom.to_string_lossy().into_owned();
        let refusal_spec = CmdSpec::new(
            "xvfb-run",
            [
                "-a",
                "-s",
                XVFB_SERVER_ARGS,
                game_path.as_str(),
                bad_rom_path.as_str(),
                "--software-vulkan",
                "--max-frames",
                BEVY_SMOKE_REFUSAL_FRAMES,
            ],
        )
        .with_env(xenv.clone())
        .with_cwd(&ctx.work)
        .with_timeout(SMOKE_TIMEOUT_SECS);
        let refusal_out = match finish_command("refusal", &refusal_spec, runner(&refusal_spec)) {
            Ok(out) => out,
            Err(failure) => return ctx.fail_step(failure, &xenv),
        };
        let wanted = [BUILD_STARTED, NOT_THE_ROM];
        if let Some(failure) = markers_failure("refusal", &refusal_spec, &refusal_out, &wanted) {
            return ctx.fail_step(failure, &xenv);
        }
        for candidate in [
            first_run_data.join("runtime-pack"),
            ctx.work.join("runtime-pack"),
            ctx.folder.join("runtime-pack"),
        ] {
            if candidate.exists() {
                let failure = failure_from_output(
                    "refusal",
                    &refusal_spec,
                    &refusal_out,
                    format!(
                        "the refusal run created a runtime-pack at {}",
                        candidate.display()
                    ),
                );
                return ctx.fail_step(failure, &xenv);
            }
        }
        collect_shown(&combined(&refusal_out), &mut shown);
    }

    Ok(shown)
}
