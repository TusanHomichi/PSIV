//! Shared route tape-arg construction, summary writing, and probe-tape
//! cutting helpers for Bevy route verification (`#887`).

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::certification::admission::build_pdeathsig_command;
use crate::certification::display::{spawn_retrying_etxtbsy, status_exit_code};
use crate::certification::orchestrate::reap_descendants;
use crate::driver::{DriverRun, ProcessGroupGuard, interruption_reason};
use crate::tape::evidence::ReplayInput;
use crate::tape::{TapeArgs, TapeError, terminate_process_group};

use super::chapters::{
    ChapterReceipt, ChapterRecord, LoadedRun, RouteError, checkpoint_list, summary_table,
    write_text_atomic,
};
use super::cli::RouteArgs;

const CUTTER_POLL_STEP: Duration = Duration::from_millis(20);

/// How `--continue-probes` cuts a zero-pad CONTINUE probe tape for one save.
pub enum ProbeCutter<'a> {
    /// Execute `<campaign_bin> save-probe-tape <save> <probe_tape> 0`.
    Command(&'a Path),
    /// Injected cutter hook for deterministic library tests.
    Hook(&'a mut dyn FnMut(&Path, &Path) -> Result<(), String>),
}

/// Build the [`TapeArgs`] passed to Bevy replay for a continuous route replay.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit resolved route replay paths without global state"
)]
pub fn build_route_tape_args(
    args: &RouteArgs,
    loaded: &LoadedRun,
    tape: &Path,
    pack: &Path,
    checkpoints_path: &Path,
    out: &Path,
    repo_root: &Path,
    final_pad_save: Option<&Path>,
) -> Result<TapeArgs, RouteError> {
    let Some(last) = loaded.chapters.last() else {
        return Err(RouteError::new("route has no chapters to replay"));
    };
    let full_run = loaded.chapters.len() == loaded.chapters_in_run;

    let mut tape_args = TapeArgs::new(tape, out.join("native-tape"));
    tape_args.bevy_host = args.bevy_host.clone();
    tape_args.pack = Some(pack.to_path_buf());
    tape_args.timeout = args.timeout;
    tape_args.checkpoints = Some(checkpoints_path.to_path_buf());
    tape_args.expect_save = Some(last.save.clone());
    tape_args.observations = args
        .observations
        .as_deref()
        .map(|path| {
            fs::canonicalize(path).map_err(|error| {
                RouteError::new(format!(
                    "cannot resolve --observations {}: {error}",
                    path.display()
                ))
            })
        })
        .transpose()?;
    if !full_run {
        tape_args.stop_at = Some(
            i64::try_from(last.end_frame)
                .map_err(|_| RouteError::new("chapter end_frame exceeds i64"))?,
        );
    } else if let Some(pad_save) = final_pad_save {
        tape_args.expect_written_save = Some(pad_save.to_path_buf());
    }
    tape_args.drop_pad_at = args.drop_pad_at;
    tape_args.root = Some(repo_root.to_path_buf());
    Ok(tape_args)
}

pub(super) fn checkpoint_payload(loaded: &LoadedRun) -> Result<String, RouteError> {
    let mut text = serde_json::to_string_pretty(&checkpoint_list(&loaded.chapters))
        .map_err(|error| RouteError::new(format!("cannot encode checkpoints.json: {error}")))?;
    text.push('\n');
    Ok(text)
}

pub(super) fn write_chapters(
    chapters_dir: &Path,
    receipts: &[ChapterReceipt],
) -> Result<(), RouteError> {
    for item in receipts {
        write_text_atomic(
            &chapters_dir.join(format!("{}.json", item.label())),
            &item.to_pretty_json_line()?,
        )?;
    }
    Ok(())
}

/// Publish the chapter table. A child process may not supply one.
pub(super) fn write_summary_table(
    out: &Path,
    receipts: &[ChapterReceipt],
) -> Result<String, RouteError> {
    let path = out.join("summary.md");
    if path
        .try_exists()
        .map_err(|error| RouteError::new(error.to_string()))?
        || path.is_symlink()
    {
        return Err(RouteError::new("unexpected summary.md before publication"));
    }
    let table = summary_table(receipts);
    write_text_atomic(&path, &table)?;
    Ok(table)
}

pub(super) struct CutterConfig<'a> {
    pub(super) driver: DriverRun<'a>,
    pub(super) env: &'a BTreeMap<String, String>,
}

pub(super) fn cut_probe_tape(
    cutter: &mut ProbeCutter<'_>,
    chapter: &ChapterRecord,
    tape_out: &Path,
    config: &CutterConfig<'_>,
) -> Result<ReplayInput, TapeError> {
    if let Some(reason) = interruption_reason(config.driver.cancel) {
        return Err(TapeError::Interrupted(reason));
    }
    match cutter {
        ProbeCutter::Hook(hook) => hook(&chapter.save, tape_out).map_err(|error| {
            let trimmed = error.trim();
            TapeError::Runtime(if trimmed.is_empty() {
                "no probe tape".to_owned()
            } else {
                trimmed.to_owned()
            })
        })?,
        ProbeCutter::Command(campaign_bin) => {
            run_campaign_cutter(campaign_bin, &chapter.save, tape_out, config)?
        }
    }
    let cancel = config.driver.cancel;
    let input = ReplayInput::read_with_runs(
        tape_out,
        Some(&chapter.save),
        crate::scan::Scan::UntilStop(cancel),
        |_, _| {},
    )
    .map_err(|error| {
        interruption_reason(cancel).map_or(TapeError::Validation(error), TapeError::Interrupted)
    })?;
    if input.frames != 0 || input.source_sha256.as_ref() != Some(&chapter.save_sha256) {
        return Err(TapeError::Validation(
            "expected a zero-frame probe for the verified chapter save".to_owned(),
        ));
    }
    Ok(input)
}

fn run_campaign_cutter(
    campaign_bin: &Path,
    save: &Path,
    tape_out: &Path,
    config: &CutterConfig<'_>,
) -> Result<(), TapeError> {
    let log_path = tape_out.with_file_name("campaign.log");
    let log = match fs::File::create_new(&log_path) {
        Ok(file) => file,
        Err(error) => {
            return Err(TapeError::Runtime(format!(
                "cannot create {}: {error}",
                log_path.display()
            )));
        }
    };
    let mut cmd = build_pdeathsig_command(config.driver.pdeathsig_self_exe, campaign_bin);
    cmd.env_clear()
        .envs(config.env.iter().filter(|(k, _)| !k.starts_with("PSIV_")));
    cmd.arg("save-probe-tape")
        .arg(save)
        .arg(tape_out)
        .arg("0")
        .current_dir(config.driver.root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let child = match spawn_retrying_etxtbsy(&mut cmd) {
        Ok(child) => child,
        Err(error) => {
            return Err(TapeError::Runtime(format!(
                "cannot start {}: {error}",
                campaign_bin.display()
            )));
        }
    };

    let mut guarded = ProcessGroupGuard::new(child, config.driver.cancel_grace);
    let timeout = config.driver.timeout;
    let started = Instant::now();
    loop {
        if let Some(reason) = interruption_reason(config.driver.cancel) {
            let _ = terminate_process_group(guarded.child_mut(), config.driver.cancel_grace);
            guarded.disarm();
            reap_descendants();
            return Err(TapeError::Interrupted(reason));
        }
        match guarded.child_mut().try_wait() {
            Ok(Some(status)) => {
                guarded.disarm();
                reap_descendants();
                let code = status_exit_code(&status);
                if code == 0 {
                    return Ok(());
                }
                let mut stderr_bytes = Vec::new();
                if let Ok(file) = crate::scan::open_input(&log_path)
                    && file.metadata().is_ok_and(|info| info.is_file())
                {
                    let _ = file.take(64 * 1024).read_to_end(&mut stderr_bytes);
                }
                let detail = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
                return Err(TapeError::Runtime(if detail.is_empty() {
                    "no probe tape".to_owned()
                } else {
                    detail
                }));
            }
            Ok(None) => {}
            Err(error) => {
                let _ = terminate_process_group(guarded.child_mut(), config.driver.cancel_grace);
                guarded.disarm();
                reap_descendants();
                return Err(TapeError::Runtime(format!(
                    "failed polling probe cutter: {error}"
                )));
            }
        }
        let elapsed = started.elapsed();
        if elapsed >= timeout {
            let _ = terminate_process_group(guarded.child_mut(), config.driver.timeout_grace);
            guarded.disarm();
            reap_descendants();
            return Err(TapeError::Runtime("probe tape cutter timed out".to_owned()));
        }
        std::thread::sleep(timeout.saturating_sub(elapsed).min(CUTTER_POLL_STEP));
    }
}
