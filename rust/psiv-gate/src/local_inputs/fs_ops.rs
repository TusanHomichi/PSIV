//! Filesystem, symlink, locking, and globbing primitives for `local_inputs`.

use std::collections::VecDeque;
use std::env;
use std::fs::{self, File, FileTimes, OpenOptions, Permissions, TryLockError};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const MAX_SYMLINK_HOPS: usize = 40;

/// Format a duration identically to `tools/local_inputs.py::_duration`.
pub(crate) fn format_duration(duration: Duration) -> String {
    let total = duration.as_secs();
    let minutes = total / 60;
    let seconds = total % 60;
    if minutes > 0 {
        format!("{minutes}m{seconds:02}s")
    } else {
        format!("{seconds}s")
    }
}

/// The entry a cache directory belongs to: `<label>`, or a dot-named staging
/// or removal directory `.<label>.<what>`.
pub(crate) fn entry_label(name: &str) -> &str {
    name.trim_start_matches('.').split('.').next().unwrap_or("")
}

/// Return the entry label when `name` is an owned dot-named staging or removal
/// directory (`<dot><label>.build-<pid>` or `<dot><label>.removing-<pid>`), or
/// `None` for any other dot-named directory so `prune` never deletes non-owned
/// paths.
pub(crate) fn owned_dot_dir_label(name: &str) -> Option<&str> {
    let rest = name.strip_prefix('.')?;
    let (label, suffix) = rest.rsplit_once('.')?;
    if label.is_empty() || label.starts_with('.') || label.contains('.') {
        return None;
    }
    let pid = suffix
        .strip_prefix("build-")
        .or_else(|| suffix.strip_prefix("removing-"))?;
    if pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(label)
}

/// True when `path` exists as any directory entry, including a dangling symlink
/// (matching Python's `os.path.lexists`).
pub(crate) fn lexists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// True when `path` itself is a symlink (even if dangling).
pub(crate) fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// Lexical `os.path.abspath`: joins relative paths onto `base` (or cwd) and
/// collapses `.` and `..` without touching the filesystem.
pub(crate) fn abspath(path: &Path, base: Option<&Path>) -> io::Result<PathBuf> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match base {
            Some(dir) => dir.join(path),
            None => env::current_dir()?.join(path),
        }
    };
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    if out.as_os_str().is_empty() {
        out.push("/");
    }
    Ok(out)
}

/// Resolve symlinks and `.`/`..` components even when trailing components do
/// not yet exist (matching Python's `Path.resolve(strict=False)`).
pub(crate) fn resolve_path(path: &Path) -> io::Result<PathBuf> {
    resolve_path_from(path, None)
}

pub(crate) fn resolve_path_from(path: &Path, base: Option<&Path>) -> io::Result<PathBuf> {
    let start = if path.is_absolute() {
        path.to_path_buf()
    } else {
        match base {
            Some(dir) => dir.join(path),
            None => env::current_dir()?.join(path),
        }
    };

    let mut queue: VecDeque<PathBuf> = start
        .components()
        .map(|c| PathBuf::from(c.as_os_str()))
        .collect();
    let mut resolved = PathBuf::from("/");
    let mut hops = 0usize;

    while let Some(part) = queue.pop_front() {
        let Some(comp) = part.components().next() else {
            continue;
        };
        match comp {
            Component::RootDir => {
                resolved = PathBuf::from("/");
            }
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Prefix(p) => {
                resolved.push(p.as_os_str());
            }
            Component::Normal(seg) => {
                let candidate = resolved.join(seg);
                match fs::symlink_metadata(&candidate) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        hops += 1;
                        if hops > MAX_SYMLINK_HOPS {
                            return Err(io::Error::from_raw_os_error(
                                nix::errno::Errno::ELOOP as i32,
                            ));
                        }
                        let target = fs::read_link(&candidate)?;
                        let target_parts: Vec<PathBuf> = target
                            .components()
                            .map(|c| PathBuf::from(c.as_os_str()))
                            .collect();
                        if target.is_absolute() {
                            resolved = PathBuf::from("/");
                        }
                        for piece in target_parts.into_iter().rev() {
                            queue.push_front(piece);
                        }
                    }
                    _ => {
                        resolved = candidate;
                    }
                }
            }
        }
    }
    Ok(resolved)
}

/// Remove write permission (`0o222`) from everything under `root`, but not
/// `root` itself, without following or modifying symlinks.
pub(crate) fn freeze_tree(root: &Path) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            freeze_tree(&path)?;
        }
        let mode = (meta.mode() & 0o7777) & !0o222;
        fs::set_permissions(&path, Permissions::from_mode(mode))?;
    }
    Ok(())
}

/// Remove a directory tree (or file/symlink) that [`freeze_tree`] may have made
/// read-only. Does not follow symlinks.
pub(crate) fn remove_tree(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return fs::remove_file(path);
    }
    make_dirs_writable(path)?;
    fs::remove_dir_all(path)
}

fn make_dirs_writable(dir: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(dir)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Ok(());
    }
    let mode = (meta.mode() & 0o7777) | 0o700;
    fs::set_permissions(dir, Permissions::from_mode(mode))?;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let child_meta = fs::symlink_metadata(&path)?;
        if !child_meta.file_type().is_symlink() && child_meta.is_dir() {
            make_dirs_writable(&path)?;
        }
    }
    Ok(())
}

/// Create `path` if missing and refresh its atime/mtime to now (matching
/// Python's `Path.touch()`).
pub(crate) fn touch_file(path: &Path) -> io::Result<()> {
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    let now = SystemTime::now();
    file.set_times(FileTimes::new().set_accessed(now).set_modified(now))
}

/// RAII guard for an exclusive `flock(2)` lock.
///
/// Explicitly calls `LOCK_UN` on drop before closing the descriptor so a
/// concurrently-forked child thread's transient `O_CLOEXEC` fd duplicate
/// cannot keep the open file description locked between `fork()` and `execve()`.
pub(crate) struct FileLock(File);

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Open `path` (`O_RDWR | O_CREAT`, mode `0o644`) and acquire a non-blocking
/// exclusive `flock(2)`, reporting every `wait_report` while blocked.
pub(crate) fn lock_file(
    path: &Path,
    label: &str,
    wait_report: Duration,
    say: &dyn Fn(&str),
) -> io::Result<FileLock> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o644)
        .open(path)?;
    let started = Instant::now();
    let mut reported = started;
    let sleep_step = wait_report.min(Duration::from_secs(1));
    loop {
        crate::supervise::check_stop()?;
        match file.try_lock() {
            Ok(()) => return Ok(FileLock(file)),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(err)) if is_lock_contention(&err) => {}
            Err(TryLockError::Error(err)) => return Err(err),
        }
        let now = Instant::now();
        if now.duration_since(reported) >= wait_report {
            say(&format!(
                "still waiting for {label}, which another job is building ({} so far)",
                format_duration(now.duration_since(started))
            ));
            reported = now;
        }
        if !sleep_step.is_zero() {
            thread::sleep(sleep_step);
        }
    }
}

/// Non-blocking exclusive `flock(2)` on `path`; returns `None` when locked or
/// on OS error (matching `tools/local_inputs.py::_try_lock`).
pub(crate) fn try_lock_file(path: &Path) -> Option<FileLock> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o644)
        .open(path)
        .ok()?;
    match file.try_lock() {
        Ok(()) => Some(FileLock(file)),
        Err(_) => None,
    }
}

fn is_lock_contention(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(code)
            if code == nix::errno::Errno::EAGAIN as i32
                || code == nix::errno::Errno::EACCES as i32
    )
}

/// Link `relative` under `worktree` to `target`. Returns `Ok(false)` when
/// `worktree/relative` already exists (unless it is a symlink and `repoint` is
/// true, in which case it is repointed if its resolved target differs).
pub(crate) fn symlink_entry(
    worktree: &Path,
    relative: &Path,
    target: &Path,
    repoint: bool,
) -> io::Result<bool> {
    let path = worktree.join(relative);
    if is_symlink(&path) && repoint {
        if resolve_path(&path)? == resolve_path(target)? {
            return Ok(true);
        }
        fs::remove_file(&path)?;
    } else if lexists(&path) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    symlink(target, &path)?;
    Ok(true)
}

/// Expand a slash-separated glob pattern relative to `root` (supporting `*` and
/// `?` in any path segment) and return matches sorted lexicographically.
pub(crate) fn glob_paths(root: &Path, pattern: &str) -> io::Result<Vec<PathBuf>> {
    let segments: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let mut current = vec![root.to_path_buf()];
    for seg in segments {
        let mut next = Vec::new();
        let has_wild = seg.contains('*') || seg.contains('?');
        for dir in current {
            if !has_wild {
                let candidate = dir.join(seg);
                if lexists(&candidate) {
                    next.push(candidate);
                }
                continue;
            }
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries {
                let entry = entry?;
                let file_name = entry.file_name();
                let Some(name) = file_name.to_str() else {
                    continue;
                };
                if wildcard_match(seg, name) {
                    next.push(entry.path());
                }
            }
        }
        current = next;
        if current.is_empty() {
            break;
        }
    }
    current.sort();
    Ok(current)
}

pub(crate) fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star_p, mut star_t) = (None, 0);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_formatting_matches_python() {
        assert_eq!(format_duration(Duration::from_secs(0)), "0s");
        assert_eq!(format_duration(Duration::from_secs(59)), "59s");
        assert_eq!(format_duration(Duration::from_secs(60)), "1m00s");
        assert_eq!(format_duration(Duration::from_secs(125)), "2m05s");
    }

    #[test]
    fn entry_label_extracts_base_name() {
        assert_eq!(entry_label("runtime-pack-abc"), "runtime-pack-abc");
        assert_eq!(
            entry_label(".runtime-pack-abc.build-12"),
            "runtime-pack-abc"
        );
        assert_eq!(entry_label(".generated-z.removing-3"), "generated-z");
    }

    #[test]
    fn owned_dot_dir_label_accepts_only_staging_and_removal_dirs() {
        assert_eq!(
            owned_dot_dir_label(".runtime-pack-abc.build-12"),
            Some("runtime-pack-abc")
        );
        assert_eq!(
            owned_dot_dir_label(".generated-z.removing-3"),
            Some("generated-z")
        );
        assert_eq!(owned_dot_dir_label(".git"), None);
        assert_eq!(owned_dot_dir_label(".keep"), None);
        assert_eq!(owned_dot_dir_label("..."), None);
        assert_eq!(owned_dot_dir_label("..foo.build-1"), None);
        assert_eq!(owned_dot_dir_label(".foo.bar.build-1"), None);
        assert_eq!(owned_dot_dir_label(".foo.build-"), None);
        assert_eq!(owned_dot_dir_label(".foo.build-abc"), None);
        assert_eq!(owned_dot_dir_label("runtime-pack-abc"), None);
    }

    #[test]
    fn wildcard_matching_handles_stars_and_questions() {
        assert!(wildcard_match("*.png", "frame.png"));
        assert!(wildcard_match("*.png", ".png"));
        assert!(!wildcard_match("*.png", "frame.jpg"));
        assert!(wildcard_match("a?c*e", "abcdefe"));
        assert!(!wildcard_match("a?c*e", "acde"));
    }

    #[test]
    fn abspath_normalizes_without_filesystem() {
        assert_eq!(
            abspath(
                Path::new("/elsewhere/heavy.lock"),
                Some(Path::new("/caller"))
            )
            .unwrap(),
            PathBuf::from("/elsewhere/heavy.lock")
        );
        assert_eq!(
            abspath(Path::new("custom.lock"), Some(Path::new("/caller"))).unwrap(),
            PathBuf::from("/caller/custom.lock")
        );
        assert_eq!(
            abspath(Path::new("../other/./a.lock"), Some(Path::new("/x/y"))).unwrap(),
            PathBuf::from("/x/other/a.lock")
        );
    }
}
