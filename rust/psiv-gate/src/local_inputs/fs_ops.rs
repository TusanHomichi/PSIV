//! Filesystem, symlink, locking, and globbing primitives for `local_inputs`.

use std::collections::VecDeque;
use std::env;
use std::fs::{self, DirBuilder, File, FileTimes, OpenOptions, Permissions, TryLockError};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const MAX_SYMLINK_HOPS: usize = 40;
const PRIVATE_DIR_MODE: u32 = 0o700;
const PRIVATE_FILE_MODE: u32 = 0o600;
const FROZEN_FILE_MODE: u32 = 0o400;
const OWNER_RWX_MASK: u32 = 0o0700;
const OWNER_RX_MASK: u32 = 0o0500;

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

/// Return the entry label when `name` is an owned dot-named staging or removal
/// directory (`<dot><label>.build-<pid>` or `<dot><label>.removing-<pid>`), or
/// `None` for any other dot-named directory so `prune` never deletes non-owned
/// paths.
pub(crate) fn owned_dot_dir_label(name: &str) -> Option<&str> {
    let rest = name.strip_prefix('.')?;
    let (label, suffix) = rest.rsplit_once('.')?;
    if label.is_empty()
        || label.starts_with('.')
        || label.contains('.')
        || label.contains('/')
        || label.contains('\\')
        || label.contains('\0')
    {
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

/// Return the entry label when `name` is a valid non-dot published cache entry
/// name (no `.`, path separators, or NUL bytes).
pub(crate) fn owned_cache_dir_label(name: &str) -> Option<&str> {
    if name.is_empty()
        || name.starts_with('.')
        || name.contains('.')
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return None;
    }
    Some(name)
}

fn parse_effective_uid(status: &str) -> io::Result<u32> {
    let euid = status
        .lines()
        .find(|line| line.starts_with("Uid:"))
        .and_then(|line| line.split_whitespace().nth(2))
        .ok_or_else(|| io::Error::other("could not read effective uid from /proc/self/status"))?;
    euid.parse::<u32>()
        .map_err(|err| io::Error::other(format!("invalid effective uid {euid:?}: {err}")))
}

/// Effective UID of the current process from `/proc/self/status`.
pub(crate) fn effective_uid() -> io::Result<u32> {
    let status = fs::read_to_string("/proc/self/status")?;
    parse_effective_uid(&status)
}

/// Verify that `path` is owned by `expected_uid`.
pub(crate) fn check_owner_uid(path: &Path, actual_uid: u32, expected_uid: u32) -> io::Result<()> {
    if actual_uid != expected_uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is owned by uid {actual_uid}, expected uid {expected_uid}",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn normalize_leaf_path(path: &Path) -> PathBuf {
    let cleaned: PathBuf = path.components().collect();
    if cleaned.as_os_str().is_empty() {
        path.to_path_buf()
    } else {
        cleaned
    }
}

fn open_owned_dir_nofollow(path: &Path) -> io::Result<File> {
    let clean = normalize_leaf_path(path);
    let euid = effective_uid()?;
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_DIRECTORY)
        .open(&clean)?;
    let meta = dir.metadata()?;
    if !meta.is_dir() {
        return Err(io::Error::from_raw_os_error(
            nix::errno::Errno::ENOTDIR as i32,
        ));
    }
    check_owner_uid(&clean, meta.uid(), euid)?;
    Ok(dir)
}

/// Verify that `path` is an existing real owned directory and enforce mode `0o700`.
pub(crate) fn enforce_private_dir_mode(path: &Path) -> io::Result<()> {
    let dir = open_owned_dir_nofollow(path)?;
    if (dir.metadata()?.mode() & 0o7777) != PRIVATE_DIR_MODE {
        dir.set_permissions(Permissions::from_mode(PRIVATE_DIR_MODE))?;
    }
    Ok(())
}

/// Atomically create a new directory with owner-only permissions (`0o700`),
/// stripping any inherited special bits such as setgid.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    let clean = normalize_leaf_path(path);
    DirBuilder::new().mode(PRIVATE_DIR_MODE).create(&clean)?;
    enforce_private_dir_mode(&clean)
}

/// Ensure `path` exists as a real, owned directory with mode `0o700` (creating
/// missing parents with `0o700` and refusing symlinks, non-directories, or
/// foreign-owned directories).
pub(crate) fn ensure_private_dir(path: &Path) -> io::Result<()> {
    let clean = normalize_leaf_path(path);
    if let Some(parent) = clean.parent()
        && !parent.as_os_str().is_empty()
        && !lexists(parent)
    {
        DirBuilder::new()
            .recursive(true)
            .mode(PRIVATE_DIR_MODE)
            .create(parent)?;
    }
    match DirBuilder::new().mode(PRIVATE_DIR_MODE).create(&clean) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    enforce_private_dir_mode(&clean)
}

fn normal_components(relative: &Path) -> io::Result<Vec<&std::ffi::OsStr>> {
    let mut comps = Vec::new();
    for comp in relative.components() {
        let Component::Normal(seg) = comp else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid relative path {}", relative.display()),
            ));
        };
        comps.push(seg);
    }
    if comps.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty relative path",
        ));
    }
    Ok(comps)
}

fn check_existing_owned_dir(cur: &Path, euid: u32) -> io::Result<bool> {
    match fs::symlink_metadata(cur) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("refusing to traverse symlink {}", cur.display()),
                ));
            }
            if !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("expected directory at {}", cur.display()),
                ));
            }
            check_owner_uid(cur, meta.uid(), euid)?;
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

/// Validate that every existing path component of `relative` under `root` is a
/// real non-symlink directory owned by the current effective UID.
pub(crate) fn verify_existing_dir_chain(root: &Path, relative: &Path) -> io::Result<()> {
    let euid = effective_uid()?;
    let comps = normal_components(relative)?;
    let mut cur = root.to_path_buf();
    for seg in comps {
        cur.push(seg);
        if !check_existing_owned_dir(&cur, euid)? {
            break;
        }
    }
    Ok(())
}

/// Validate that `relative` is a normal relative path and that no existing
/// intermediate directory under `worktree` is a symlink, non-directory, or
/// owned by another UID.
pub(crate) fn verify_link_parent_dirs(worktree: &Path, relative: &Path) -> io::Result<()> {
    let euid = effective_uid()?;
    let comps = normal_components(relative)?;
    let (_, parent_comps) = comps
        .split_last()
        .expect("normal_components guarantees non-empty components");
    let mut cur = worktree.to_path_buf();
    for seg in parent_comps {
        cur.push(seg);
        if !check_existing_owned_dir(&cur, euid)? {
            break;
        }
    }
    Ok(())
}

/// True when `dir` is a real non-symlink directory owned by `expected_uid`
/// containing a real non-symlink `key_file` owned by `expected_uid`.
pub(crate) fn is_owned_cache_entry(dir: &Path, key_file: &str, expected_uid: u32) -> bool {
    let Ok(dir_meta) = fs::symlink_metadata(dir) else {
        return false;
    };
    if dir_meta.file_type().is_symlink() || !dir_meta.is_dir() || dir_meta.uid() != expected_uid {
        return false;
    }
    let Ok(key_meta) = fs::symlink_metadata(dir.join(key_file)) else {
        return false;
    };
    !key_meta.file_type().is_symlink()
        && key_meta.file_type().is_file()
        && key_meta.uid() == expected_uid
}

/// Validate an existing cache entry before reuse and tighten its owner-only
/// permissions without following symlinks.
pub(crate) fn validate_existing_cache_entry(
    dir: &Path,
    entry_name: &str,
    key_file: &str,
    used_file: &str,
) -> io::Result<()> {
    let euid = effective_uid()?;
    let dir_fd = open_owned_dir_nofollow(dir)?;
    if (dir_fd.metadata()?.mode() & 0o7777) != PRIVATE_DIR_MODE {
        dir_fd.set_permissions(Permissions::from_mode(PRIVATE_DIR_MODE))?;
    }

    let key_path = dir.join(key_file);
    let key_fd = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(&key_path)?;
    let key_meta = key_fd.metadata()?;
    if !key_meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("cache key {} is not a regular file", key_path.display()),
        ));
    }
    check_owner_uid(&key_path, key_meta.uid(), euid)?;
    if (key_meta.mode() & 0o7777) != FROZEN_FILE_MODE {
        key_fd.set_permissions(Permissions::from_mode(FROZEN_FILE_MODE))?;
    }

    let used_path = dir.join(used_file);
    match fs::symlink_metadata(&used_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "cache timestamp {} is not a regular file",
                        used_path.display()
                    ),
                ));
            }
            check_owner_uid(&used_path, meta.uid(), euid)?;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    let payload_path = dir.join(entry_name);
    match fs::symlink_metadata(&payload_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("cache payload {} is a symlink", payload_path.display()),
                ));
            }
            check_owner_uid(&payload_path, meta.uid(), euid)?;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    Ok(())
}

struct FileCleanup {
    path: PathBuf,
    armed: bool,
}

impl FileCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for FileCleanup {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Atomically create a new owner-only (`0o600`) file at `dst` without following
/// symlinks and stream all bytes from `reader` into it.
///
/// Removes any partial `dst` if copying or flushing fails; never removes a
/// pre-existing file if creation itself fails (e.g. `AlreadyExists`).
pub(crate) fn copy_private_file_from<R: io::Read>(reader: &mut R, dst: &Path) -> io::Result<u64> {
    let clean = normalize_leaf_path(dst);
    let dst_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_FILE_MODE)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(&clean)?;
    let mut cleanup = FileCleanup::new(clean);
    let copied = {
        let mut file = dst_file;
        if (file.metadata()?.mode() & 0o7777) != PRIVATE_FILE_MODE {
            file.set_permissions(Permissions::from_mode(PRIVATE_FILE_MODE))?;
        }
        let n = io::copy(reader, &mut file)?;
        file.flush()?;
        n
    };
    cleanup.disarm();
    Ok(copied)
}

/// Atomically create a new owner-only (`0o600`) file at `dst` without following
/// symlinks and write `bytes`, removing any partial file on error.
pub(crate) fn write_private_new_file(dst: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut slice = bytes;
    copy_private_file_from(&mut slice, dst)?;
    Ok(())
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

/// Strip group, other, and special permission bits (`mode & 0o0700`) from every
/// non-symlink entry under `root` (but not `root` itself) without following
/// symlinks.
pub(crate) fn restrict_tree_to_owner(root: &Path) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            restrict_tree_to_owner(&path)?;
        }
        let mode = meta.mode() & OWNER_RWX_MASK;
        if (meta.mode() & 0o7777) != mode {
            fs::set_permissions(&path, Permissions::from_mode(mode))?;
        }
    }
    Ok(())
}

/// Remove write, group, other, and special permission bits (`mode & 0o0500`)
/// from everything under `root`, but not `root` itself, without following or
/// modifying symlinks.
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
        let mode = meta.mode() & OWNER_RX_MASK;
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
    fs::set_permissions(dir, Permissions::from_mode(PRIVATE_DIR_MODE))?;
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

/// Create `path` if missing with owner-only mode (`0o600`), refuse symlinks or
/// foreign-owned files, and refresh its atime/mtime to now.
pub(crate) fn touch_file(path: &Path) -> io::Result<()> {
    let clean = normalize_leaf_path(path);
    let euid = effective_uid()?;
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(PRIVATE_FILE_MODE)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(&clean)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing to touch non-regular file {}", clean.display()),
        ));
    }
    check_owner_uid(&clean, meta.uid(), euid)?;
    if (meta.mode() & 0o7777) != PRIVATE_FILE_MODE {
        file.set_permissions(Permissions::from_mode(PRIVATE_FILE_MODE))?;
    }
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

fn open_private_lock_file(path: &Path) -> io::Result<File> {
    let clean = normalize_leaf_path(path);
    let euid = effective_uid()?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(PRIVATE_FILE_MODE)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(&clean)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("lock path {} is not a regular file", clean.display()),
        ));
    }
    check_owner_uid(&clean, meta.uid(), euid)?;
    if (meta.mode() & 0o7777) != PRIVATE_FILE_MODE {
        file.set_permissions(Permissions::from_mode(PRIVATE_FILE_MODE))?;
    }
    Ok(file)
}

/// Open `path` (`O_RDWR | O_CREAT | O_NOFOLLOW`, mode `0o600`) and acquire a
/// non-blocking exclusive `flock(2)`, reporting every `wait_report` while
/// blocked.
pub(crate) fn lock_file(
    path: &Path,
    label: &str,
    wait_report: Duration,
    say: &dyn Fn(&str),
) -> io::Result<FileLock> {
    let file = open_private_lock_file(path)?;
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
    let file = open_private_lock_file(path).ok()?;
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
/// true, in which case it is repointed if its resolved target differs or loops).
///
/// Refuses to traverse any symlink, non-directory, or foreign-owned directory
/// in the intermediate path components under `worktree`.
pub(crate) fn symlink_entry(
    worktree: &Path,
    relative: &Path,
    target: &Path,
    repoint: bool,
) -> io::Result<bool> {
    let euid = effective_uid()?;
    let comps = normal_components(relative)?;
    let (leaf, parent_comps) = comps
        .split_last()
        .expect("normal_components guarantees non-empty components");

    let mut cur = worktree.to_path_buf();
    for seg in parent_comps {
        cur.push(seg);
        if !check_existing_owned_dir(&cur, euid)? {
            match DirBuilder::new().mode(PRIVATE_DIR_MODE).create(&cur) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    if !check_existing_owned_dir(&cur, euid)? {
                        return Err(err);
                    }
                }
                Err(err) => return Err(err),
            }
        }
    }

    let path = cur.join(leaf);
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() && repoint => {
            check_owner_uid(&path, meta.uid(), euid)?;
            let resolved_target = resolve_path(target)?;
            match resolve_path(&path) {
                Ok(resolved_path) if resolved_path == resolved_target => return Ok(true),
                Ok(_) => {}
                Err(err) if err.raw_os_error() == Some(nix::errno::Errno::ELOOP as i32) => {}
                Err(err) => return Err(err),
            }
            fs::remove_file(&path)?;
        }
        Ok(_) => return Ok(false),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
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

    #[test]
    fn owned_cache_dir_label_accepts_entry_names_and_rejects_dots_or_separators() {
        assert_eq!(
            owned_cache_dir_label("runtime-pack-0123456789abcdef01234567"),
            Some("runtime-pack-0123456789abcdef01234567")
        );
        assert_eq!(
            owned_cache_dir_label("generated-old"),
            Some("generated-old")
        );
        assert_eq!(owned_cache_dir_label(""), None);
        assert_eq!(owned_cache_dir_label(".keep"), None);
        assert_eq!(owned_cache_dir_label("my.dir"), None);
        assert_eq!(owned_cache_dir_label("a/b"), None);
        assert_eq!(owned_cache_dir_label("a\\b"), None);
        assert_eq!(owned_cache_dir_label("a\0b"), None);
    }

    #[test]
    fn parse_effective_uid_and_owner_uid_check_enforce_match() {
        let status = "Name:\tpsiv-gate\nUid:\t1000\t1001\t1002\t1003\nGid:\t100\t100\t100\t100\n";
        assert_eq!(parse_effective_uid(status).unwrap(), 1001);
        assert!(parse_effective_uid("Name:\tnone\n").is_err());
        assert!(parse_effective_uid("Uid:\t1000\tnotnum\t1000\t1000\n").is_err());

        check_owner_uid(Path::new("/cache"), 1001, 1001).unwrap();
        let err = check_owner_uid(Path::new("/cache"), 1002, 1001).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("uid 1002"), "{err}");
    }

    #[test]
    fn copy_private_file_from_cleans_partial_copy_and_preserves_existing() {
        struct FailingReader {
            emitted: bool,
        }

        impl io::Read for FailingReader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if !self.emitted {
                    self.emitted = true;
                    let n = buf.len().min(64);
                    buf[..n].fill(b'x');
                    Ok(n)
                } else {
                    Err(io::Error::other("simulated mid-copy read failure"))
                }
            }
        }

        let dir = psiv_testkit::scratch_dir("fs-ops-partial-copy");
        let partial = dir.join("partial.bin");
        let mut failing = FailingReader { emitted: false };
        let err = copy_private_file_from(&mut failing, &partial).unwrap_err();
        assert!(err.to_string().contains("simulated mid-copy"), "{err}");
        assert!(
            fs::symlink_metadata(&partial).is_err(),
            "partial copy must be removed on read error"
        );

        // Negative control: existing destination is not deleted when create_new fails.
        let existing = dir.join("existing.bin");
        fs::write(&existing, b"keep").unwrap();
        let mut payload: &[u8] = b"overwrite";
        let err = copy_private_file_from(&mut payload, &existing).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&existing).unwrap(), b"keep");

        // Positive control: full copy succeeds with strict 0o600 mode.
        let ok_dst = dir.join("ok.bin");
        let mut good: &[u8] = b"synthetic-bytes";
        let n = copy_private_file_from(&mut good, &ok_dst).unwrap();
        assert_eq!(n, 15);
        assert_eq!(fs::read(&ok_dst).unwrap(), b"synthetic-bytes");
        assert_eq!(
            fs::symlink_metadata(&ok_dst).unwrap().mode() & 0o7777,
            PRIVATE_FILE_MODE
        );
    }

    #[test]
    fn symlink_entry_repoints_loops_and_refuses_symlinked_parents() {
        let dir = psiv_testkit::scratch_dir("fs-ops-symlink-entry");
        let wt = dir.join("wt");
        let outside = dir.join("outside");
        let target = dir.join("target-pack");
        fs::create_dir_all(&wt).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(&target).unwrap();

        // Self-loop repointed cleanly when repoint = true.
        symlink("runtime-pack", wt.join("runtime-pack")).unwrap();
        assert!(symlink_entry(&wt, Path::new("runtime-pack"), &target, true).unwrap());
        assert_eq!(fs::read_link(wt.join("runtime-pack")).unwrap(), target);

        // Two-hop cycle repointed cleanly when repoint = true.
        fs::remove_file(wt.join("runtime-pack")).unwrap();
        symlink("loop-b", wt.join("runtime-pack")).unwrap();
        symlink("runtime-pack", wt.join("loop-b")).unwrap();
        assert!(symlink_entry(&wt, Path::new("runtime-pack"), &target, true).unwrap());
        assert_eq!(fs::read_link(wt.join("runtime-pack")).unwrap(), target);
        assert!(is_symlink(&wt.join("loop-b")));

        // Self-loop preserved when repoint = false.
        symlink("reference", wt.join("reference")).unwrap();
        assert!(!symlink_entry(&wt, Path::new("reference"), &target, false).unwrap());
        assert_eq!(
            fs::read_link(wt.join("reference")).unwrap(),
            PathBuf::from("reference")
        );

        // Symlinked intermediate directory under worktree is refused without writing outside.
        fs::create_dir_all(wt.join("oracle/fixtures")).unwrap();
        symlink(&outside, wt.join("oracle/fixtures/battle_animation_art")).unwrap();
        let err = symlink_entry(
            &wt,
            Path::new("oracle/fixtures/battle_animation_art/frame.png"),
            &target,
            false,
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(fs::symlink_metadata(outside.join("frame.png")).is_err());

        // Parent traversal in relative path is refused.
        let err = symlink_entry(&wt, Path::new("../escape"), &target, false).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }
}
