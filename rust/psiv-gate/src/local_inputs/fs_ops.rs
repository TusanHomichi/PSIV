//! Filesystem, symlink, locking, and globbing primitives for `local_inputs`.

use super::{KEY_FILE, USED_FILE};
use std::collections::VecDeque;
use std::env;
use std::fs::{self, DirBuilder, File, FileTimes, OpenOptions, Permissions, TryLockError};
use std::io::{self, Read, Write};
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

/// Show elapsed time to whole seconds in status lines.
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
    let euid = nix::unistd::geteuid().as_raw();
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
    set_mode(&dir, PRIVATE_DIR_MODE)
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

/// Validate every existing directory between the root and a relative
/// directory or link. A link's own leaf may itself be a symlink.
fn verify_chain(root: &Path, components: &[&std::ffi::OsStr]) -> io::Result<()> {
    let euid = nix::unistd::geteuid().as_raw();
    let mut cur = root.to_path_buf();
    for seg in components {
        cur.push(seg);
        if !check_existing_owned_dir(&cur, euid)? {
            break;
        }
    }
    Ok(())
}

pub(crate) fn verify_existing_dir_chain(root: &Path, relative: &Path) -> io::Result<()> {
    verify_chain(root, &normal_components(relative)?)
}

pub(crate) fn verify_link_parent_dirs(worktree: &Path, relative: &Path) -> io::Result<()> {
    let mut dirs = normal_components(relative)?;
    dirs.pop();
    verify_chain(worktree, &dirs)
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
    expected: &str,
) -> io::Result<()> {
    let entry = open_owned_dir_nofollow(dir)?;
    let key_path = dir.join(KEY_FILE);
    let key_fd = open_private_file(&key_path, false)?;
    let mut contents = Vec::new();
    (&key_fd)
        .take(expected.len() as u64 + 1)
        .read_to_end(&mut contents)?;
    if contents != expected.as_bytes() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("cache identity mismatch at {}", key_path.display()),
        ));
    }
    let used_path = dir.join(USED_FILE);
    match fs::symlink_metadata(&used_path) {
        Ok(meta) => check_private_file(&used_path, &meta)?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    // Existing entries predate private permissions. An invalid identity
    // must not grant authority to change the directory or either receipt.
    freeze_payload(dir, entry_name, Payload::Published)?;
    set_mode(&key_fd, FROZEN_FILE_MODE)?;
    set_mode(&entry, PRIVATE_DIR_MODE)
}

#[derive(Clone, Copy)]
enum Payload {
    Staged,
    Published,
}

pub(super) fn freeze_new_payload(dir: &Path, name: &str) -> io::Result<()> {
    freeze_payload(dir, name, Payload::Staged)
}

/// A pack built by the Unix installer has one link to the immutable
/// version directory beside it. Validate the structure itself, without
/// resolving links outside the entry or depending on timestamp syntax.
/// Test and directory-based builders can also supply the payload directly.
fn freeze_payload(dir: &Path, name: &str, state: Payload) -> io::Result<()> {
    let output = dir.join(name);
    let meta = fs::symlink_metadata(&output)?;
    let payload = if meta.is_symlink() {
        check_owner_uid(&output, meta.uid(), nix::unistd::geteuid().as_raw())?;
        let target = fs::read_link(&output)?;
        // Compare the unmodified link bytes. Components alone normalize
        // repeated separators, trailing slashes and some dot segments.
        if target.file_name() != Some(target.as_os_str())
            || !target
                .as_os_str()
                .as_encoded_bytes()
                .starts_with(format!(".{name}.v").as_bytes())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid pack version link at {}", output.display()),
            ));
        }
        dir.join(target)
    } else {
        output.clone()
    };
    let root = open_owned_dir_nofollow(&payload)?;
    for item in fs::read_dir(dir)? {
        let item = item?;
        if matches!(state, Payload::Published)
            && (item.file_name() == KEY_FILE || item.file_name() == USED_FILE)
        {
            continue;
        }
        if item.path() != output && item.path() != payload {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unexpected cache entry member {}", item.path().display()),
            ));
        }
    }
    restrict_tree(&payload, Tree::Payload(state))?;
    set_mode(&root, OWNER_RX_MASK)
}

fn set_mode(file: &File, mode: u32) -> io::Result<()> {
    if (file.metadata()?.mode() & 0o7777) != mode {
        file.set_permissions(Permissions::from_mode(mode))?;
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
    copy_new(reader, dst, PRIVATE_FILE_MODE)
}

pub(crate) fn write_frozen_key(dst: &Path, mut bytes: &[u8]) -> io::Result<()> {
    copy_new(&mut bytes, dst, FROZEN_FILE_MODE)?;
    Ok(())
}

fn copy_new(reader: &mut impl Read, dst: &Path, mode: u32) -> io::Result<u64> {
    let clean = normalize_leaf_path(dst);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(&clean)?;
    let mut cleanup = FileCleanup::new(clean);
    let copied = io::copy(reader, &mut file)?;
    file.flush()?;
    set_mode(&file, mode)?;
    cleanup.disarm();
    Ok(copied)
}

/// True when `path` exists as any directory entry, including a dangling symlink
/// (matching Python's `os.path.lexists`).
pub(crate) fn lexists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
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

/// Restrict the snapshot to its owner. Git writes the snapshot inside
/// the private staging directory before we run the builder.
pub(crate) fn restrict_tree_to_owner(root: &Path) -> io::Result<()> {
    restrict_tree(root, Tree::Snapshot)
}

#[derive(Clone, Copy)]
enum Tree {
    Snapshot,
    Payload(Payload),
}

fn restrict_tree(root: &Path, tree: Tree) -> io::Result<()> {
    crate::supervise::check_stop()?;
    let mask = match tree {
        Tree::Snapshot => OWNER_RWX_MASK,
        Tree::Payload(_) => OWNER_RX_MASK,
    };
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_symlink() && matches!(tree, Tree::Snapshot) {
            // Tracked source links are allowed in the disposable Git
            // checkout. They never become part of the published pack.
            continue;
        }
        if meta.is_dir() {
            let dir = open_owned_dir_nofollow(&path)?;
            restrict_tree(&path, tree)?;
            set_mode(&dir, meta.mode() & mask)?;
        } else if matches!(tree, Tree::Payload(Payload::Published))
            && meta.is_file()
            && meta.nlink() > 1
            && matches!(meta.mode() & 0o7777, FROZEN_FILE_MODE | 0o444)
        {
            // A native replay can pin a published file by hard link. Leave
            // that inode untouched, including the read-only mode of older
            // packs. The next unpinned reuse can narrow it to owner-only.
            check_owner_uid(&path, meta.uid(), nix::unistd::geteuid().as_raw())?;
        } else {
            check_private_file(&path, &meta)?;
            let mode = meta.mode() & mask;
            if (meta.mode() & 0o7777) != mode {
                let file = open_private_file(&path, false)?;
                set_mode(&file, mode)?;
            }
        }
    }
    Ok(())
}

// A hard link can refer to an unrelated owner file even when the path,
// file type and UID are otherwise valid. Check before any chmod or write.
fn check_private_file(path: &Path, meta: &fs::Metadata) -> io::Result<()> {
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "expected a regular file with one link at {}",
                path.display()
            ),
        ));
    }
    check_owner_uid(path, meta.uid(), nix::unistd::geteuid().as_raw())
}

fn open_private_file(path: &Path, writable: bool) -> io::Result<File> {
    let path = normalize_leaf_path(path);
    // O_NONBLOCK prevents waiting on a FIFO before we can reject its type.
    let file = OpenOptions::new()
        .read(true)
        .write(writable)
        .create(writable)
        .truncate(false)
        .mode(PRIVATE_FILE_MODE)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&path)?;
    let meta = file.metadata()?;
    check_private_file(&path, &meta)?;
    if writable {
        set_mode(&file, PRIVATE_FILE_MODE)?;
    }
    Ok(file)
}

pub(crate) fn touch_file(path: &Path) -> io::Result<()> {
    let file = open_private_file(path, true)?;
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

/// Open `path` (`O_RDWR | O_CREAT | O_NOFOLLOW`, mode `0o600`) and acquire a
/// non-blocking exclusive `flock(2)`, reporting every `wait_report` while
/// blocked.
pub(crate) fn lock_file(
    path: &Path,
    label: &str,
    wait_report: Duration,
    say: &dyn Fn(&str),
) -> io::Result<FileLock> {
    if wait_report.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a positive cache wait reporting interval",
        ));
    }
    let file = open_private_file(path, true)?;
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
        thread::sleep(sleep_step);
    }
}

/// Non-blocking exclusive `flock(2)` on `path`; returns `None` when locked or
/// on OS error (matching `tools/local_inputs.py::_try_lock`).
pub(crate) fn try_lock_file(path: &Path) -> Option<FileLock> {
    let file = open_private_file(path, true).ok()?;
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
    let euid = nix::unistd::geteuid().as_raw();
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
mod tests;
