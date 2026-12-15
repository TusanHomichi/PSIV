//! Repository source enumeration (`repo_files`), no-follow entry identity
//! (`source_entry_identity`), and Git working-tree identity (`source_identity`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde::{Deserialize, Serialize};

use super::EvidenceError;
use super::identity::extract_stat_fields;

const GIT_ENV_OVERRIDES: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_COMMON_DIR",
];

/// Entry classification recorded by [`source_entry_identity`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceEntryKind {
    Symlink,
    File,
    Special,
}

/// `lstat`-based identity of a single repository entry without following
/// symlinks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceEntryIdentity {
    pub mode: u32,
    pub device: u64,
    pub inode: u64,
    pub size: u64,
    pub mtime_ns: i64,
    pub ctime_ns: i64,
    pub kind: SourceEntryKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_sha256: Option<String>,
}

/// One record from `git status --porcelain=v1 -z --untracked-files=all`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirtyStatusEntry {
    pub status: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub other_path: Option<String>,
}

/// Complete Git repository snapshot before or after a native tape replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceIdentity {
    pub head: String,
    pub dirty_status: Vec<DirtyStatusEntry>,
    pub diff_sha256: String,
    pub repository_entries: BTreeMap<String, SourceEntryIdentity>,
}

fn run_git(root: &Path, args: &[&str]) -> Result<Output, EvidenceError> {
    let mut command = Command::new("git");
    for key in GIT_ENV_OVERRIDES {
        command.env_remove(key);
    }
    command
        .args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Under CLI supervision the query is itself cancellable. Never wait
    // for a Git process holding a pipe with a plain Command::output.
    let output = crate::preflight_output(&mut command).map_err(|error| {
        EvidenceError::new(format!("cannot run git in {}: {error}", root.display()))
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(EvidenceError::new(format!(
            "git {} failed in {}: {}",
            args.join(" "),
            root.display(),
            if stderr.is_empty() {
                format!("exit {}", output.status)
            } else {
                stderr
            }
        )));
    }
    Ok(output)
}

fn ensure_git_worktree_root(root: &Path) -> Result<(), EvidenceError> {
    let meta = fs::metadata(root).map_err(|error| {
        EvidenceError::new(format!("cannot inspect {}: {error}", root.display()))
    })?;
    if !meta.is_dir() {
        return Err(EvidenceError::new(format!(
            "{} is not a directory",
            root.display()
        )));
    }
    let top_output = run_git(root, &["rev-parse", "--show-toplevel"])?;
    let toplevel = std::str::from_utf8(&top_output.stdout)
        .map_err(|error| EvidenceError::new(format!("non-UTF-8 git toplevel: {error}")))?
        .trim();
    let canon_root = fs::canonicalize(root).map_err(|error| {
        EvidenceError::new(format!("cannot resolve {}: {error}", root.display()))
    })?;
    let canon_top = fs::canonicalize(toplevel).map_err(|error| {
        EvidenceError::new(format!("cannot resolve git toplevel {toplevel}: {error}"))
    })?;
    if canon_root != canon_top {
        return Err(EvidenceError::new(format!(
            "{} is not a Git worktree root (toplevel is {toplevel})",
            root.display()
        )));
    }
    Ok(())
}

/// Sorted repository-relative paths belonging to the change at `root`:
/// `git ls-files -z --cached --others --exclude-standard [-- patterns]`,
/// dropping tracked files deleted from disk while keeping dangling symlinks.
///
/// Mirrors `tools/repo_files.py::repo_files` and `psiv-check`'s `repo_files`,
/// failing closed on non-worktree roots, non-UTF-8 paths, or unreadable entries.
pub fn repo_files(root: &Path, patterns: &[&str]) -> Result<Vec<String>, EvidenceError> {
    ensure_git_worktree_root(root)?;
    repo_files_checked(root, patterns)
}

fn repo_files_checked(root: &Path, patterns: &[&str]) -> Result<Vec<String>, EvidenceError> {
    let mut args = vec![
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ];
    if !patterns.is_empty() {
        args.push("--");
        args.extend_from_slice(patterns);
    }
    let output = run_git(root, &args)?;
    if !output.stdout.is_empty() && !output.stdout.ends_with(b"\0") {
        return Err(EvidenceError::new("unterminated Git ls-files -z output"));
    }
    let mut listed = BTreeSet::new();
    for record in output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|slice| !slice.is_empty())
    {
        let text = std::str::from_utf8(record)
            .map_err(|error| EvidenceError::new(format!("non-UTF-8 path from git: {error}")))?;
        listed.insert(text.to_owned());
    }
    let mut existing = Vec::with_capacity(listed.len());
    for rel in listed {
        let full = root.join(&rel);
        match fs::symlink_metadata(&full) {
            Ok(_) => existing.push(rel),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => {
                return Err(EvidenceError::new(format!(
                    "cannot inspect {}: {error}",
                    full.display()
                )));
            }
        }
    }
    Ok(existing)
}

/// Parse `git status --porcelain=v1 -z` bytes, failing closed on unterminated
/// streams, malformed headers, missing rename/copy origins, or non-UTF-8 paths.
pub fn parse_porcelain_z(raw: &[u8]) -> Result<Vec<DirtyStatusEntry>, EvidenceError> {
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    if !raw.ends_with(b"\0") {
        return Err(EvidenceError::new("unterminated Git porcelain status"));
    }
    let fields: Vec<&[u8]> = raw[..raw.len() - 1].split(|byte| *byte == 0).collect();
    let mut entries = Vec::new();
    let mut index = 0;
    while index < fields.len() {
        let record = fields[index];
        if record.len() < 4 || record[2] != b' ' {
            return Err(EvidenceError::new("malformed Git porcelain status"));
        }
        let state = &record[..2];
        let status = std::str::from_utf8(state)
            .map_err(|error| EvidenceError::new(format!("non-UTF-8 Git status code: {error}")))?
            .to_owned();
        let path = std::str::from_utf8(&record[3..])
            .map_err(|error| EvidenceError::new(format!("non-UTF-8 Git status path: {error}")))?
            .to_owned();
        let other_path = if state.contains(&b'R') || state.contains(&b'C') {
            index += 1;
            if index >= fields.len() {
                return Err(EvidenceError::new("missing Git rename/copy origin"));
            }
            let origin = std::str::from_utf8(fields[index]).map_err(|error| {
                EvidenceError::new(format!("non-UTF-8 Git rename/copy origin: {error}"))
            })?;
            Some(origin.to_owned())
        } else {
            None
        };
        entries.push(DirtyStatusEntry {
            status,
            path,
            other_path,
        });
        index += 1;
    }
    Ok(entries)
}

/// Identify a single repository entry via `lstat` without traversing symbolic
/// links.
pub fn source_entry_identity(path: &Path) -> Result<SourceEntryIdentity, EvidenceError> {
    crate::scan::Scan::Complete.source_entry_identity(path)
}

impl crate::scan::Scan<'_> {
    pub(crate) fn source_entry_identity(
        self,
        path: &Path,
    ) -> Result<SourceEntryIdentity, EvidenceError> {
        self.check().map_err(EvidenceError::new)?;
        let info = fs::symlink_metadata(path).map_err(|error| {
            EvidenceError::new(format!("cannot lstat {}: {error}", path.display()))
        })?;
        let (device, inode, size, mtime_ns, ctime_ns) = extract_stat_fields(&info, path)?;
        let mode = extract_unix_mode(&info, path)?;
        let file_type = info.file_type();
        if file_type.is_symlink() {
            let target = fs::read_link(path).map_err(|error| {
                EvidenceError::new(format!("cannot readlink {}: {error}", path.display()))
            })?;
            let target_bytes = os_str_bytes(target.as_os_str(), path)?;
            Ok(SourceEntryIdentity {
                mode,
                device,
                inode,
                size,
                mtime_ns,
                ctime_ns,
                kind: SourceEntryKind::Symlink,
                sha256: None,
                link_sha256: Some(crate::sha256(target_bytes)),
            })
        } else if file_type.is_file() {
            let file = open_regular_nofollow(path, device, inode)?;
            let digest = kit_oracle::sha256_reader(self.reader(file)).map_err(|error| {
                EvidenceError::new(format!("cannot hash {}: {error}", path.display()))
            })?;
            Ok(SourceEntryIdentity {
                mode,
                device,
                inode,
                size,
                mtime_ns,
                ctime_ns,
                kind: SourceEntryKind::File,
                sha256: Some(digest),
                link_sha256: None,
            })
        } else {
            Ok(SourceEntryIdentity {
                mode,
                device,
                inode,
                size,
                mtime_ns,
                ctime_ns,
                kind: SourceEntryKind::Special,
                sha256: None,
                link_sha256: None,
            })
        }
    }
}

/// Sample both parts of the revision under the same stop policy. A Git
/// process can finish just as the caller requests cancellation, before we
/// start hashing its (potentially large) output.
fn git_revision(
    root: &Path,
    scan: crate::scan::Scan<'_>,
    query: impl Fn(&[&str]) -> Result<Vec<u8>, EvidenceError>,
) -> Result<(String, String), EvidenceError> {
    scan.check().map_err(EvidenceError::new)?;
    let head_out = query(&["rev-parse", "HEAD"])?;
    let head = std::str::from_utf8(&head_out)
        .map_err(|error| EvidenceError::new(format!("non-UTF-8 HEAD: {error}")))?
        .trim()
        .to_owned();
    if head.is_empty() {
        return Err(EvidenceError::new(format!(
            "git rev-parse HEAD returned empty output in {}",
            root.display()
        )));
    }
    scan.check().map_err(EvidenceError::new)?;
    let diff = query(&["diff", "--no-ext-diff", "--binary", "HEAD"])?;
    let digest = scan.sha256_bytes(&diff).map_err(EvidenceError::new)?;
    Ok((head, digest))
}

/// Capture `HEAD`, porcelain `-z` dirty status, binary diff SHA-256 against
/// `HEAD`, and `lstat`-based identities of all repository files at `root`.
pub fn source_identity(root: &Path) -> Result<SourceIdentity, EvidenceError> {
    source_identity_for_run(root, None, crate::scan::Scan::Complete)
}

/// Exclude only the untracked descendants of a previously absent, privately
/// created result directory. Tracked changes and neighboring names still count.
pub(crate) fn source_identity_for_run(
    root: &Path,
    output: Option<&Path>,
    scan: crate::scan::Scan<'_>,
) -> Result<SourceIdentity, EvidenceError> {
    scan.check().map_err(EvidenceError::new)?;
    ensure_git_worktree_root(root)?;
    let status_out = run_git(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    let mut dirty_status = parse_porcelain_z(&status_out.stdout)?;
    let mut generated = BTreeSet::new();
    if let Some(output) = output.and_then(|out| out.strip_prefix(root).ok()) {
        dirty_status.retain(|entry| {
            if entry.status == "??" && Path::new(&entry.path).starts_with(output) {
                generated.insert(entry.path.clone());
                false
            } else {
                true
            }
        });
    }
    let (head, diff_sha256) = git_revision(root, scan, |args| {
        run_git(root, args).map(|result| result.stdout)
    })?;
    let mut repository_entries = BTreeMap::new();
    for name in repo_files_checked(root, &[])? {
        if generated.contains(&name) {
            continue;
        }
        let entry = scan.source_entry_identity(&root.join(&name))?;
        repository_entries.insert(name, entry);
    }
    Ok(SourceIdentity {
        head,
        dirty_status,
        diff_sha256,
        repository_entries,
    })
}

#[cfg(target_os = "linux")]
fn open_regular_nofollow(
    path: &Path,
    expected_dev: u64,
    expected_ino: u64,
) -> Result<File, EvidenceError> {
    use rustix::fs::{Mode, OFlags};
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|error| EvidenceError::new(format!("cannot open {}: {error}", path.display())))?;
    let file = File::from(fd);
    verify_opened_regular(&file, path, expected_dev, expected_ino)?;
    Ok(file)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn open_regular_nofollow(
    path: &Path,
    expected_dev: u64,
    expected_ino: u64,
) -> Result<File, EvidenceError> {
    let file = File::open(path)
        .map_err(|error| EvidenceError::new(format!("cannot open {}: {error}", path.display())))?;
    verify_opened_regular(&file, path, expected_dev, expected_ino)?;
    Ok(file)
}

#[cfg(not(unix))]
fn open_regular_nofollow(
    path: &Path,
    _expected_dev: u64,
    _expected_ino: u64,
) -> Result<File, EvidenceError> {
    Err(EvidenceError::new(format!(
        "POSIX no-follow file hashing unavailable on this platform for {}",
        path.display()
    )))
}

#[cfg(unix)]
fn verify_opened_regular(
    file: &File,
    path: &Path,
    expected_dev: u64,
    expected_ino: u64,
) -> Result<(), EvidenceError> {
    use std::os::unix::fs::MetadataExt;
    let meta = file
        .metadata()
        .map_err(|error| EvidenceError::new(format!("cannot fstat {}: {error}", path.display())))?;
    if !meta.is_file() || meta.dev() != expected_dev || meta.ino() != expected_ino {
        return Err(EvidenceError::new(format!(
            "entry changed while hashing {}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn extract_unix_mode(meta: &fs::Metadata, _path: &Path) -> Result<u32, EvidenceError> {
    use std::os::unix::fs::MetadataExt;
    Ok(meta.mode())
}

#[cfg(not(unix))]
fn extract_unix_mode(_meta: &fs::Metadata, path: &Path) -> Result<u32, EvidenceError> {
    Err(EvidenceError::new(format!(
        "POSIX mode unavailable on this platform for {}",
        path.display()
    )))
}

#[cfg(unix)]
fn os_str_bytes<'a>(value: &'a std::ffi::OsStr, _path: &Path) -> Result<&'a [u8], EvidenceError> {
    use std::os::unix::ffi::OsStrExt;
    Ok(value.as_bytes())
}

#[cfg(not(unix))]
fn os_str_bytes<'a>(value: &'a std::ffi::OsStr, path: &Path) -> Result<&'a [u8], EvidenceError> {
    value.to_str().map(str::as_bytes).ok_or_else(|| {
        EvidenceError::new(format!("non-UTF-8 symlink target at {}", path.display()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::Scan;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn cancellation_after_git_exits_prevents_a_revision_claim() {
        let diff = vec![0xA7; 3 * 64 * 1024];
        for stop_at in [Some("rev-parse"), Some("diff"), None] {
            let stop = AtomicBool::new(false);
            let result = git_revision(Path::new("."), Scan::UntilStop(Some(&stop)), |args| {
                assert!(
                    !stop.load(Ordering::Acquire),
                    "started Git after cancellation"
                );
                let bytes = match args {
                    ["rev-parse", "HEAD"] => b"abc123\n".to_vec(),
                    ["diff", "--no-ext-diff", "--binary", "HEAD"] => diff.clone(),
                    _ => panic!("unexpected query {args:?}"),
                };
                if stop_at == Some(args[0]) {
                    stop.store(true, Ordering::Release);
                }
                Ok(bytes)
            });
            if stop_at.is_some() {
                assert_eq!(result.unwrap_err().0, "interrupted");
            } else {
                assert_eq!(
                    result.unwrap(),
                    (String::from("abc123"), crate::sha256(&diff))
                );
            }
        }
    }
}
