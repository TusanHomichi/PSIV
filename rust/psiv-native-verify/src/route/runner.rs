//! Native route replay and `--continue-probes` execution (`#887`).
//!
//! Directly reuses [`crate::tape::replay_tape`], [`crate::run_root::create_run_root`],
//! [`crate::tape::evidence`], and [`crate::certification::orchestrate`] so
//! cadence, verdict, snapshot, run-root, observation, and supervision logic
//! have a single owner.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::certification::admission::build_pdeathsig_command;
use crate::certification::display::{spawn_retrying_etxtbsy, status_exit_code};
use crate::certification::orchestrate::{RunRootGuard, reap_descendants};
use crate::certification::provenance::publish_cancellable;
use crate::driver::{DriverRun, ProcessGroupGuard, interruption_reason};
use crate::run_root::{BuildProfile, RunRootOptions, create_run_root};
use crate::tape::evidence::{
    ReplayInput, TapeReceipt, optional_sha256_file, read_json_report, round_elapsed_s,
};
use crate::tape::runner::path_utf8;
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

/// How `--continue-probes` cuts a zero-pad CONTINUE probe tape for one save.
pub enum ProbeCutter<'a> {
    /// Execute `<campaign_bin> save-probe-tape <save> <probe_tape> 0`.
    Command(&'a Path),
    /// Injected cutter hook for deterministic library tests.
    Hook(&'a mut dyn FnMut(&Path, &Path) -> Result<(), String>),
}

fn require_godot_backend(args: &RouteArgs) -> Result<(), RouteError> {
    if !matches!(args.backend, crate::tape::TapeBackend::Godot) {
        return Err(RouteError::new("this route API requires the Godot backend"));
    }
    Ok(())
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
    tape_args.backend = args.backend.clone();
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

/// Both backends publish the same chapter table. A child process may
/// not supply a table on the verifier's behalf.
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
    require_godot_backend(args)?;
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
    write_text_atomic(&checkpoints_path, &checkpoint_payload(loaded)?)?;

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
        && loaded.sources_unchanged(crate::scan::Scan::Complete)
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
    write_chapters(&chapters_dir, &receipts)?;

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

    let table = write_summary_table(out, &receipts)?;
    let summary_path = out.join(super::cli::SUMMARY);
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
    require_godot_backend(args)?;
    fs::create_dir_all(probe_dir).map_err(|error| {
        RouteError::new(format!("cannot create {}: {error}", probe_dir.display()))
    })?;
    let tape = probe_dir.join("probe.tape");
    let label = chapter.label();

    let cutter_config = CutterConfig {
        driver: DriverRun {
            root: &config.tape.repo_root,
            cancel: config.tape.cancel.as_deref(),
            pdeathsig_self_exe: config.tape.pdeathsig_self_exe.as_deref(),
            timeout: Duration::from_secs(timeout.max(1) as u64),
            timeout_grace: config.tape.timeout_grace,
            cancel_grace: config.tape.cancel_grace,
        },
        env: &config.tape.inherited_env,
    };
    let input = match cut_probe_tape(cutter, chapter, &tape, &cutter_config) {
        Ok(input) => input,
        Err(error) => {
            let stop = match &error {
                TapeError::Interrupted(reason) => Some(reason.clone()),
                _ => None,
            };
            return Ok((
                ContinueProbeResult::StartError {
                    chapter: label,
                    pass: false,
                    error: match error {
                        TapeError::Validation(msg)
                        | TapeError::Runtime(msg)
                        | TapeError::Interrupted(msg) => msg,
                    },
                },
                stop,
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
    let (receipt_path, receipt, interrupted) = match run_tape_fn(&tape_args, &config.tape) {
        Ok(done) => (done.receipt_path, done.receipt, None),
        Err(TapeError::Interrupted(reason)) => {
            let stop = interruption_reason(config.tape.cancel.as_deref()).unwrap_or(reason);
            let Some(receipt) = read_tape_receipt(&receipt_path) else {
                return Ok((
                    ContinueProbeResult::StartError {
                        chapter: label,
                        pass: false,
                        error: stop.clone(),
                    },
                    Some(stop),
                ));
            };
            (receipt_path, receipt, Some(stop))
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
    let library_sha256 = receipt.verified_library_digest().map(str::to_owned);
    let pack_sha256 = receipt.verified_pack_digest().map(str::to_owned);
    let save_sha256 = receipt.source_sha256_before;
    let snapshot_sha256 = receipt.snapshot_sha256;
    let source_unchanged = save_sha256.is_some() && save_sha256 == receipt.source_sha256_after;
    let passed = interrupted.is_none()
        && receipt.pass
        && library_sha256.is_some()
        && pack_sha256.is_some()
        && source_unchanged
        && save_sha256.as_ref() == Some(&chapter.save_sha256)
        && snapshot_sha256 == save_sha256
        && receipt.tape_sha256_before == input.tape_sha256
        && receipt.tape_sha256.as_ref() == Some(&input.tape_sha256);
    let receipt_str = path_utf8(&receipt_path).map_err(|e| RouteError::new(e.to_string()))?;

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
        interrupted,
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
    require_godot_backend(args)?;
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
        && loaded.sources_unchanged(crate::scan::Scan::Complete)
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

    let summary_path = out.join(super::cli::CONTINUE_SUMMARY);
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
    // A descendant can inherit the cutter's stderr. A private regular file
    // lets the supervisor finish without waiting for that pipe to close.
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
                if let Ok(file) = crate::run_root::open_input(&log_path)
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
