//! Git provenance, UTC receipt stamping, and atomic `certify.json` receipt
//! publication (`#887`).
//!
//! The verifier commands share this receipt layout and path formatting.

use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::run_root::RunRootRecord;

use super::bevy::{BevyReceiptProvenance, CaptureBackendKind};
use super::verify::PairVerdict;

const GIT_ENV_OVERRIDES: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_COMMON_DIR",
];

/// Git provenance recorded at the top level of `certify.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitProvenance {
    pub candidate_sha: Option<String>,
    pub short_sha: String,
    pub dirty: Option<bool>,
    pub dirty_paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_error: Option<String>,
}

fn git_command(root: &Path, args: &[&str]) -> Result<std::process::Output, String> {
    let mut cmd = Command::new("git");
    for key in GIT_ENV_OVERRIDES {
        cmd.env_remove(key);
    }
    crate::preflight_output(cmd.args(args).current_dir(root))
        .map_err(|error| format!("cannot run git: {error}"))
}

/// Inspect `root`'s candidate SHA, dirty flag, and `git status --porcelain`
/// paths. A directory git cannot describe still yields a valid provenance
/// record (`candidate_sha: null`, `short_sha: "nogit"`, `dirty: null`, and
/// `git_error`), matching `tools/native_verifier.py::git_info`.
#[must_use]
pub fn collect_git_provenance(root: &Path) -> GitProvenance {
    let head_output = match git_command(root, &["rev-parse", "HEAD"]) {
        Ok(output) => output,
        Err(reason) => {
            return GitProvenance {
                candidate_sha: None,
                short_sha: "nogit".to_owned(),
                dirty: None,
                dirty_paths: Vec::new(),
                git_error: Some(reason),
            };
        }
    };
    let head = String::from_utf8_lossy(&head_output.stdout)
        .trim()
        .to_owned();
    if !head_output.status.success() || head.is_empty() {
        let stderr = String::from_utf8_lossy(&head_output.stderr)
            .trim()
            .to_owned();
        return GitProvenance {
            candidate_sha: None,
            short_sha: "nogit".to_owned(),
            dirty: None,
            dirty_paths: Vec::new(),
            git_error: Some(if stderr.is_empty() {
                "git cannot describe this tree".to_owned()
            } else {
                stderr
            }),
        };
    }

    let short_sha = match git_command(root, &["rev-parse", "--short", "HEAD"]) {
        Ok(output) if output.status.success() => {
            let short = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if short.is_empty() {
                head.chars().take(7).collect()
            } else {
                short
            }
        }
        _ => head.chars().take(7).collect(),
    };

    let status_output = match git_command(root, &["status", "--porcelain"]) {
        Ok(output) => output,
        Err(reason) => {
            return GitProvenance {
                candidate_sha: Some(head),
                short_sha,
                dirty: None,
                dirty_paths: Vec::new(),
                git_error: Some(reason),
            };
        }
    };
    if !status_output.status.success() {
        let stderr = String::from_utf8_lossy(&status_output.stderr)
            .trim()
            .to_owned();
        return GitProvenance {
            candidate_sha: Some(head),
            short_sha,
            dirty: None,
            dirty_paths: Vec::new(),
            git_error: Some(if stderr.is_empty() {
                "git status failed".to_owned()
            } else {
                stderr
            }),
        };
    }

    let dirty_paths: Vec<String> = String::from_utf8_lossy(&status_output.stdout)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    GitProvenance {
        candidate_sha: Some(head),
        short_sha,
        dirty: Some(!dirty_paths.is_empty()),
        dirty_paths,
        git_error: None,
    }
}

/// Format `when` as `YYYYmmddTHHMMSSZ` (matching `tools/native_verifier.py::utc_stamp`).
#[must_use]
pub fn utc_stamp(when: SystemTime) -> String {
    let secs = when
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs()) as i64;
    let (days, of_day) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        of_day / 3600,
        (of_day % 3600) / 60,
        of_day % 60
    )
}

/// `path` relative to `root` when inside `root`, else `path` itself.
#[must_use]
pub fn display_path(path: &Path, root: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".to_owned(),
        Ok(rel) => rel.display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

/// Default receipt directory `<root>/build/certify/<YYYYmmddTHHMMSSZ>-<short_sha>`.
#[must_use]
pub fn receipt_dir(root: &Path, provenance: &GitProvenance, when: SystemTime) -> PathBuf {
    root.join("build")
        .join("certify")
        .join(format!("{}-{}", utc_stamp(when), provenance.short_sha))
}

/// Complete receipt serialized to `<receipt_dir>/certify.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct CertifyReceipt {
    pub backend: CaptureBackendKind,
    pub git: GitProvenance,
    pub jobs: usize,
    pub launches: usize,
    pub oracle_s: f64,
    pub capture_s: f64,
    pub interrupted: Option<String>,
    pub run_root: Option<RunRootRecord>,
    pub bevy: Option<BevyReceiptProvenance>,
    pub pairs: Vec<PairVerdict>,
}

impl CertifyReceipt {
    /// Encode the public certification receipt.
    pub fn to_json(&self) -> Result<Value, String> {
        if !self.oracle_s.is_finite() || self.oracle_s < 0.0 {
            return Err(format!("non-finite oracle_s: {}", self.oracle_s));
        }
        if !self.capture_s.is_finite() || self.capture_s < 0.0 {
            return Err(format!("non-finite capture_s: {}", self.capture_s));
        }
        match self.backend {
            CaptureBackendKind::Godot => {
                if self.run_root.is_none() {
                    return Err("godot certify receipt requires run_root provenance".to_owned());
                }
                if self.bevy.is_some() {
                    return Err("godot certify receipt must not carry bevy provenance".to_owned());
                }
            }
            CaptureBackendKind::Bevy => {
                if self.bevy.is_none() {
                    return Err("bevy certify receipt requires bevy provenance".to_owned());
                }
                if self.run_root.is_some() {
                    return Err(
                        "bevy certify receipt must not carry godot run_root provenance".to_owned(),
                    );
                }
            }
        }
        let mut object = Map::new();
        object.insert(
            "backend".into(),
            Value::String(self.backend.as_str().to_owned()),
        );
        object.insert(
            "candidate_sha".into(),
            self.git
                .candidate_sha
                .as_ref()
                .map_or(Value::Null, |sha| Value::String(sha.clone())),
        );
        object.insert(
            "short_sha".into(),
            Value::String(self.git.short_sha.clone()),
        );
        object.insert(
            "dirty".into(),
            self.git.dirty.map_or(Value::Null, Value::Bool),
        );
        object.insert(
            "dirty_paths".into(),
            Value::Array(
                self.git
                    .dirty_paths
                    .iter()
                    .cloned()
                    .map(Value::String)
                    .collect(),
            ),
        );
        if let Some(git_error) = &self.git.git_error {
            object.insert("git_error".into(), Value::String(git_error.clone()));
        }
        object.insert("jobs".into(), Value::from(self.jobs));
        object.insert("launches".into(), Value::from(self.launches));
        object.insert("oracle_s".into(), Value::from(self.oracle_s));
        object.insert("capture_s".into(), Value::from(self.capture_s));
        object.insert(
            "interrupted".into(),
            self.interrupted
                .as_ref()
                .map_or(Value::Null, |reason| Value::String(reason.clone())),
        );
        if let Some(run_root) = &self.run_root {
            let run_root_json = run_root
                .to_json()
                .map_err(|error| format!("cannot encode run_root record: {error}"))?;
            object.insert("run_root".into(), run_root_json);
        }
        if let Some(bevy) = &self.bevy {
            let bevy_json = serde_json::to_value(bevy)
                .map_err(|error| format!("cannot encode bevy provenance: {error}"))?;
            object.insert("bevy".into(), bevy_json);
        }
        object.insert(
            "pairs".into(),
            Value::Array(self.pairs.iter().map(PairVerdict::to_json).collect()),
        );
        Ok(Value::Object(object))
    }

    /// Pretty-printed JSON with trailing newline matching `certify.json`.
    pub fn to_pretty_json_line(&self) -> Result<String, String> {
        let value = self.to_json()?;
        let mut text = serde_json::to_string_pretty(&value)
            .map_err(|error| format!("cannot serialize certify.json: {error}"))?;
        text.push('\n');
        Ok(text)
    }
}

static ATOMIC_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Atomically publish `<dir>/<filename>` via a private temporary file and
/// rename, refusing a symbolic link or non-regular destination.
pub(crate) fn write_json_atomic(
    dir: &Path,
    filename: &str,
    payload: &str,
) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|error| format!("cannot create {}: {error}", dir.display()))?;
    write_json_in_existing_dir(dir, filename, payload)
}

/// An observation consumer must not create a missing replay directory
/// when reporting an error reading the replay.
pub(crate) fn write_json_in_existing_dir(
    dir: &Path,
    filename: &str,
    payload: &str,
) -> Result<PathBuf, String> {
    let target = dir.join(filename);
    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(format!(
                "refusing to overwrite non-regular {}",
                target.display()
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!("cannot inspect {}: {error}", target.display()));
        }
    }
    let pid = std::process::id();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = ATOMIC_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(".{filename}-{pid}-{nonce}-{seq}.tmp"));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = File::create_new(&temp)?;
        file.write_all(payload.as_bytes())?;
        file.flush()?;
        drop(file);
        fs::rename(&temp, &target)?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(format!("cannot write {}: {error}", target.display()));
    }
    Ok(target)
}

/// Atomically publish `<receipt_dir>/certify.json` via a private temporary file
/// and rename so interrupted writers never leave a half-written receipt.
pub fn write_receipt(receipt_dir: &Path, receipt: &CertifyReceipt) -> Result<PathBuf, String> {
    let payload = receipt.to_pretty_json_line()?;
    write_json_atomic(receipt_dir, "certify.json", &payload)
}

/// Preserve a stop that lands while an otherwise successful receipt is being
/// serialized or flushed. The writer must replace the first file atomically.
pub(crate) fn publish_cancellable<T, R, E>(
    report: &mut T,
    stopped: impl Fn() -> Option<String>,
    interrupt: fn(&mut T, String),
    write: impl Fn(&T) -> Result<R, E>,
) -> Result<R, E> {
    if let Some(reason) = stopped() {
        interrupt(report, reason);
        return write(report);
    }
    let published = write(report)?;
    if let Some(reason) = stopped() {
        interrupt(report, reason);
        return write(report);
    }
    Ok(published)
}

#[test]
fn cancellation_during_publication_replaces_the_successful_verdict() {
    use std::cell::Cell;
    let saving = Cell::new(false);
    let writes = Cell::new(0);
    let mut passing = true;
    let published = publish_cancellable(
        &mut passing,
        || saving.get().then(|| "cancelled".to_owned()),
        |pass, _| *pass = false,
        |pass| {
            writes.set(writes.get() + 1);
            saving.set(true);
            Ok::<_, ()>(*pass)
        },
    )
    .unwrap();
    assert_eq!(writes.get(), 2);
    assert!(!passing && !published);
}

/// Only a verifier may write its verdict. In a directory exclusively claimed
/// empty for this run, move any earlier entry itself without following a link.
/// Callers must verify the directory identity before calling.
pub(crate) fn quarantine_report(dir: &Path, name: &str) -> Result<bool, String> {
    let source = dir.join(name);
    match fs::symlink_metadata(&source) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(format!("cannot inspect {}: {err}", source.display())),
        Ok(_) => {}
    }
    let mut sequence = 0u64;
    let quarantine = loop {
        let path = dir.join(format!("untrusted-{sequence}"));
        match fs::create_dir(&path) {
            Ok(()) => break path,
            Err(err) if err.kind() == ErrorKind::AlreadyExists => sequence += 1,
            Err(err) => return Err(format!("cannot retain untrusted {name}: {err}")),
        }
    };
    fs::rename(source, quarantine.join(name))
        .map_err(|err| format!("cannot move untrusted {name}: {err}"))?;
    Ok(true)
}
