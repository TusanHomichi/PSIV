//! Campaign verification for the Bevy host. The route owns the reservation,
//! checks every nested tape receipt, and retains the original host, pack and
//! source identities across all the fresh CONTINUE processes.

mod probes;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use serde::Serialize;

use super::chapters::{RECEIPT_VERSION, RouteError, chapter_receipts, write_text_atomic};
use super::cli::{CONTINUE_SUMMARY, RouteArgs, SUMMARY};
use super::orchestrate::{PreflightedRoute, RouteReport};
use super::runner::{
    build_route_tape_args, checkpoint_payload, write_chapters, write_summary_table,
};
use crate::certification::admission::require_executable_path;
use crate::certification::bevy::check_destination;
use crate::certification::orchestrate::stopped_signal;
use crate::certification::provenance::{publish_cancellable, quarantine_report};
use crate::driver::interruption_reason;
use crate::scan::Scan;
use crate::tape::TapeArgs;
use crate::tape::bevy::{self, Directory, Identity, Outcome};
use crate::tape::evidence::round_elapsed_s;
use crate::tape::runner::resolve_regular_input;

type Result<T> = std::result::Result<T, String>;

fn resolve_host(host: &Path) -> Result<PathBuf> {
    resolve_regular_input(
        &require_executable_path(host, "--bevy-host")?,
        "--bevy-host",
    )
    .map_err(|error| error.to_string())
}

fn final_save(route: &PreflightedRoute, scan: Scan<'_>) -> Result<Option<String>> {
    if route.loaded.chapters.len() != route.loaded.chapters_in_run {
        return Ok(None);
    }
    scan.optional_sha256_file(&route.run_dir.join("route/slot_1.sram"))
        .map_err(|e| e.to_string())
}

fn continuous_args(
    args: &RouteArgs,
    root: &Path,
    route: &PreflightedRoute,
    expect_written: bool,
) -> Result<TapeArgs> {
    let save = route.run_dir.join("route/slot_1.sram");
    Ok(build_route_tape_args(
        args,
        &route.loaded,
        &route.tape,
        &route.pack,
        &args.out.join("checkpoints.json"),
        &args.out,
        root,
        expect_written.then_some(save.as_path()),
    )?)
}

pub(super) fn preflight(
    args: &RouteArgs,
    root: &Path,
    host: &Path,
    route: &PreflightedRoute,
) -> Result<()> {
    check_destination(&args.out, &route.pack).map_err(|error| error.to_string())?;
    let host = resolve_host(host)?;
    if !args.continue_probes {
        let mut tape = continuous_args(
            args,
            root,
            route,
            final_save(route, Scan::UntilStop(None))?.is_some(),
        )?;
        // The route writes its frozen checkpoint list only after admission.
        // Validate the tape prefix and observation manifest without creating it.
        tape.checkpoints = None;
        bevy::preflight(&tape, root, &host)?;
    }
    Ok(())
}

struct Workspace<'a> {
    args: &'a RouteArgs,
    route: &'a PreflightedRoute,
    root: &'a Path,
    host: PathBuf,
    verifier: PathBuf,
    env: &'a BTreeMap<String, String>,
    cancel: Option<&'a AtomicBool>,
    owner: Directory,
    published: bool,
}

impl Drop for Workspace<'_> {
    fn drop(&mut self) {
        if !self.published && self.owner.restore_mode().is_ok() && self.check().is_ok() {
            for name in [SUMMARY, CONTINUE_SUMMARY] {
                let _ = quarantine_report(&self.args.out, name);
            }
        }
    }
}

impl Workspace<'_> {
    fn scan(&self) -> Scan<'_> {
        Scan::UntilStop(self.cancel)
    }

    fn check_campaign(&self) -> Result<()> {
        self.scan().check()?;
        let route = self.route;
        if !route.loaded.sources_unchanged(self.scan())
            || self
                .scan()
                .optional_sha256_file(&route.tape)
                .ok()
                .flatten()
                .as_ref()
                != Some(&route.loaded.tape_sha256)
        {
            return Err("campaign report, chapter save or route tape changed".into());
        }
        Ok(())
    }

    fn check(&self) -> Result<()> {
        check_destination(&self.args.out, &self.route.pack).map_err(|e| e.to_string())?;
        self.owner.check()
    }

    fn identity(&self) -> Result<Identity> {
        Identity::collect(
            self.root,
            &self.verifier,
            &self.host,
            &self.route.pack,
            &self.args.out,
            self.scan(),
        )
    }

    fn replay(&self, args: &TapeArgs) -> Result<Outcome> {
        self.check()?;
        bevy::replay(
            args,
            self.root,
            &self.host,
            self.env.clone(),
            self.cancel,
            &self.args.out,
        )
        .map_err(|error| error.to_string())
    }

    fn save<T: Serialize>(&self, summary: &Summary<T>) -> std::result::Result<(), RouteError> {
        self.check().map_err(RouteError::new)?;
        let text = serde_json::to_string_pretty(summary).map_err(|error| {
            RouteError::new(format!("cannot encode Bevy route summary: {error}"))
        })?;
        write_text_atomic(&self.args.summary_path(), &(text + "\n"))
    }

    fn finish<T: Serialize>(&mut self, mut result: Run<T>, mut status: Status) -> Result<u8> {
        let route = self.route;
        if self.owner.restore_mode()? {
            status
                .errors
                .push("route output directory permissions changed".into());
        }
        self.check()?;
        // A host has no authority to publish either kind of verdict.
        for name in [SUMMARY, CONTINUE_SUMMARY] {
            if quarantine_report(&self.args.out, name)? {
                status
                    .errors
                    .push(format!("host supplied a verifier summary ({name})"));
            }
        }
        if let Err(message) = self.check_campaign() {
            status.drift(message);
        }
        // Preserve the output ownership checks even on cancellation, but never
        // start another host, verifier and pack scan during the shutdown grace.
        if interruption_reason(self.cancel).is_some() {
            status.unknown("route interrupted before final identity verification");
        } else {
            match self.identity() {
                Ok(final_id) => status.observe_identity(&final_id),
                Err(error) => status.unknown(error),
            }
        }
        let one_host = status.one_host;
        let one_pack = status.one_pack;
        let identity_stable = one_host && one_pack && status.stable;
        let mut summary = Summary {
            backend: "bevy",
            version: RECEIPT_VERSION,
            pass: result.pass && identity_stable && status.errors.is_empty(),
            run_dir: &route.run_dir,
            host: &self.host,
            host_sha256: &status.start.host.sha256,
            runtime_pack: &route.pack,
            pack_sha256: &status.start.pack_sha256,
            pack_manifest_sha256: &status.start.pack_manifest_sha256,
            source_head: &status.start.head,
            one_host,
            one_pack,
            identity_stable,
            evidence_errors: status.errors,
            interrupted: None,
            details: result.details,
        };
        publish_cancellable(
            &mut summary,
            || interruption_reason(self.cancel),
            Summary::interrupt,
            |s| self.save(s),
        )?;
        self.published = true;
        for error in &summary.evidence_errors {
            result.header.push_str(&format!("{error}\n"));
        }
        let report = RouteReport {
            header: result.header,
            detail: format!(
                "{}; summary={}",
                result.detail,
                self.args.summary_path().display()
            ),
            pass: summary.pass,
            interrupted: summary.interrupted.clone(),
        };
        Ok(
            report.finish(&mut crate::output::stdout(), stopped_signal, |reason| {
                summary.interrupt(reason);
                self.save(&summary)
            }),
        )
    }
}

#[derive(Serialize)]
struct Summary<'a, T> {
    version: u32,
    backend: &'static str,
    pass: bool,
    run_dir: &'a Path,
    host: &'a Path,
    host_sha256: &'a str,
    runtime_pack: &'a Path,
    pack_sha256: &'a str,
    pack_manifest_sha256: &'a str,
    source_head: &'a str,
    one_host: bool,
    one_pack: bool,
    identity_stable: bool,
    evidence_errors: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interrupted: Option<String>,
    #[serde(flatten)]
    details: T,
}

impl<T> Summary<'_, T> {
    fn interrupt(&mut self, reason: String) {
        self.pass = false;
        self.one_host = false;
        self.one_pack = false;
        self.identity_stable = false;
        self.interrupted = Some(reason);
    }
}

struct Run<T> {
    pass: bool,
    header: String,
    detail: String,
    details: T,
}

struct Status {
    start: Identity,
    one_host: bool,
    one_pack: bool,
    stable: bool,
    errors: Vec<String>,
}

impl Status {
    fn observe_identity(&mut self, identity: &Identity) {
        self.one_host &= self.start.host == identity.host;
        self.one_pack &= self.start.pack_sha256 == identity.pack_sha256;
        self.stable &= self.start == *identity;
        self.start.compare(identity, &mut self.errors);
    }

    fn drift(&mut self, message: impl Into<String>) {
        self.stable = false;
        self.errors.push(message.into());
    }

    fn unknown(&mut self, message: impl Into<String>) {
        self.one_host = false;
        self.one_pack = false;
        self.drift(message);
    }

    fn observe(&mut self, outcome: &Outcome) {
        self.observe_identity(outcome.before());
        if let Some(after) = outcome.after() {
            self.observe_identity(after);
        } else {
            self.unknown("worker did not verify postflight identity");
        }
        self.errors.extend_from_slice(outcome.errors());
        if let Some(reason) = outcome.interrupted() {
            self.errors.push(reason.into());
        }
    }
}

#[derive(Serialize)]
struct Continuous {
    scope: String,
    tape: PathBuf,
    tape_sha256: String,
    run_digest: Option<serde_json::Value>,
    frames: u64,
    chapters_total: usize,
    chapters_matched: usize,
    chapters: Vec<String>,
    wall_s: f64,
    native_receipt: Option<PathBuf>,
    ordinary_save_acknowledged: Option<bool>,
    camp_save_acks: Option<[u64; 3]>,
    final_pad_save_matches: Option<bool>,
}

fn continuous(
    work: &Workspace<'_>,
    status: &mut Status,
    written: Option<String>,
) -> Result<Run<Continuous>> {
    let route = work.route;
    let loaded = &route.loaded;
    let out = &work.args.out;
    let last = loaded.chapters.last().ok_or("no chapters to replay")?;
    let scan = work.scan();
    let args = continuous_args(work.args, work.root, route, written.is_some())?;
    let path = out.join("checkpoints.json");
    let payload = checkpoint_payload(loaded)?;
    write_text_atomic(&path, &payload)?;
    let started = Instant::now();
    let outcome = match work.replay(&args) {
        Ok(outcome) => {
            status.observe(&outcome);
            if let Err(message) = outcome.recheck(scan) {
                status.drift(message);
            }
            let matches = outcome.input("tape") == Some(&loaded.tape_sha256)
                && outcome.input("snapshot") == Some(&last.save_sha256)
                && outcome.input("written") == written.as_deref()
                && scan
                    .sha256_bytes(payload.as_bytes())
                    .is_ok_and(|hash| outcome.input("checkpoints") == Some(hash.as_str()))
                && loaded.chapters.iter().enumerate().all(|(i, c)| {
                    outcome.input(&format!("checkpoint-{i}")) == Some(&c.save_sha256)
                });
            if !matches {
                status.drift("tape used different campaign inputs");
            }
            Some(outcome)
        }
        Err(error) => {
            status.unknown(error);
            None
        }
    };
    work.check()?;
    let native_receipt = outcome.as_ref().map(|o| o.path.clone());
    let interrupted = interruption_reason(work.cancel).is_some();
    let outcome = outcome.filter(|_| !interrupted);
    if !interrupted && final_save(route, scan).as_ref() != Ok(&written) {
        status.drift("campaign's final ordinary save changed");
    }
    if !interrupted
        && scan
            .read_artifact(&path, "checkpoint declarations")
            .as_deref()
            != Ok(payload.as_bytes())
    {
        status.drift("route checkpoint declarations changed");
    }
    let report = outcome.as_ref().and_then(Outcome::report);
    let native = report
        .map(serde_json::to_value)
        .transpose()
        .map_err(|e| e.to_string())?;
    let mut receipts = chapter_receipts(&loaded.chapters, native.as_ref());
    // On a host failure still show reached chapters, but never mark an
    // unverified (or missing) checkpoint file as matched based on JSON alone.
    for (index, (row, chapter)) in receipts.iter_mut().zip(&loaded.chapters).enumerate() {
        let file = out.join(format!("native-tape/native/checkpoint-{index}.sram"));
        row.matched &= outcome
            .as_ref()
            .is_some_and(|o| o.recheck_path(&file, &chapter.save_sha256, scan));
    }
    let header = if interruption_reason(work.cancel).is_some() {
        String::new()
    } else {
        let dir = Directory::create(out.join("chapters"))?;
        write_chapters(&dir.path, &receipts)?;
        write_summary_table(out, &receipts)?
    };
    let matched = receipts.iter().filter(|item| item.matched).count();
    let acknowledged = report.map(|r| r.ordinary_save_acknowledged());
    let saved = written.as_deref().map(|want| {
        acknowledged == Some(true)
            && outcome
                .as_ref()
                .and_then(|o| o.recorded("saves/slot_1.sram"))
                == Some(want)
    });
    let full = loaded.chapters.len() == loaded.chapters_in_run;
    let details = Continuous {
        scope: if full {
            "full route".into()
        } else {
            format!("prefix through {}", last.id)
        },
        tape: route.tape.clone(),
        tape_sha256: loaded.tape_sha256.clone(),
        run_digest: loaded.digest.clone(),
        frames: last.end_frame,
        chapters_total: receipts.len(),
        chapters_matched: matched,
        chapters: receipts.iter().map(|row| row.label()).collect(),
        wall_s: round_elapsed_s(started.elapsed().as_secs_f64()).unwrap_or_default(),
        native_receipt,
        ordinary_save_acknowledged: acknowledged,
        camp_save_acks: report.and_then(|r| r.camp_save_acks),
        final_pad_save_matches: saved,
    };
    Ok(Run {
        pass: matched == receipts.len()
            && saved != Some(false)
            && outcome.as_ref().is_some_and(Outcome::passed),
        header,
        detail: format!("{matched}/{} chapter saves matched", receipts.len()),
        details,
    })
}

pub(super) fn run(
    args: &RouteArgs,
    root: &Path,
    host: &Path,
    route: &PreflightedRoute,
    env: &BTreeMap<String, String>,
    cancel: Option<&AtomicBool>,
) -> Result<u8> {
    let verifier = std::env::current_exe().map_err(|e| e.to_string())?;
    let host = resolve_host(host)?;
    if let Some(reason) = interruption_reason(cancel) {
        return Err(reason);
    }
    let parent = args.out.parent().ok_or("route output needs a parent")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    check_destination(&args.out, &route.pack).map_err(|e| e.to_string())?;
    // Finish preflight before claiming the output directory. In particular a
    // cancelled scan of a large executable must not strand an empty run.
    let scan = Scan::UntilStop(cancel);
    let mut status = Status {
        start: Identity::collect(root, &verifier, &host, &route.pack, &args.out, scan)?,
        one_host: true,
        one_pack: true,
        stable: true,
        errors: Vec::new(),
    };
    let open = || -> Result<_> {
        scan.check()?;
        check_destination(&args.out, &route.pack).map_err(|e| e.to_string())?;
        Ok(Workspace {
            args,
            root,
            route,
            host,
            verifier,
            env,
            cancel,
            owner: Directory::create(args.out.clone())?,
            published: false,
        })
    };
    if let Some(campaign) = &route.campaign_bin {
        let cutter = scan.file_identity(campaign)?;
        let mut work = open()?;
        let result = probes::execute(&work, &mut status, campaign, cutter)?;
        work.finish(result, status)
    } else {
        let written = final_save(route, scan)?;
        let mut work = open()?;
        let result = continuous(&work, &mut status, written)?;
        work.finish(result, status)
    }
}
