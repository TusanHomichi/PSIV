//! Each chapter is a new process and a zero-input CONTINUE. Pin the cutter
//! as well as the replay host, and inspect earlier results after the last run.

use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use super::{Directory, Outcome, Result, Run, Status, Workspace};
use crate::driver::{DEFAULT_CANCEL_GRACE, DEFAULT_TIMEOUT_GRACE, DriverRun, interruption_reason};
use crate::route::runner::{CutterConfig, cut_probe_tape};
use crate::route::{ChapterRecord, ProbeCutter};
use crate::tape::TapeArgs;
use crate::tape::evidence::{FileIdentity, round_elapsed_s};

#[derive(Serialize)]
pub(super) struct Probes {
    campaign: FileIdentity,
    probes: Vec<Probe>,
}

#[derive(Serialize)]
struct Probe {
    chapter: String,
    pass: bool,
    wall_s: f64,
    source_unchanged: bool,
    save_sha256: String,
    snapshot_sha256: Option<String>,
    host_sha256: Option<String>,
    pack_sha256: Option<String>,
    receipt: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl Probe {
    fn new(chapter: &ChapterRecord) -> Self {
        Self {
            chapter: chapter.label(),
            pass: false,
            wall_s: 0.,
            source_unchanged: false,
            save_sha256: chapter.save_sha256.clone(),
            snapshot_sha256: None,
            host_sha256: None,
            pack_sha256: None,
            receipt: None,
            error: None,
        }
    }

    fn fail(&mut self, reason: String) {
        self.pass = false;
        self.error = Some(match self.error.take() {
            None => reason,
            Some(previous) => format!("{previous}; {reason}"),
        });
    }
}

fn probe(
    work: &Workspace<'_>,
    chapter: &ChapterRecord,
    cutter: &FileIdentity,
    status: &mut Status,
    row: &mut Probe,
) -> Result<(Directory, Outcome)> {
    work.scan().check()?;
    work.check()?;
    let dir = Directory::create(work.args.out.join("continue").join(chapter.label()))?;
    let tape = dir.path.join("probe.tape");
    let config = CutterConfig {
        driver: DriverRun {
            root: work.root,
            pdeathsig_self_exe: Some(&work.verifier),
            cancel: work.cancel,
            timeout: Duration::from_secs(work.args.timeout as u64),
            timeout_grace: DEFAULT_TIMEOUT_GRACE,
            cancel_grace: DEFAULT_CANCEL_GRACE,
        },
        env: work.env,
    };
    let campaign = Path::new(&cutter.path);
    if work.scan().file_identity(campaign)? != *cutter {
        return Err("probe cutter changed before CONTINUE".into());
    }
    let input = cut_probe_tape(&mut ProbeCutter::Command(campaign), chapter, &tape, &config)
        .map_err(|e| e.to_string())?;
    work.check()?;
    dir.check()?;
    work.check_campaign()?;
    if work.scan().file_identity(campaign)? != *cutter {
        return Err("probe cutter changed during CONTINUE".into());
    }
    if let Some(reason) = interruption_reason(work.cancel) {
        return Err(reason);
    }
    let mut args = TapeArgs::new(&tape, dir.path.join("native"));
    args.bevy_host = work.args.bevy_host.clone();
    args.from_save = Some(chapter.save.clone());
    args.expect_save = Some(chapter.save.clone());
    args.pack = Some(work.route.pack.clone());
    args.timeout = work.args.timeout;
    let outcome = work.replay(&args)?;
    status.observe(&outcome);
    row.receipt = Some(outcome.path.clone());
    if let Some(reason) = interruption_reason(work.cancel) {
        return Err(reason);
    }
    row.snapshot_sha256 = outcome
        .recorded("native/slot_1.snapshot.sram")
        .map(str::to_owned);
    row.host_sha256 = Some(outcome.before().host.sha256.clone());
    row.pack_sha256 = Some(outcome.before().pack_sha256.clone());
    row.source_unchanged = outcome.input("source") == Some(&chapter.save_sha256)
        && outcome.input("snapshot") == Some(&chapter.save_sha256)
        && work
            .scan()
            .file_identity(&chapter.save)
            .is_ok_and(|id| id.sha256 == chapter.save_sha256);
    let same_tape = outcome.input("tape") == Some(&input.tape_sha256);
    if !row.source_unchanged || !same_tape {
        status.drift(format!("{} used a different save or tape", chapter.label()));
    }
    row.pass = outcome.passed()
        && same_tape
        && row.source_unchanged
        && outcome.before() == &status.start
        && outcome.after() == Some(&status.start)
        && row.snapshot_sha256.as_ref() == Some(&row.save_sha256)
        && outcome
            .report()
            .is_some_and(|report| report.frames_consumed == Some(0));
    if !row.pass {
        let diagnostic = if outcome.errors().is_empty() {
            "CONTINUE failed the shared input or identity checks".to_owned()
        } else {
            outcome.errors().join("; ")
        };
        row.fail(diagnostic);
    }
    Ok((dir, outcome))
}

pub(super) fn execute(
    work: &Workspace<'_>,
    status: &mut Status,
    campaign: &Path,
    cutter: FileIdentity,
) -> Result<Run<Probes>> {
    let parent = Directory::create(work.args.out.join("continue"))?;
    let mut probes = Vec::new();
    let mut completed = Vec::new();
    let chapters = &work.route.loaded.chapters;
    for chapter in chapters {
        if interruption_reason(work.cancel).is_some() {
            break;
        }
        parent.check()?;
        let started = Instant::now();
        // The cutter and host are independent processes. A later cutter
        // can restore an input changed by the previous one.
        let mut row = Probe::new(chapter);
        if let Err(message) = work.check_campaign() {
            status.drift(format!("before {}: {message}", chapter.label()));
        }
        match probe(work, chapter, &cutter, status, &mut row) {
            Ok((dir, output)) => completed.push((probes.len(), dir, output)),
            Err(error) => {
                row.fail(error.clone());
                status.drift(format!("{}: {error}", chapter.label()));
            }
        }
        if let Err(message) = work.check_campaign() {
            status.drift(format!("after {}: {message}", chapter.label()));
            if row.error.as_deref() != Some(&message) {
                row.fail(message);
            }
        }
        row.wall_s = round_elapsed_s(started.elapsed().as_secs_f64()).unwrap_or_default();
        probes.push(row);
    }
    work.check()?;
    parent.check()?;
    for (index, dir, outcome) in completed {
        let row = &mut probes[index];
        if interruption_reason(work.cancel).is_some() {
            row.source_unchanged = false;
            row.fail("interrupted before final probe verification".into());
            continue;
        }
        if let Err(message) = dir.check().and_then(|()| outcome.recheck(work.scan())) {
            status.drift(format!("{}: {message}", row.chapter));
            row.fail(message);
        }
        if !work
            .scan()
            .file_identity(&chapters[index].save)
            .is_ok_and(|id| id.sha256 == row.save_sha256)
        {
            row.source_unchanged = false;
            row.fail("chapter source save changed".into());
        }
    }
    if interruption_reason(work.cancel).is_none()
        && !work
            .scan()
            .file_identity(campaign)
            .is_ok_and(|id| id == cutter)
    {
        status.drift("probe cutter changed across CONTINUE processes");
    }
    let passed = probes.iter().filter(|row| row.pass).count();
    let total = chapters.len();
    Ok(Run {
        pass: passed == total,
        header: "Bevy route: CONTINUE probes ".into(),
        detail: format!("{passed}/{total} chapter saves load and re-encode identically"),
        details: Probes {
            campaign: cutter,
            probes,
        },
    })
}
