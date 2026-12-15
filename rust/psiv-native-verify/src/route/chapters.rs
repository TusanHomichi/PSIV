//! Campaign run-directory loading, chapter FNV-1a verification, checkpoint
//! projection, chapter/summary receipts, and Markdown table formatting (`#887`).
//!
//! Directly reuses [`crate::tape::evidence::CheckpointSpec`],
//! [`crate::tape::evidence::HostPower`], and [`crate::run_root::RunRootRecord`]
//! with zero duplicated schemas.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::run_root::RunRootRecord;
use crate::scan::Scan;
use crate::tape::evidence::{CheckpointSpec, HostPower, ReplayInput};

pub use psiv_runtime::tape::fnv1a64;

/// Receipt schema version emitted by `psiv-native-verify route`.
pub const RECEIPT_VERSION: u32 = 1;

/// The run directory cannot be verified; nothing was replayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteError(pub String);

impl RouteError {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for RouteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Error for RouteError {}

impl From<RouteError> for String {
    fn from(error: RouteError) -> Self {
        error.0
    }
}

/// One verified chapter in a completed `psiv-campaign run` directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterRecord {
    pub index: u64,
    pub id: String,
    pub frames: u64,
    pub battles: Option<u64>,
    pub end_frame: u64,
    pub save: PathBuf,
    pub save_fnv: String,
    pub save_sha256: String,
}

impl ChapterRecord {
    /// Canonical `NN-id` label used in checkpoints, chapter receipts, and
    /// continue-probe directories.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{:02}-{}", self.index, self.id)
    }
}

/// Verified chapters and metadata loaded from `<run_dir>/report.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedRun {
    pub digest: Option<Value>,
    pub chapters: Vec<ChapterRecord>,
    pub chapters_in_run: usize,
    pub tape_sha256: String,
    report_sha256: String,
    report_path: PathBuf,
}

impl LoadedRun {
    pub(super) fn sources_unchanged(&self, scan: Scan<'_>) -> bool {
        let matches = |path: &Path, hash: &str| {
            scan.optional_sha256_file(path).ok().flatten().as_deref() == Some(hash)
        };
        matches(&self.report_path, &self.report_sha256)
            && self
                .chapters
                .iter()
                .all(|chapter| matches(&chapter.save, &chapter.save_sha256))
    }
}

struct RawChapter {
    index: u64,
    id: String,
    frames: u64,
    battles: Option<u64>,
    save_fnv: String,
}

fn is_safe_chapter_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains('\0')
}

fn json_strict_u64(value: &Value) -> Option<u64> {
    value.as_u64()
}

fn json_number_as_u64(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return Some(n);
    }
    let f = value.as_f64()?;
    if f.is_finite() && f >= 0.0 && f < (u64::MAX as f64) && f.fract() == 0.0 {
        Some(f as u64)
    } else {
        None
    }
}

fn round_digits(value: f64, digits: usize) -> f64 {
    if !value.is_finite() {
        return value;
    }
    format!("{value:.digits$}").parse::<f64>().unwrap_or(value)
}

/// Load `<run_dir>/report.json`, verify chapter frame sums and FNV-1a 64
/// hashes of every selected chapter save up to `until` (all chapters by
/// default).
pub fn load_chapters(run_dir: &Path, until: Option<&str>) -> Result<LoadedRun, RouteError> {
    load_scanned_chapters(run_dir, until, Scan::Complete)
}

pub(super) fn load_scanned_chapters(
    run_dir: &Path,
    until: Option<&str>,
    scan: Scan<'_>,
) -> Result<LoadedRun, RouteError> {
    let report_path = run_dir.join("report.json");
    let bytes = scan
        .read_input(&report_path, "campaign report")
        .map_err(|error| RouteError::new(format!("cannot read campaign report: {error}")))?;
    let report: Value = scan.json(&bytes).map_err(|error| {
        RouteError::new(format!("cannot read {}: {error}", report_path.display()))
    })?;
    let Some(report_obj) = report.as_object() else {
        return Err(RouteError::new(format!(
            "{} is not a completed run's report",
            report_path.display()
        )));
    };
    let result_completed = report_obj.get("result").and_then(Value::as_str) == Some("completed");
    let raw_records = report_obj.get("chapters").and_then(Value::as_array);
    let Some(raw_records) = raw_records.filter(|rows| result_completed && !rows.is_empty()) else {
        return Err(RouteError::new(format!(
            "{} is not a completed run's report",
            report_path.display()
        )));
    };

    let mut parsed = Vec::with_capacity(raw_records.len());
    let mut sum_frames: u64 = 0;
    let mut ids = BTreeSet::new();
    let mut indices = BTreeSet::new();
    for row in raw_records {
        scan.check().map_err(RouteError::new)?;
        let obj = row.as_object().ok_or_else(|| {
            RouteError::new(format!(
                "{} has a non-object chapter entry",
                report_path.display()
            ))
        })?;
        let index = obj.get("index").and_then(json_strict_u64).ok_or_else(|| {
            RouteError::new(format!(
                "{} has a chapter with invalid index",
                report_path.display()
            ))
        })?;
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|text| is_safe_chapter_id(text))
            .ok_or_else(|| {
                RouteError::new(format!(
                    "{} has a chapter with invalid id",
                    report_path.display()
                ))
            })?;
        let frames = obj.get("frames").and_then(json_strict_u64).ok_or_else(|| {
            RouteError::new(format!(
                "{} has a chapter with invalid frames",
                report_path.display()
            ))
        })?;
        if !ids.insert(id) || !indices.insert(index) || frames == 0 {
            return Err(RouteError::new(format!(
                "{} has a duplicate chapter id, repeated index or empty chapter at {index}-{id}",
                report_path.display()
            )));
        }
        let battles = match obj.get("battles") {
            None | Some(Value::Null) => None,
            Some(value) => Some(json_strict_u64(value).ok_or_else(|| {
                RouteError::new(format!(
                    "{} has a chapter with invalid battles",
                    report_path.display()
                ))
            })?),
        };
        let save_fnv = obj.get("save_fnv").and_then(Value::as_str).ok_or_else(|| {
            RouteError::new(format!(
                "{} has a chapter with missing save_fnv",
                report_path.display()
            ))
        })?;
        sum_frames = sum_frames.checked_add(frames).ok_or_else(|| {
            RouteError::new(format!(
                "{} chapter frame sum overflow",
                report_path.display()
            ))
        })?;
        parsed.push(RawChapter {
            index,
            id: id.to_owned(),
            frames,
            battles,
            save_fnv: save_fnv.to_owned(),
        });
    }

    let report_frames = report_obj.get("frames");
    if report_frames.and_then(json_strict_u64) != Some(sum_frames) {
        let reported = match report_frames {
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::Null) | None => "None".to_owned(),
            Some(other) => other.to_string(),
        };
        return Err(RouteError::new(format!(
            "the chapters do not add up to the report's {reported} frames"
        )));
    }

    let chapters_in_run = parsed.len();
    let selected = if let Some(target) = until {
        let Some(pos) = parsed.iter().position(|record| record.id == target) else {
            return Err(RouteError::new(format!(
                "the run has no chapter '{target}'"
            )));
        };
        &parsed[..=pos]
    } else {
        &parsed[..]
    };

    let mut chapters = Vec::with_capacity(selected.len());
    let mut end_frame: u64 = 0;
    for record in selected {
        end_frame = end_frame
            .checked_add(record.frames)
            .ok_or_else(|| RouteError::new("chapter end_frame overflow"))?;
        let save = run_dir
            .join(format!("{:02}-{}", record.index, record.id))
            .join("slot_1.sram");
        let data = scan.read_input(&save, "chapter save").map_err(|error| {
            RouteError::new(format!(
                "cannot read chapter save {}: {error}",
                save.display()
            ))
        })?;
        let actual_fnv = format!("{:016x}", scan.save_hash(&data).map_err(RouteError::new)?);
        if data.is_empty() || actual_fnv != record.save_fnv {
            return Err(RouteError::new(format!(
                "{} does not hash to the report's save_fnv {}: \
                 the run directory is stale or edited",
                save.display(),
                record.save_fnv
            )));
        }
        chapters.push(ChapterRecord {
            index: record.index,
            id: record.id.clone(),
            frames: record.frames,
            battles: record.battles,
            end_frame,
            save,
            save_fnv: record.save_fnv.clone(),
            save_sha256: scan.sha256_bytes(&data).map_err(RouteError::new)?,
        });
    }

    // A selected prefix still has to belong to the completed run.
    let tape = run_dir.join("run.tape");
    if !tape.is_file() {
        return Err(RouteError::new(format!("{} is missing", tape.display())));
    }
    let input =
        ReplayInput::read_with_runs(&tape, None, scan, |_, _| {}).map_err(RouteError::new)?;
    if input.frames != sum_frames {
        return Err(RouteError::new(format!(
            "run.tape holds {} frames but the report covers {sum_frames}",
            input.frames
        )));
    }

    Ok(LoadedRun {
        report_sha256: scan.sha256_bytes(&bytes).map_err(RouteError::new)?,
        report_path,
        tape_sha256: input.tape_sha256,
        digest: report_obj.get("digest").cloned(),
        chapters,
        chapters_in_run,
    })
}

/// Project verified chapters into the shared [`CheckpointSpec`] list consumed
/// by `psiv-native-verify tape` and `tools/native/native_tape.gd`.
#[must_use]
pub fn checkpoint_list(chapters: &[ChapterRecord]) -> Vec<CheckpointSpec> {
    chapters
        .iter()
        .map(|chapter| CheckpointSpec {
            frame: chapter.end_frame,
            label: chapter.label(),
            expect_save: chapter.save.clone(),
        })
        .collect()
}

/// Extra fields present in a chapter receipt only when its checkpoint was
/// reached by the native replay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReachedChapterDetail {
    pub wall_s: f64,
    pub frames_per_s: Option<f64>,
    pub snapshot_sha256: Option<String>,
    pub first_differing_byte: Option<u64>,
    pub divergent_snapshot: Option<String>,
}

/// Per-chapter receipt written to `<out>/chapters/NN-id.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChapterReceipt {
    pub version: u32,
    pub chapter: String,
    pub index: u64,
    pub frames: u64,
    pub start_frame: u64,
    pub end_frame: u64,
    pub battles: Option<u64>,
    pub expected_save: String,
    pub expected_save_fnv: String,
    pub reached: bool,
    #[serde(rename = "match")]
    pub matched: bool,
    #[serde(flatten)]
    pub detail: Option<ReachedChapterDetail>,
}

impl ChapterReceipt {
    /// Canonical `NN-id` label for this chapter receipt.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{:02}-{}", self.index, self.chapter)
    }

    /// Encode as sorted-key pretty JSON with a trailing newline.
    pub fn to_pretty_json_line(&self) -> Result<String, RouteError> {
        to_sorted_pretty_json_line(self, "chapter receipt")
    }
}

/// Build one [`ChapterReceipt`] per chapter from the native report's
/// `checkpoints` array.
#[must_use]
pub fn chapter_receipts(chapters: &[ChapterRecord], native: Option<&Value>) -> Vec<ChapterReceipt> {
    let mut reached: BTreeMap<&str, &Value> = BTreeMap::new();
    if let Some(items) = native
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("checkpoints"))
        .and_then(Value::as_array)
    {
        for item in items {
            if let Some(label) = item
                .as_object()
                .and_then(|obj| obj.get("label"))
                .and_then(Value::as_str)
            {
                reached.insert(label, item);
            }
        }
    }

    let mut receipts = Vec::with_capacity(chapters.len());
    let mut start_frame: u64 = 0;
    let mut previous_ms: f64 = 0.0;

    for chapter in chapters {
        let label = chapter.label();
        let item = reached.get(label.as_str()).copied();
        let item_obj = item.and_then(Value::as_object);
        let frame_ok = item_obj.is_some_and(|obj| {
            obj.get("frame")
                .is_some_and(|f| json_strict_u64(f) == Some(chapter.end_frame))
        });
        let matched = frame_ok
            && item.and_then(|item| item["snapshot_sha256"].as_str())
                == Some(chapter.save_sha256.as_str())
            && item_obj
                .and_then(|obj| obj.get("match"))
                .and_then(Value::as_bool)
                == Some(true);

        let detail = item_obj.map(|obj| {
            let elapsed_ms = obj
                .get("elapsed_ms")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
                .unwrap_or(previous_ms);
            let wall_s = (elapsed_ms - previous_ms) / 1000.0;
            previous_ms = elapsed_ms;
            let frames_per_s = if wall_s > 0.0 {
                Some(round_digits(chapter.frames as f64 / wall_s, 1))
            } else {
                None
            };
            let snapshot_sha256 = obj
                .get("snapshot_sha256")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let first_differing_byte = obj.get("first_differing_byte").and_then(json_number_as_u64);
            let divergent_snapshot = obj
                .get("divergent_snapshot")
                .and_then(Value::as_str)
                .map(str::to_owned);
            ReachedChapterDetail {
                wall_s: round_digits(wall_s, 3),
                frames_per_s,
                snapshot_sha256,
                first_differing_byte,
                divergent_snapshot,
            }
        });

        receipts.push(ChapterReceipt {
            version: RECEIPT_VERSION,
            chapter: chapter.id.clone(),
            index: chapter.index,
            frames: chapter.frames,
            start_frame,
            end_frame: chapter.end_frame,
            battles: chapter.battles,
            expected_save: chapter.save.to_string_lossy().into_owned(),
            expected_save_fnv: chapter.save_fnv.clone(),
            reached: item_obj.is_some(),
            matched,
            detail,
        });
        start_frame = chapter.end_frame;
    }

    receipts
}

/// Format the Markdown summary table for the chapter receipts.
#[must_use]
pub fn summary_table(receipts: &[ChapterReceipt]) -> String {
    let mut lines = Vec::with_capacity(receipts.len() + 2);
    lines.push(
        "| # | Chapter | Frames | Battles | Wall (s) | Frames/s | Native save bytes |".to_owned(),
    );
    lines.push("| --- | --- | ---: | ---: | ---: | ---: | --- |".to_owned());
    for item in receipts {
        let verdict = if item.matched {
            "match".to_owned()
        } else if item.reached {
            let first_byte = item
                .detail
                .as_ref()
                .and_then(|d| d.first_differing_byte)
                .map_or_else(|| "None".to_owned(), |n| n.to_string());
            format!(
                "DIFFERS at frame {} (first byte {first_byte})",
                item.end_frame
            )
        } else {
            "not reached".to_owned()
        };
        let wall = item
            .detail
            .as_ref()
            .map_or_else(|| "-".to_owned(), |d| format!("{:.1}", d.wall_s));
        let speed = item
            .detail
            .as_ref()
            .and_then(|d| d.frames_per_s)
            .filter(|fps| *fps != 0.0)
            .map_or_else(|| "-".to_owned(), |fps| format!("{fps:.0}"));
        let battles = item
            .battles
            .map_or_else(|| "None".to_owned(), |count| count.to_string());
        lines.push(format!(
            "| {} | {} | {} | {} | {} | {} | {} |",
            item.index,
            item.chapter,
            format_thousands(item.frames),
            battles,
            wall,
            speed,
            verdict
        ));
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn format_thousands(value: u64) -> String {
    let digits = value.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Top-level route replay summary written to `<out>/summary.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteSummary {
    pub version: u32,
    pub pass: bool,
    pub scope: String,
    pub run_dir: String,
    pub tape: String,
    pub tape_sha256: Option<String>,
    pub run_digest: Option<Value>,
    pub frames: u64,
    pub chapters_total: usize,
    pub chapters_matched: usize,
    pub wall_s: f64,
    pub native_receipt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub ordinary_save_acknowledged: Option<bool>,
    pub camp_save_acks: Option<Value>,
    pub final_pad_save_matches: Option<bool>,
    pub extension_sha256: Option<String>,
    pub pack_manifest_sha256: Option<String>,
    pub identity_stable: Option<bool>,
    pub mapped_library_matches_preflight: Option<bool>,
    pub rss: Option<Value>,
    pub host_power: Option<HostPower>,
    pub source_head: Option<String>,
    pub chapters: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted: Option<String>,
}

impl RouteSummary {
    pub(super) fn interrupt(&mut self, reason: String) {
        self.pass = false;
        self.interrupted = Some(reason);
        self.identity_stable = Some(false);
    }

    /// Encode as sorted-key pretty JSON with a trailing newline.
    pub fn to_pretty_json_line(&self) -> Result<String, RouteError> {
        to_sorted_pretty_json_line(self, "summary.json")
    }
}

/// One chapter's outcome inside `<out>/continue-summary.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ContinueProbeResult {
    /// Preparing the probe or starting the tape replay failed.
    StartError {
        chapter: String,
        pass: bool,
        error: String,
    },
    /// A fresh Godot CONTINUE probe ran for this chapter save.
    Probed {
        chapter: String,
        pass: bool,
        wall_s: f64,
        save_sha256: Option<String>,
        snapshot_sha256: Option<String>,
        library_sha256: Option<String>,
        pack_sha256: Option<String>,
        source_unchanged: bool,
        receipt: String,
    },
}

impl ContinueProbeResult {
    #[must_use]
    pub fn chapter(&self) -> &str {
        match self {
            Self::StartError { chapter, .. } | Self::Probed { chapter, .. } => chapter,
        }
    }

    #[must_use]
    pub fn is_error(&self) -> bool {
        matches!(self, Self::StartError { .. })
    }

    #[must_use]
    pub fn passed(&self) -> bool {
        match self {
            Self::StartError { pass, .. } | Self::Probed { pass, .. } => *pass,
        }
    }

    #[must_use]
    pub fn source_unchanged(&self) -> bool {
        match self {
            Self::StartError { .. } => false,
            Self::Probed {
                source_unchanged, ..
            } => *source_unchanged,
        }
    }

    #[must_use]
    pub fn library_sha256(&self) -> Option<&str> {
        match self {
            Self::StartError { .. } => None,
            Self::Probed { library_sha256, .. } => library_sha256.as_deref(),
        }
    }

    #[must_use]
    pub fn pack_sha256(&self) -> Option<&str> {
        match self {
            Self::StartError { .. } => None,
            Self::Probed { pack_sha256, .. } => pack_sha256.as_deref(),
        }
    }
}

/// Top-level CONTINUE-probe summary written to `<out>/continue-summary.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContinueSummary {
    pub version: u32,
    pub pass: bool,
    pub chapters: Vec<ContinueProbeResult>,
    pub library_sha256: String,
    pub one_library: bool,
    pub pack_sha256: Option<String>,
    pub one_pack: bool,
    pub run_root: RunRootRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted: Option<String>,
}

impl ContinueSummary {
    pub(super) fn interrupt(&mut self, reason: String) {
        self.pass = false;
        self.interrupted = Some(reason);
    }

    /// Encode as sorted-key pretty JSON with a trailing newline.
    pub fn to_pretty_json_line(&self) -> Result<String, RouteError> {
        to_sorted_pretty_json_line(self, "continue-summary.json")
    }
}

fn to_sorted_pretty_json_line<T: Serialize>(value: &T, label: &str) -> Result<String, RouteError> {
    let json_val = serde_json::to_value(value)
        .map_err(|error| RouteError::new(format!("cannot encode {label}: {error}")))?;
    let mut text = serde_json::to_string_pretty(&json_val)
        .map_err(|error| RouteError::new(format!("cannot serialize {label}: {error}")))?;
    text.push('\n');
    Ok(text)
}

pub(crate) fn write_text_atomic(target: &Path, payload: &str) -> Result<(), RouteError> {
    let dir = target
        .parent()
        .ok_or_else(|| RouteError::new("missing output directory"))?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| RouteError::new("missing or non-UTF-8 artifact name"))?;
    crate::certification::provenance::write_json_atomic(dir, name, payload)
        .map(|_| ())
        .map_err(RouteError::new)
}
