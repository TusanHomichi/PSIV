//! Native route replay and `--continue-probes` execution (`#887`).
//!
//! Directly reuses [`crate::tape::replay_tape`], [`crate::run_root::create_run_root`],
//! [`crate::tape::evidence`], and [`crate::certification::orchestrate`] so
//! cadence, verdict, snapshot, run-root, observation, and supervision logic
//! have a single owner.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::certification::admission::build_pdeathsig_command;
use crate::certification::display::{spawn_retrying_etxtbsy, status_exit_code};
use crate::certification::orchestrate::{RunRootGuard, reap_descendants};
use crate::certification::provenance::publish_cancellable;
use crate::run_root::{BuildProfile, RunRootOptions, create_run_root};
use crate::tape::evidence::{
    ReplayInput, TapeReceipt, optional_sha256_file, read_json_report, round_elapsed_s,
};
use crate::tape::process::ProcessGroupGuard;
use crate::tape::runner::{interruption_reason, path_utf8};
use crate::tape::terminate_process_group;
use crate::tape::{TapeArgs, TapeError, TapeOutcome, TapeRunConfig, replay_tape};

use super::chapters::{
    ChapterReceipt, ChapterRecord, ContinueProbeResult, ContinueSummary, LoadedRun,
    RECEIPT_VERSION, RouteError, RouteSummary, chapter_receipts, checkpoint_list, summary_table,
    write_text_atomic,
};
use super::cli::RouteArgs;

const CUTTER_POLL_STEP: Duration = Duration::from_millis(20);

/// Execution configuration for [`verify_route_replay`] and
/// [`run_continue_probes`], wrapping [`TapeRunConfig`] directly.
#[derive(Debug, Clone)]
pub struct RouteRunConfig {
    pub tape: TapeRunConfig,
}

impl RouteRunConfig {
    #[must_use]
    pub fn new(tape: TapeRunConfig) -> Self {
        Self { tape }
    }
}

/// Completed outcome of a continuous route replay.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteReplayOutcome {
    pub summary: RouteSummary,
    pub receipts: Vec<ChapterReceipt>,
    pub table: String,
    pub summary_path: PathBuf,
    pub wall_s: f64,
}

/// Completed outcome of `--continue-probes`.
#[derive(Debug, Clone, PartialEq)]
pub struct ContinueProbesOutcome {
    pub summary: ContinueSummary,
    pub summary_path: PathBuf,
}

/// Result of running a single probe's tape replay.
#[derive(Debug, Clone)]
pub struct ProbeReplayOutcome {
    pub receipt_path: PathBuf,
    pub receipt: Option<TapeReceipt>,
    pub exit_ok: bool,
    pub interrupted: Option<String>,
}

/// How `--continue-probes` cuts a zero-pad CONTINUE probe tape for one save.
pub enum ProbeCutter<'a> {
    /// Execute `<campaign_bin> save-probe-tape <save> <probe_tape> 0`.
    Command(&'a Path),
    /// Injected cutter hook for deterministic library tests.
    Hook(&'a mut dyn FnMut(&Path, &Path) -> Result<(), String>),
}

fn read_tape_receipt(path: &Path) -> Option<TapeReceipt> {
    let raw = read_json_report(path, None).ok().flatten()?;
    serde_json::from_value::<TapeReceipt>(raw).ok()
}

/// Build the [`TapeArgs`] passed to [`replay_tape`] for a continuous route
/// replay.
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
    tape_args.library = args.library.clone();
    if !full_run {
        tape_args.stop_at = Some(
            i64::try_from(last.end_frame)
                .map_err(|_| RouteError::new("chapter end_frame exceeds i64"))?,
        );
    } else if let Some(pad_save) = final_pad_save {
        tape_args.expect_written_save = Some(pad_save.to_path_buf());
    }
    tape_args.drop_pad_at = args.drop_pad_at;
    tape_args.rss_every = args.rss_every;
    tape_args.rss_warmup_frames = args.rss_warmup_frames;
    if let Some(bound_mb) = args.rss_bound_mb {
        tape_args.rss_bound_mb = Some(bound_mb);
        tape_args.rss_probe_save = Some(loaded.chapters[0].save.clone());
    }
    tape_args.root = Some(repo_root.to_path_buf());
    tape_args.xvfb_run_bin = args.xvfb_run_bin.clone();
    tape_args.exit_leaks_bin = args.exit_leaks_bin.clone();
    Ok(tape_args)
}

/// Replay a verified campaign route through [`replay_tape`] and write
/// `checkpoints.json`, `chapters/NN-id.json`, `summary.json`, and `summary.md`.
pub fn verify_route_replay(
    args: &RouteArgs,
    loaded: &LoadedRun,
    run_dir: &Path,
    tape: &Path,
    pack: &Path,
    out: &Path,
    config: &RouteRunConfig,
) -> Result<RouteReplayOutcome, RouteError> {
    verify_route_replay_with_runner(args, loaded, run_dir, tape, pack, out, config, replay_tape)
}

/// Replay a verified campaign route with an injectable tape runner (for
/// deterministic library tests).
#[expect(
    clippy::too_many_arguments,
    reason = "mirrors verify_route_replay resolved path arguments plus injectable runner"
)]
pub fn verify_route_replay_with_runner<F>(
    args: &RouteArgs,
    loaded: &LoadedRun,
    run_dir: &Path,
    tape: &Path,
    pack: &Path,
    out: &Path,
    config: &RouteRunConfig,
    mut run_tape_fn: F,
) -> Result<RouteReplayOutcome, RouteError>
where
    F: FnMut(&TapeArgs, &TapeRunConfig) -> Result<TapeOutcome, TapeError>,
{
    let Some(last) = loaded.chapters.last() else {
        return Err(RouteError::new("route has no chapters to replay"));
    };
    let full_run = loaded.chapters.len() == loaded.chapters_in_run;
    let final_pad_save_candidate = run_dir.join("route").join("slot_1.sram");
    let final_save_digest = if full_run {
        optional_sha256_file(&final_pad_save_candidate)
            .map_err(|e| RouteError::new(e.to_string()))?
    } else {
        None
    };
    let final_pad_save = final_save_digest
        .as_ref()
        .map(|_| final_pad_save_candidate.as_path());

    let checkpoints_path = out.join("checkpoints.json");
    let checkpoints_payload = {
        let mut text = serde_json::to_string_pretty(&checkpoint_list(&loaded.chapters))
            .map_err(|error| RouteError::new(format!("cannot encode checkpoints.json: {error}")))?;
        text.push('\n');
        text
    };
    write_text_atomic(&checkpoints_path, &checkpoints_payload)?;

    let tape_args = build_route_tape_args(
        args,
        loaded,
        tape,
        pack,
        &checkpoints_path,
        out,
        &config.tape.repo_root,
        final_pad_save,
    )?;

    let receipt_path = out.join("native-tape").join("receipt.json");
    let started = Instant::now();
    let (tape_ok, tape_receipt, tape_error, mut interrupted) =
        match run_tape_fn(&tape_args, &config.tape) {
            Ok(outcome) => (outcome.receipt.pass, Some(outcome.receipt), None, None),
            Err(TapeError::Interrupted(reason)) => {
                let partial = read_tape_receipt(&receipt_path);
                let stop = interruption_reason(config.tape.cancel.as_deref()).unwrap_or(reason);
                (false, partial, None, Some(stop))
            }
            Err(TapeError::Validation(msg) | TapeError::Runtime(msg)) => {
                (false, None, Some(msg), None)
            }
        };
    let wall_s = started.elapsed().as_secs_f64();

    if interrupted.is_none() {
        interrupted = interruption_reason(config.tape.cancel.as_deref());
    }

    // A missing postflight measurement must remain unknown. Check the tape
    // actually opened by the runner as well as both ends of this outer run.
    let tape_sha256 = if interrupted.is_some() {
        None
    } else {
        optional_sha256_file(tape).ok().flatten()
    };
    let stable = tape_sha256.as_ref() == Some(&loaded.tape_sha256)
        && tape_receipt.as_ref().is_some_and(|receipt| {
            receipt.identity_stable
                && receipt.verified_library_digest().is_some()
                && receipt.verified_pack_digest().is_some()
                && receipt.tape_sha256_before == loaded.tape_sha256
                && receipt.tape_sha256 == tape_sha256
                && receipt.checkpoint_saves_stable
                && receipt.checkpoint_saves_sha256.len() == loaded.chapters.len()
                && loaded.chapters.iter().all(|chapter| {
                    receipt.checkpoint_saves_sha256.get(&chapter.label())
                        == Some(&chapter.save_sha256)
                })
                && receipt.expected_written_sha256 == final_save_digest
        })
        && loaded.sources_unchanged()
        && (!full_run
            || optional_sha256_file(&final_pad_save_candidate)
                .is_ok_and(|hash| hash == final_save_digest));

    let native = tape_receipt
        .as_ref()
        .and_then(|receipt| receipt.native_report.as_ref());
    let receipts = chapter_receipts(&loaded.chapters, native);
    let chapters_dir = out.join("chapters");
    fs::create_dir_all(&chapters_dir).map_err(|error| {
        RouteError::new(format!("cannot create {}: {error}", chapters_dir.display()))
    })?;
    for item in &receipts {
        let payload = item.to_pretty_json_line()?;
        write_text_atomic(
            &chapters_dir.join(format!("{}.json", item.label())),
            &payload,
        )?;
    }

    let passed =
        interrupted.is_none() && tape_ok && stable && receipts.iter().all(|item| item.matched);

    let scope = if full_run {
        "full route".to_owned()
    } else {
        format!("prefix through {}", last.id)
    };
    let wall_rounded = round_elapsed_s(wall_s).unwrap_or(0.0);

    let mut summary = RouteSummary {
        version: RECEIPT_VERSION,
        pass: passed,
        scope,
        run_dir: path_utf8(run_dir).map_err(|e| RouteError::new(e.to_string()))?,
        tape: path_utf8(tape).map_err(|e| RouteError::new(e.to_string()))?,
        tape_sha256,
        run_digest: loaded.digest.clone(),
        frames: last.end_frame,
        chapters_total: loaded.chapters.len(),
        chapters_matched: receipts.iter().filter(|item| item.matched).count(),
        wall_s: wall_rounded,
        native_receipt: tape_receipt
            .as_ref()
            .map(|_| path_utf8(&receipt_path))
            .transpose()
            .map_err(|e| RouteError::new(e.to_string()))?,
        error: tape_error,
        ordinary_save_acknowledged: tape_receipt.as_ref().map(|r| r.ordinary_save_acknowledged),
        camp_save_acks: native
            .and_then(|value| value.get("camp_save_acks"))
            .cloned(),
        final_pad_save_matches: if final_pad_save.is_some() {
            tape_receipt.as_ref().map(|r| r.ordinary_save_matches)
        } else {
            None
        },
        extension_sha256: tape_receipt
            .as_ref()
            .and_then(|r| r.verified_library_digest().map(str::to_owned)),
        pack_manifest_sha256: tape_receipt
            .as_ref()
            .and_then(|r| r.verified_pack_digest().map(str::to_owned)),
        identity_stable: Some(stable),
        mapped_library_matches_preflight: tape_receipt
            .as_ref()
            .map(|r| r.mapped_library_matches_preflight),
        rss: tape_receipt.as_ref().and_then(|r| r.rss.clone()),
        host_power: tape_receipt.as_ref().map(|r| r.host_power.clone()),
        source_head: tape_receipt
            .as_ref()
            .map(|r| r.source_identity_before.head.clone()),
        chapters: receipts.iter().map(ChapterReceipt::label).collect(),
        interrupted,
    };

    let table = summary_table(&receipts);
    let summary_path = out.join("summary.json");
    write_text_atomic(&out.join("summary.md"), &table)?;
    publish_cancellable(
        &mut summary,
        || interruption_reason(config.tape.cancel.as_deref()),
        RouteSummary::interrupt,
        |report| write_text_atomic(&summary_path, &report.to_pretty_json_line()?),
    )?;

    Ok(RouteReplayOutcome {
        summary,
        receipts,
        table,
        summary_path,
        wall_s,
    })
}

/// Run one chapter's CONTINUE probe with an explicit cutter and tape runner.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit resolved probe paths and hooks without global state"
)]
pub fn continue_probe_with_hooks<F>(
    chapter: &ChapterRecord,
    probe_dir: &Path,
    cutter: &mut ProbeCutter<'_>,
    pack: &Path,
    timeout: i64,
    library: &Path,
    args: &RouteArgs,
    config: &RouteRunConfig,
    run_tape_fn: &mut F,
) -> Result<(ContinueProbeResult, Option<String>), RouteError>
where
    F: FnMut(&TapeArgs, &TapeRunConfig) -> Result<TapeOutcome, TapeError>,
{
    fs::create_dir_all(probe_dir).map_err(|error| {
        RouteError::new(format!("cannot create {}: {error}", probe_dir.display()))
    })?;
    let tape = probe_dir.join("probe.tape");
    let label = chapter.label();

    let input = match cut_probe_tape(cutter, &chapter.save, &tape, timeout, &config.tape) {
        CutOutcome::Ok => ReplayInput::read(&tape, Some(&chapter.save)).and_then(|input| {
            if input.frames == 0 && input.source_sha256.as_ref() == Some(&chapter.save_sha256) {
                Ok(input)
            } else {
                Err("expected a zero-frame probe for the verified chapter save".to_owned())
            }
        }),
        CutOutcome::Interrupted(reason) => {
            return Ok((
                ContinueProbeResult::StartError {
                    chapter: label,
                    pass: false,
                    error: reason.clone(),
                },
                Some(reason),
            ));
        }
        CutOutcome::Failed(error) => Err(error),
    };
    let input = match input {
        Ok(input) => input,
        Err(error) => {
            return Ok((
                ContinueProbeResult::StartError {
                    chapter: label,
                    pass: false,
                    error,
                },
                None,
            ));
        }
    };

    let native_out = probe_dir.join("native");
    let receipt_path = native_out.join("receipt.json");
    let mut tape_args = TapeArgs::new(&tape, &native_out);
    tape_args.from_save = Some(chapter.save.clone());
    tape_args.expect_save = Some(chapter.save.clone());
    tape_args.pack = Some(pack.to_path_buf());
    tape_args.timeout = timeout;
    tape_args.library = Some(library.to_path_buf());
    tape_args.root = Some(config.tape.repo_root.clone());
    tape_args.xvfb_run_bin = args.xvfb_run_bin.clone();
    tape_args.exit_leaks_bin = args.exit_leaks_bin.clone();

    let started = Instant::now();
    let outcome = match run_tape_fn(&tape_args, &config.tape) {
        Ok(done) => ProbeReplayOutcome {
            receipt_path: done.receipt_path,
            exit_ok: done.receipt.pass,
            receipt: Some(done.receipt),
            interrupted: None,
        },
        Err(TapeError::Interrupted(reason)) => {
            let stop = interruption_reason(config.tape.cancel.as_deref()).unwrap_or(reason);
            ProbeReplayOutcome {
                receipt: read_tape_receipt(&receipt_path),
                receipt_path,
                exit_ok: false,
                interrupted: Some(stop),
            }
        }
        Err(TapeError::Validation(error) | TapeError::Runtime(error)) => {
            return Ok((
                ContinueProbeResult::StartError {
                    chapter: label,
                    pass: false,
                    error,
                },
                None,
            ));
        }
    };
    let wall_s = round_elapsed_s(started.elapsed().as_secs_f64()).unwrap_or(0.0);

    let (save_sha256, snapshot_sha256, library_sha256, pack_sha256, source_unchanged, receipt_pass) =
        match &outcome.receipt {
            Some(r) => (
                r.source_sha256_before.clone(),
                r.snapshot_sha256.clone(),
                r.verified_library_digest().map(str::to_owned),
                r.verified_pack_digest().map(str::to_owned),
                r.source_sha256_before.is_some() && r.source_sha256_before == r.source_sha256_after,
                r.pass,
            ),
            None => (None, None, None, None, false, false),
        };

    let passed = outcome.interrupted.is_none()
        && outcome.exit_ok
        && receipt_pass
        && library_sha256.is_some()
        && pack_sha256.is_some()
        && source_unchanged
        && save_sha256.as_ref() == Some(&chapter.save_sha256)
        && snapshot_sha256 == save_sha256
        && outcome.receipt.as_ref().is_some_and(|receipt| {
            receipt.tape_sha256_before == input.tape_sha256
                && receipt.tape_sha256.as_ref() == Some(&input.tape_sha256)
        });
    let receipt_str =
        path_utf8(&outcome.receipt_path).map_err(|e| RouteError::new(e.to_string()))?;

    Ok((
        ContinueProbeResult::Probed {
            chapter: label,
            pass: passed,
            wall_s,
            save_sha256,
            snapshot_sha256,
            library_sha256,
            pack_sha256,
            source_unchanged,
            receipt: receipt_str,
        },
        outcome.interrupted,
    ))
}

/// Run CONTINUE probes for every chapter in `chapters`, pinning one library
/// snapshot and one pack snapshot via a shared outer run root.
pub fn run_continue_probes(
    loaded: &LoadedRun,
    out: &Path,
    campaign_bin: &Path,
    pack: &Path,
    args: &RouteArgs,
    config: &RouteRunConfig,
) -> Result<ContinueProbesOutcome, RouteError> {
    let mut cutter = ProbeCutter::Command(campaign_bin);
    run_continue_probes_with_hooks(loaded, out, &mut cutter, pack, args, config, replay_tape)
}

/// Run CONTINUE probes with injectable cutter and tape runner hooks (for
/// deterministic negative-control testing).
pub fn run_continue_probes_with_hooks<F>(
    loaded: &LoadedRun,
    out: &Path,
    cutter: &mut ProbeCutter<'_>,
    pack: &Path,
    args: &RouteArgs,
    config: &RouteRunConfig,
    mut run_tape_fn: F,
) -> Result<ContinueProbesOutcome, RouteError>
where
    F: FnMut(&TapeArgs, &TapeRunConfig) -> Result<TapeOutcome, TapeError>,
{
    let chapters = &loaded.chapters;
    let mut rr_opts = RunRootOptions::new(&config.tape.repo_root)
        .with_profile(BuildProfile::Debug)
        .with_pack(pack);
    if let Some(lib) = &args.library {
        rr_opts = rr_opts.with_library(lib);
    }
    let run_root = create_run_root(&out.join("run-root"), &rr_opts)
        .map_err(|error| RouteError::new(error.to_string()))?;
    let guard = RunRootGuard::new(&run_root);

    let pinned = if run_root.record.pack.is_some() {
        run_root.pack()
    } else {
        pack.to_path_buf()
    };

    let mut results = Vec::with_capacity(chapters.len());
    let mut interrupted: Option<String> = None;

    for chapter in chapters {
        if let Some(reason) = interruption_reason(config.tape.cancel.as_deref()) {
            interrupted = Some(reason);
            break;
        }
        let probe_dir = out.join("continue").join(chapter.label());
        let (item, stop) = continue_probe_with_hooks(
            chapter,
            &probe_dir,
            cutter,
            &pinned,
            args.timeout,
            &run_root.library,
            args,
            config,
            &mut run_tape_fn,
        )?;
        results.push(item);
        if let Some(reason) = stop.or_else(|| interruption_reason(config.tape.cancel.as_deref())) {
            interrupted = Some(reason);
            break;
        }
    }

    reap_descendants();

    if interrupted.is_some() {
        let _ = guard.release_now();
    } else {
        guard
            .release_now()
            .map_err(|error| RouteError::new(format!("cannot release run root: {error}")))?;
    }

    let one_library = results
        .iter()
        .filter(|item| !item.is_error())
        .all(|item| item.library_sha256() == Some(run_root.library_sha256.as_str()));
    let one_pack = run_root
        .record
        .pack_sha256
        .as_deref()
        .is_some_and(|expected| {
            results
                .iter()
                .filter(|item| !item.is_error())
                .all(|item| item.pack_sha256() == Some(expected))
        });
    let passed = interrupted.is_none()
        && !chapters.is_empty()
        && results.len() == chapters.len()
        && loaded.sources_unchanged()
        && one_library
        && one_pack
        && results
            .iter()
            .all(|item| item.passed() && item.source_unchanged());

    let mut summary = ContinueSummary {
        version: RECEIPT_VERSION,
        pass: passed,
        chapters: results,
        library_sha256: run_root.library_sha256.clone(),
        one_library,
        pack_sha256: run_root.record.pack_sha256.clone(),
        one_pack,
        run_root: run_root.record.clone(),
        interrupted,
    };

    let summary_path = out.join("continue-summary.json");
    publish_cancellable(
        &mut summary,
        || interruption_reason(config.tape.cancel.as_deref()),
        ContinueSummary::interrupt,
        |report| write_text_atomic(&summary_path, &report.to_pretty_json_line()?),
    )?;

    Ok(ContinueProbesOutcome {
        summary,
        summary_path,
    })
}

enum CutOutcome {
    Ok,
    Failed(String),
    Interrupted(String),
}

fn cut_probe_tape(
    cutter: &mut ProbeCutter<'_>,
    save: &Path,
    tape_out: &Path,
    timeout_secs: i64,
    tape_config: &TapeRunConfig,
) -> CutOutcome {
    if let Some(reason) = interruption_reason(tape_config.cancel.as_deref()) {
        return CutOutcome::Interrupted(reason);
    }
    match cutter {
        ProbeCutter::Hook(hook) => match hook(save, tape_out) {
            Ok(()) => CutOutcome::Ok,
            Err(error) => {
                let trimmed = error.trim();
                CutOutcome::Failed(if trimmed.is_empty() {
                    "no probe tape".to_owned()
                } else {
                    trimmed.to_owned()
                })
            }
        },
        ProbeCutter::Command(campaign_bin) => {
            run_campaign_cutter(campaign_bin, save, tape_out, timeout_secs, tape_config)
        }
    }
}

fn run_campaign_cutter(
    campaign_bin: &Path,
    save: &Path,
    tape_out: &Path,
    timeout_secs: i64,
    tape_config: &TapeRunConfig,
) -> CutOutcome {
    // A descendant can inherit the cutter's stderr. A private regular file
    // lets the supervisor finish without waiting for that pipe to close.
    let log_path = tape_out.with_file_name("campaign.log");
    let log = match fs::File::create_new(&log_path) {
        Ok(file) => file,
        Err(error) => {
            return CutOutcome::Failed(format!("cannot create {}: {error}", log_path.display()));
        }
    };
    let mut cmd = build_pdeathsig_command(tape_config.pdeathsig_self_exe.as_deref(), campaign_bin);
    cmd.env_clear().envs(
        tape_config
            .inherited_env
            .iter()
            .filter(|(k, _)| !k.starts_with("PSIV_")),
    );
    cmd.arg("save-probe-tape")
        .arg(save)
        .arg(tape_out)
        .arg("0")
        .current_dir(&tape_config.repo_root)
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
            return CutOutcome::Failed(format!("cannot start {}: {error}", campaign_bin.display()));
        }
    };

    let mut guarded = ProcessGroupGuard::new(child, tape_config.cancel_grace);
    let timeout = Duration::from_secs(timeout_secs.max(1) as u64);
    let started = Instant::now();
    loop {
        if let Some(reason) = interruption_reason(tape_config.cancel.as_deref()) {
            let _ = terminate_process_group(guarded.child_mut(), tape_config.cancel_grace);
            guarded.disarm();
            reap_descendants();
            return CutOutcome::Interrupted(reason);
        }
        match guarded.child_mut().try_wait() {
            Ok(Some(status)) => {
                guarded.disarm();
                reap_descendants();
                let code = status_exit_code(&status);
                if code == 0 {
                    return CutOutcome::Ok;
                }
                let mut stderr_bytes = Vec::new();
                if let Ok(file) = fs::File::open(&log_path) {
                    let _ = file.take(64 * 1024).read_to_end(&mut stderr_bytes);
                }
                let detail = String::from_utf8_lossy(&stderr_bytes).trim().to_owned();
                return CutOutcome::Failed(if detail.is_empty() {
                    "no probe tape".to_owned()
                } else {
                    detail
                });
            }
            Ok(None) => {}
            Err(error) => {
                let _ = terminate_process_group(guarded.child_mut(), tape_config.cancel_grace);
                guarded.disarm();
                reap_descendants();
                return CutOutcome::Failed(format!("failed polling probe cutter: {error}"));
            }
        }
        let elapsed = started.elapsed();
        if elapsed >= timeout {
            let _ = terminate_process_group(guarded.child_mut(), tape_config.timeout_grace);
            guarded.disarm();
            reap_descendants();
            return CutOutcome::Failed("probe tape cutter timed out".to_owned());
        }
        std::thread::sleep(timeout.saturating_sub(elapsed).min(CUTTER_POLL_STEP));
    }
}
