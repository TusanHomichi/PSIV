//! Pure-Rust receipt pruner for `build/gate/` and `build/certify/`.
//!
//! Walks only timestamped receipt subdirectories under `<build-dir>/gate/` and
//! `<build-dir>/certify/`, preserving protected names (`latest`, `accepted-*`),
//! symlink targets of protected names, non-receipt entries (such as `.lock` or
//! `certify/oracle/`), at least the newest `keep_last` non-protected entries
//! per directory, and any entry younger than `max_age_days`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::ReleaseError;

/// Default build directory relative to the current working directory.
pub const DEFAULT_BUILD_DIR: &str = "build";
/// Default number of newest non-protected receipts preserved per directory.
pub const DEFAULT_KEEP_LAST: usize = 10;
/// Default minimum age in days before a receipt beyond `keep_last` is pruned.
pub const DEFAULT_MAX_AGE_DAYS: u64 = 14;

const RECEIPT_SUBDIRS: [&str; 2] = ["gate", "certify"];
const SECS_PER_DAY: u64 = 86_400;

/// Options controlling receipt pruning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneOptions {
    pub build_dir: PathBuf,
    pub keep_last: usize,
    pub max_age_days: u64,
    pub dry_run: bool,
}

impl Default for PruneOptions {
    fn default() -> Self {
        Self {
            build_dir: PathBuf::from(DEFAULT_BUILD_DIR),
            keep_last: DEFAULT_KEEP_LAST,
            max_age_days: DEFAULT_MAX_AGE_DAYS,
            dry_run: false,
        }
    }
}

/// One receipt directory selected for pruning (or pruned).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneCandidate {
    pub path: PathBuf,
    pub bytes: u64,
}

/// Outcome of a `prune-receipts` run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneReport {
    pub candidates: Vec<PruneCandidate>,
    pub total_bytes: u64,
    pub dry_run: bool,
}

/// Whether `name` is an explicitly protected entry (`latest` or `accepted-*`).
#[must_use]
pub fn is_protected_name(name: &str) -> bool {
    name == "latest" || name.starts_with("accepted-")
}

/// Whether `name` is a timestamped receipt directory name (`YYYYMMDDTHHMMSSZ` or
/// `YYYYMMDDTHHMMSSZ-<suffix>`).
#[must_use]
pub fn is_timestamped_receipt_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.len() < 16 {
        return false;
    }
    if bytes.len() > 16 && bytes[16] != b'-' {
        return false;
    }
    bytes[0..8].iter().all(u8::is_ascii_digit)
        && bytes[8] == b'T'
        && bytes[9..15].iter().all(u8::is_ascii_digit)
        && bytes[15] == b'Z'
}

struct ProtectedTargets {
    names: BTreeSet<String>,
    canonical_paths: BTreeSet<PathBuf>,
}

impl ProtectedTargets {
    fn is_protected(&self, path: &Path, name: &str) -> bool {
        if is_protected_name(name) || self.names.contains(name) {
            return true;
        }
        if let Ok(canon) = fs::canonicalize(path)
            && self.canonical_paths.contains(&canon)
        {
            return true;
        }
        false
    }
}

fn collect_protected_targets(dir: &Path) -> Result<ProtectedTargets, ReleaseError> {
    let mut names = BTreeSet::new();
    let mut canonical_paths = BTreeSet::new();
    let canonical_dir = fs::canonicalize(dir).ok();

    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !is_protected_name(name) {
            continue;
        }
        names.insert(name.to_owned());

        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_symlink() {
            continue;
        }

        if let Ok(raw_target) = fs::read_link(&path) {
            let resolved = if raw_target.is_absolute() {
                raw_target
            } else {
                dir.join(&raw_target)
            };
            if let Some(target_name) = resolved.file_name().and_then(|n| n.to_str()) {
                let same_parent = resolved.parent() == Some(dir)
                    || resolved
                        .parent()
                        .and_then(|p| fs::canonicalize(p).ok())
                        .is_some_and(|p| canonical_dir.as_ref() == Some(&p));
                if same_parent {
                    names.insert(target_name.to_owned());
                }
            }
            if let Ok(canon) = fs::canonicalize(&resolved) {
                canonical_paths.insert(canon);
            }
        }
        if let Ok(canon) = fs::canonicalize(&path) {
            canonical_paths.insert(canon);
        }
    }

    Ok(ProtectedTargets {
        names,
        canonical_paths,
    })
}

fn dir_size(root: &Path) -> Result<u64, ReleaseError> {
    let mut total: u64 = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in fs::read_dir(&current)? {
            let entry = entry?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_dir() {
                stack.push(path);
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    Ok(total)
}

fn prune_receipt_dir(
    dir: &Path,
    opts: &PruneOptions,
    now: SystemTime,
) -> Result<Vec<PruneCandidate>, ReleaseError> {
    let Ok(dir_meta) = fs::symlink_metadata(dir) else {
        return Ok(Vec::new());
    };
    if !dir_meta.file_type().is_dir() {
        return Ok(Vec::new());
    }

    let protected = collect_protected_targets(dir)?;
    let mut entries: Vec<(SystemTime, String, PathBuf)> = Vec::new();

    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if !file_type.is_dir() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !is_timestamped_receipt_name(name) {
            continue;
        }
        let path = entry.path();
        if protected.is_protected(&path, name) {
            continue;
        }
        let mtime = entry.metadata()?.modified()?;
        entries.push((mtime, name.to_owned(), path));
    }

    // Sort newest first; break equal mtimes by timestamped name descending.
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    let max_age = Duration::from_secs(opts.max_age_days.saturating_mul(SECS_PER_DAY));
    let mut pruned = Vec::new();

    for (mtime, _name, path) in entries.into_iter().skip(opts.keep_last) {
        if opts.max_age_days > 0 {
            let Ok(age) = now.duration_since(mtime) else {
                continue;
            };
            if age <= max_age {
                continue;
            }
        }
        let bytes = dir_size(&path)?;
        if !opts.dry_run {
            fs::remove_dir_all(&path)?;
        }
        pruned.push(PruneCandidate { path, bytes });
    }

    Ok(pruned)
}

/// Prune old timestamped receipt directories under `opts.build_dir/{gate,certify}`.
pub fn prune_receipts(opts: &PruneOptions) -> Result<PruneReport, ReleaseError> {
    prune_receipts_at(opts, SystemTime::now())
}

/// Prune receipts relative to an explicit `now` timestamp (deterministic for tests).
pub fn prune_receipts_at(
    opts: &PruneOptions,
    now: SystemTime,
) -> Result<PruneReport, ReleaseError> {
    let mut candidates = Vec::new();
    for subdir in RECEIPT_SUBDIRS {
        let dir = opts.build_dir.join(subdir);
        candidates.extend(prune_receipt_dir(&dir, opts, now)?);
    }
    let total_bytes = candidates
        .iter()
        .fold(0_u64, |acc, item| acc.saturating_add(item.bytes));
    Ok(PruneReport {
        candidates,
        total_bytes,
        dry_run: opts.dry_run,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn days_ago(now: SystemTime, days: u64) -> SystemTime {
        now.checked_sub(Duration::from_secs(days * SECS_PER_DAY))
            .expect("timestamp underflow")
    }

    #[cfg(windows)]
    fn set_dir_modified(dir: &Path, mtime: SystemTime) -> std::io::Result<()> {
        use std::os::windows::fs::OpenOptionsExt;

        const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir)?
            .set_modified(mtime)
    }

    #[cfg(not(windows))]
    fn set_dir_modified(dir: &Path, mtime: SystemTime) -> std::io::Result<()> {
        fs::File::open(dir)?.set_modified(mtime)
    }

    fn make_receipt(parent: &Path, name: &str, payload: &[u8], mtime: SystemTime) -> PathBuf {
        let dir = parent.join(name);
        fs::create_dir_all(&dir).expect("create receipt dir");
        let file = dir.join("receipt.json");
        fs::write(&file, payload).expect("write payload");
        fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .expect("open payload")
            .set_modified(mtime)
            .expect("set payload mtime");
        set_dir_modified(&dir, mtime).expect("set receipt dir mtime");
        dir
    }

    #[test]
    fn timestamped_name_matcher_accepts_receipts_and_rejects_other_entries() {
        assert!(is_timestamped_receipt_name("20261018T090024Z-abc1234"));
        assert!(is_timestamped_receipt_name("20261018T090024Z-abc1234-fast"));
        assert!(is_timestamped_receipt_name("20261018T090024Z"));
        assert!(!is_timestamped_receipt_name("latest"));
        assert!(!is_timestamped_receipt_name("accepted-20261018T090024Z"));
        assert!(!is_timestamped_receipt_name("oracle"));
        assert!(!is_timestamped_receipt_name(".lock"));
        assert!(!is_timestamped_receipt_name("20261018T090024Zextra"));
    }

    #[test]
    fn protects_accepted_latest_non_receipts_and_outside_dirs() {
        let scratch = psiv_testkit::scratch_dir("prune-protected");
        let build = scratch.join("build");
        let gate = build.join("gate");
        let certify = build.join("certify");
        let other = build.join("candidate");
        let now = SystemTime::now();
        let old = days_ago(now, 60);

        let accepted_gate = make_receipt(&gate, "accepted-release-1", b"keep", old);
        let latest_dir = make_receipt(&gate, "latest", b"keep", old);
        let old_gate = make_receipt(&gate, "20260101T000000Z-aaaaaaa", b"prune-me", old);
        fs::write(gate.join(".lock"), b"").expect("write lock");

        let oracle_cache = make_receipt(&certify, "oracle", b"oracle-frame", old);
        let accepted_cert = make_receipt(&certify, "accepted-baseline", b"keep", old);
        let old_cert = make_receipt(&certify, "20260102T000000Z-bbbbbbb", b"prune-cert", old);

        let outside = make_receipt(&other, "20260101T000000Z-ccccccc", b"outside", old);

        let report = prune_receipts_at(
            &PruneOptions {
                build_dir: build,
                keep_last: 0,
                max_age_days: 0,
                dry_run: false,
            },
            now,
        )
        .expect("prune should succeed");

        let pruned: BTreeSet<PathBuf> = report.candidates.into_iter().map(|c| c.path).collect();
        assert_eq!(pruned, BTreeSet::from([old_gate.clone(), old_cert.clone()]));
        assert!(!old_gate.exists());
        assert!(!old_cert.exists());
        assert!(accepted_gate.exists());
        assert!(latest_dir.exists());
        assert!(gate.join(".lock").exists());
        assert!(oracle_cache.exists());
        assert!(accepted_cert.exists());
        assert!(outside.exists());
    }

    #[test]
    fn preserves_keep_last_newest_non_protected_per_directory() {
        let scratch = psiv_testkit::scratch_dir("prune-keep-last");
        let build = scratch.join("build");
        let gate = build.join("gate");
        let certify = build.join("certify");
        let now = SystemTime::now();

        // Protected entries must not consume keep_last slots.
        let accepted = make_receipt(&gate, "accepted-gold", b"gold", days_ago(now, 1));
        let g1 = make_receipt(&gate, "20260101T000000Z-1111111", b"g1", days_ago(now, 40));
        let g2 = make_receipt(&gate, "20260102T000000Z-2222222", b"g2", days_ago(now, 30));
        let g3 = make_receipt(&gate, "20260103T000000Z-3333333", b"g3", days_ago(now, 20));
        let g4 = make_receipt(&gate, "20260104T000000Z-4444444", b"g4", days_ago(now, 10));

        let c1 = make_receipt(
            &certify,
            "20260101T000000Z-aaaaaaa",
            b"c1",
            days_ago(now, 50),
        );
        let c2 = make_receipt(
            &certify,
            "20260102T000000Z-bbbbbbb",
            b"c2",
            days_ago(now, 25),
        );
        let c3 = make_receipt(
            &certify,
            "20260103T000000Z-ccccccc",
            b"c3",
            days_ago(now, 15),
        );

        let report = prune_receipts_at(
            &PruneOptions {
                build_dir: build,
                keep_last: 2,
                max_age_days: 0,
                dry_run: false,
            },
            now,
        )
        .expect("prune should succeed");

        let pruned: BTreeSet<PathBuf> = report.candidates.into_iter().map(|c| c.path).collect();
        assert_eq!(pruned, BTreeSet::from([g1.clone(), g2.clone(), c1.clone()]));
        assert!(accepted.exists());
        assert!(g3.exists());
        assert!(g4.exists());
        assert!(c2.exists());
        assert!(c3.exists());
        assert!(!g1.exists());
        assert!(!g2.exists());
        assert!(!c1.exists());
    }

    #[test]
    fn respects_max_age_days_threshold() {
        let scratch = psiv_testkit::scratch_dir("prune-max-age");
        let build = scratch.join("build");
        let gate = build.join("gate");
        let now = SystemTime::now();

        let newest = make_receipt(&gate, "20260215T000000Z-5555555", b"new", days_ago(now, 1));
        let young = make_receipt(
            &gate,
            "20260210T000000Z-4444444",
            b"young",
            days_ago(now, 5),
        );
        let border = make_receipt(
            &gate,
            "20260202T000000Z-3333333",
            b"border",
            days_ago(now, 13),
        );
        let old1 = make_receipt(
            &gate,
            "20260130T000000Z-2222222",
            b"old1",
            days_ago(now, 15),
        );
        let old2 = make_receipt(
            &gate,
            "20260115T000000Z-1111111",
            b"old2",
            days_ago(now, 30),
        );

        let report = prune_receipts_at(
            &PruneOptions {
                build_dir: build,
                keep_last: 1,
                max_age_days: 14,
                dry_run: false,
            },
            now,
        )
        .expect("prune should succeed");

        let pruned: BTreeSet<PathBuf> = report.candidates.into_iter().map(|c| c.path).collect();
        assert_eq!(pruned, BTreeSet::from([old1.clone(), old2.clone()]));
        assert!(newest.exists());
        assert!(young.exists());
        assert!(border.exists());
        assert!(!old1.exists());
        assert!(!old2.exists());
    }

    #[cfg(unix)]
    #[test]
    fn protects_symlink_targets_of_latest_and_accepted() {
        use std::os::unix::fs::symlink;

        let scratch = psiv_testkit::scratch_dir("prune-symlinks");
        let build = scratch.join("build");
        let gate = build.join("gate");
        let now = SystemTime::now();
        let old = days_ago(now, 90);

        let latest_target = make_receipt(&gate, "20260101T000000Z-1111111", b"latest", old);
        let accepted_target = make_receipt(&gate, "20260102T000000Z-2222222", b"accepted", old);
        let chained_target = make_receipt(&gate, "20260103T000000Z-3333333", b"chained", old);
        let disposable = make_receipt(&gate, "20260104T000000Z-4444444", b"delete", old);

        // Relative symlink for `latest`.
        symlink("20260101T000000Z-1111111", gate.join("latest")).expect("symlink latest");
        // Absolute symlink for `accepted-abs`.
        symlink(&accepted_target, gate.join("accepted-abs")).expect("symlink accepted-abs");
        // Chained symlink: `accepted-chain` -> `accepted-hop` -> `chained_target`.
        symlink("20260103T000000Z-3333333", gate.join("accepted-hop")).expect("symlink hop");
        symlink("accepted-hop", gate.join("accepted-chain")).expect("symlink chain");

        let report = prune_receipts_at(
            &PruneOptions {
                build_dir: build,
                keep_last: 0,
                max_age_days: 0,
                dry_run: false,
            },
            now,
        )
        .expect("prune should succeed");

        assert_eq!(report.candidates.len(), 1);
        assert_eq!(report.candidates[0].path, disposable);
        assert!(!disposable.exists());
        assert!(latest_target.exists());
        assert!(accepted_target.exists());
        assert!(chained_target.exists());
        assert!(fs::symlink_metadata(gate.join("latest")).is_ok());
        assert!(fs::symlink_metadata(gate.join("accepted-abs")).is_ok());
        assert!(fs::symlink_metadata(gate.join("accepted-chain")).is_ok());
    }

    #[test]
    fn dry_run_lists_candidates_and_bytes_without_removing_anything() {
        let scratch = psiv_testkit::scratch_dir("prune-dry-run");
        let build = scratch.join("build");
        let gate = build.join("gate");
        let now = SystemTime::now();
        let old = days_ago(now, 30);

        let kept = make_receipt(
            &gate,
            "20260201T000000Z-2222222",
            b"keep-me",
            days_ago(now, 1),
        );
        let old_dir = make_receipt(&gate, "20260101T000000Z-1111111", b"0123456789", old);
        let nested = old_dir.join("logs");
        fs::create_dir_all(&nested).expect("create nested");
        fs::write(nested.join("step.log"), vec![b'x'; 250]).expect("write nested log");
        fs::File::open(&old_dir)
            .expect("open old dir")
            .set_modified(old)
            .expect("restore old mtime");

        let dry = prune_receipts_at(
            &PruneOptions {
                build_dir: build.clone(),
                keep_last: 1,
                max_age_days: 14,
                dry_run: true,
            },
            now,
        )
        .expect("dry run should succeed");

        assert!(dry.dry_run);
        assert_eq!(dry.candidates.len(), 1);
        assert_eq!(dry.candidates[0].path, old_dir);
        assert_eq!(dry.candidates[0].bytes, 260);
        assert_eq!(dry.total_bytes, 260);
        assert!(old_dir.exists(), "dry-run must not delete candidate");
        assert!(kept.exists());

        let live = prune_receipts_at(
            &PruneOptions {
                build_dir: build,
                keep_last: 1,
                max_age_days: 14,
                dry_run: false,
            },
            now,
        )
        .expect("live prune should succeed");

        assert!(!live.dry_run);
        assert_eq!(live.total_bytes, 260);
        assert!(!old_dir.exists());
        assert!(kept.exists());
    }

    #[test]
    fn missing_directories_are_handled_cleanly() {
        let scratch = psiv_testkit::scratch_dir("prune-empty");
        let report = prune_receipts_at(
            &PruneOptions {
                build_dir: scratch.join("nonexistent-build"),
                keep_last: 10,
                max_age_days: 14,
                dry_run: false,
            },
            SystemTime::now(),
        )
        .expect("missing build dir should succeed");
        assert!(report.candidates.is_empty());
        assert_eq!(report.total_bytes, 0);
    }

    #[test]
    fn defaults_and_future_mtime_are_preserved() {
        let defaults = PruneOptions::default();
        assert_eq!(defaults.build_dir, PathBuf::from("build"));
        assert_eq!(defaults.keep_last, 10);
        assert_eq!(defaults.max_age_days, 14);
        assert!(!defaults.dry_run);

        let scratch = psiv_testkit::scratch_dir("prune-future");
        let build = scratch.join("build");
        let gate = build.join("gate");
        let now = SystemTime::now();
        let future = now + Duration::from_secs(SECS_PER_DAY);
        let future_dir = make_receipt(&gate, "20261231T000000Z-fffffff", b"future", future);

        let report = prune_receipts_at(
            &PruneOptions {
                build_dir: build,
                keep_last: 0,
                max_age_days: 14,
                dry_run: false,
            },
            now,
        )
        .expect("prune should succeed");
        assert!(report.candidates.is_empty());
        assert!(future_dir.exists());
    }
}
