//! Install a pack atomically: build beside it, then swap it in.
//!
//! Version and staging names remain compatible with older builds. The
//! installer owns cleanup, concurrency and stale-version rules:
//!
//! 1. The pack is built into `.<name>.build-<pid>-<hex>` beside `<output>`.
//! 2. The finished directory is renamed to the version
//!    `.<name>.v<UTC stamp>-<pid>`, never written again.
//! 3. On Linux and macOS `<output>` becomes a symbolic link to it in one
//!    rename; a real directory there is exchanged with the new link in one
//!    `renameat2(RENAME_EXCHANGE)` (Linux) or `renamex_np(RENAME_SWAP)`
//!    (macOS) and kept as a version. The newest [`KEEP_VERSIONS`] are kept.
//!    On Windows, where an ordinary user cannot make a symbolic link,
//!    `<output>` stays a real directory, replaced by two renames, and no
//!    older version is kept.
//!
//! A failed or killed build never touches `<output>`. The next build removes
//! a `.build-` or `.link-` entry whose process is gone, and pruning never
//! removes the version `<output>` names, nor one a live process made and has
//! yet to install, nor one another install in this process has yet to
//! install ([`PENDING`]).

use std::hash::{BuildHasher as _, Hasher as _};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::PackError;

/// Versions kept after a swap: the current one and the two before it.
pub const KEEP_VERSIONS: usize = 3;

/// The versions installs in this process have made and not yet installed,
/// by [`pending_key`]. Their names carry this process's id, so liveness
/// cannot tell them from finished ones; pruning reads this instead.
static PENDING: Mutex<Vec<PendingKey>> = Mutex::new(Vec::new());

/// A version's identity whichever spelling reached it: its existing parent
/// directory's identity and its own name.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingKey {
    parent: DirId,
    name: std::ffi::OsString,
}

/// A directory's identity: device and inode on unix; on Windows the path
/// the system resolves it to (links, `..`, short names and case resolved).
/// A spelling only when neither can be read.
#[derive(Clone, Debug, PartialEq, Eq)]
enum DirId {
    #[cfg(unix)]
    Inode(u64, u64),
    Path(PathBuf),
}

fn dir_id(dir: &Path) -> DirId {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if let Ok(meta) = std::fs::metadata(dir) {
            return DirId::Inode(meta.dev(), meta.ino());
        }
    }
    DirId::Path(
        std::fs::canonicalize(dir)
            .or_else(|_| std::path::absolute(dir))
            .unwrap_or_else(|_| dir.to_owned()),
    )
}

fn pending_key(version: &Path) -> PendingKey {
    PendingKey {
        parent: dir_id(version.parent().unwrap_or(Path::new("."))),
        name: version.file_name().unwrap_or_default().to_owned(),
    }
}

/// A version in [`PENDING`] until dropped, after its install committed or
/// failed.
struct Pending(PendingKey);

impl Pending {
    fn register(version: &Path) -> Self {
        let key = pending_key(version);
        PENDING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(key.clone());
        Pending(key)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = pending.iter().position(|key| key == &self.0) {
            pending.swap_remove(at);
        }
    }
}

fn pending(version: &Path) -> bool {
    let key = pending_key(version);
    PENDING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key)
}

/// Whether `<output>` is a symbolic link to its version, or (Windows) the
/// real directory.
pub const LINKS: bool = cfg!(unix);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Build,
    Version,
    Link,
}

/// What `entry` is to `output`'s install, and the process id in its name.
fn classify(output_name: &str, entry: &str) -> Option<(Kind, u32)> {
    let rest = entry.strip_prefix('.')?.strip_prefix(output_name)?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let hexits =
        |s: &str| !s.is_empty() && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    for (prefix, kind) in [(".build-", Kind::Build), (".link-", Kind::Link)] {
        if let Some(tail) = rest.strip_prefix(prefix) {
            let (pid, token) = tail.split_once('-')?;
            return (digits(pid) && hexits(token)).then(|| Some((kind, pid.parse().ok()?)))?;
        }
    }
    let tail = rest.strip_prefix(".v")?;
    let (stamp, pid) = tail.split_once("Z-")?;
    let (date, time) = stamp.split_once('T')?;
    (date.len() == 8 && digits(date) && time.len() == 12 && digits(time) && digits(pid))
        .then(|| Some((Kind::Version, pid.parse().ok()?)))?
}

fn io_error(what: &str, path: &Path, error: io::Error) -> PackError {
    PackError(format!("cannot {what} {}: {error}", path.display()))
}

fn name_of(output: &Path) -> Result<String, PackError> {
    output
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .ok_or_else(|| PackError(format!("{} has no usable file name", output.display())))
}

fn entries(parent: &Path) -> Result<Vec<PathBuf>, PackError> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(parent).map_err(|e| io_error("list", parent, e))? {
        found.push(entry.map_err(|e| io_error("list", parent, e))?.path());
    }
    found.sort();
    Ok(found)
}

fn is_symlink(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
}

fn lexists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

fn remove(path: &Path) -> Result<(), PackError> {
    let result = if is_symlink(path) || !path.is_dir() {
        remove_link_or_file(path)
    } else {
        std::fs::remove_dir_all(path)
    };
    result.map_err(|e| io_error("remove", path, e))
}

fn remove_link_or_file(path: &Path) -> io::Result<()> {
    // A directory link on Windows is removed as a directory.
    std::fs::remove_file(path).or_else(|e| {
        if cfg!(windows) && is_symlink(path) {
            std::fs::remove_dir(path)
        } else {
            Err(e)
        }
    })
}

/// A UTC stamp as `%Y%m%dT%H%M%S%fZ` writes it.
fn stamp_of(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = since.as_secs() as i64;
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
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}{:06}Z",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60,
        since.subsec_micros()
    )
}

/// The last microsecond [`stamp`] gave in this process.
static LAST_STAMP: AtomicU64 = AtomicU64::new(0);

/// Now as [`stamp_of`] writes it, strictly later than every earlier stamp
/// this process took: two in one microsecond would name one directory twice
/// (a replaced directory's kept name and the new version's, or two installs').
fn stamp() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros();
    let now = u64::try_from(now).unwrap_or(u64::MAX);
    let mut last = LAST_STAMP.load(Ordering::Relaxed);
    let micros = loop {
        let next = now.max(last.saturating_add(1));
        match LAST_STAMP.compare_exchange_weak(last, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break next,
            Err(seen) => last = seen,
        }
    };
    stamp_of(UNIX_EPOCH + Duration::from_micros(micros))
}

/// Eight hex digits, unique enough to keep two builds in one process apart.
fn token() -> String {
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    format!("{}-{:08x}", std::process::id(), hasher.finish() as u32)
}

/// True while process `pid` exists, whoever owns it. No process is 0: on
/// unix `kill(0, 0)` would ask about the caller's process group instead.
pub fn alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    alive_os(pid)
}

#[cfg(unix)]
#[expect(unsafe_code, reason = "Unix kill(pid, 0) liveness probe")]
fn alive_os(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: kill with signal 0 only checks that the process exists.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    // EPERM: another user's process.
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Win32 OpenProcess/GetExitCodeProcess liveness probe"
)]
fn alive_os(pid: u32) -> bool {
    use std::ffi::c_void;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    const ERROR_ACCESS_DENIED: i32 = 5;
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetExitCodeProcess(process: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    // SAFETY: plain Win32 calls on a handle this function owns and closes.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // Refused means it exists; any other error means it is gone.
            return io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED);
        }
        let mut code = 0u32;
        let running = GetExitCodeProcess(handle, &mut code) == 0 || code == STILL_ACTIVE;
        CloseHandle(handle);
        running
    }
}

/// Remove what a build of `output` killed part-way left beside it; returns
/// the names. A real directory under a `.link-` name is the old pack between
/// the exchange and its rename: it becomes a version stamped by its mtime.
pub fn remove_abandoned(output: &Path) -> Result<Vec<String>, PackError> {
    let name = name_of(output)?;
    let parent = output.parent().unwrap_or(Path::new("."));
    let mut removed = Vec::new();
    for entry in entries(parent)? {
        let Some(entry_name) = entry
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
        else {
            continue;
        };
        let Some((kind, pid)) = classify(&name, &entry_name) else {
            continue;
        };
        if kind == Kind::Version || alive(pid) {
            continue;
        }
        if kind == Kind::Link && entry.is_dir() && !is_symlink(&entry) {
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .map_err(|e| io_error("read", &entry, e))?;
            let kept = parent.join(format!(".{name}.v{}-{pid}", stamp_of(mtime)));
            std::fs::rename(&entry, &kept).map_err(|e| io_error("rename", &entry, e))?;
        } else {
            remove(&entry)?;
        }
        removed.push(entry_name);
    }
    Ok(removed)
}

/// `output`'s installed versions beside it, oldest first.
pub fn versions(output: &Path) -> Result<Vec<PathBuf>, PackError> {
    let name = name_of(output)?;
    let parent = output.parent().unwrap_or(Path::new("."));
    Ok(entries(parent)?
        .into_iter()
        .filter(|entry| {
            entry
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| classify(&name, n))
                .is_some_and(|(kind, _)| kind == Kind::Version)
        })
        .collect())
}

/// Remove all but the newest `keep` versions of `output`, never the one
/// `output` names, nor one another live process made, nor one an install in
/// this process has yet to install; returns their names.
pub fn prune(output: &Path, keep: usize) -> Result<Vec<String>, PackError> {
    prune_with(output, keep, alive)
}

/// [`prune`] with the liveness check given, so a test can stand in for a
/// concurrent build.
fn prune_with(
    output: &Path,
    keep: usize,
    alive: impl Fn(u32) -> bool,
) -> Result<Vec<String>, PackError> {
    let name = name_of(output)?;
    let installed = versions(output)?;
    let mut removed = Vec::new();
    for path in &installed[..installed.len().saturating_sub(keep)] {
        let entry_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        let pid = classify(&name, &entry_name).map_or(0, |(_, pid)| pid);
        let building = if pid == std::process::id() {
            pending(path)
        } else {
            alive(pid)
        };
        if building {
            continue; // a build's version, perhaps not yet installed
        }
        // Read after the check: only a version's own build installs it, and
        // it is pending until that install commits, so once it is not,
        // `output` already names it if it ever will. A snapshot from before the loop could be stale by now.
        let current = std::fs::canonicalize(output).ok();
        if std::fs::canonicalize(path).ok() == current {
            continue;
        }
        std::fs::remove_dir_all(path).map_err(|e| io_error("remove", path, e))?;
        removed.push(entry_name);
    }
    Ok(removed)
}

/// Removes the directory it holds unless disarmed: the staging directory
/// until it becomes the version, then the version until `output` names it.
struct Staging<'a>(Option<&'a Path>);

impl Drop for Staging<'_> {
    fn drop(&mut self) {
        if let Some(path) = self.0
            && path.exists()
        {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

/// What an install returns: the build's value, and what went wrong in the
/// cleanup after `output` already named the new pack (keeping or removing
/// the old one, pruning). Those are warnings, not failures: the pack is
/// installed, and the next build removes or keeps what was left.
#[derive(Debug)]
pub struct Installed<T> {
    pub value: T,
    pub warnings: Vec<String>,
}

/// Run `build(staging)` into a new sibling directory of `output`, then make
/// `output` name it in one atomic step. An error means `output` is
/// untouched: on any failure before that step, a panic included, the
/// staging directory is removed. After it, nothing is an error
/// ([`Installed::warnings`]).
pub fn install_atomically<T>(
    output: &Path,
    build: impl FnOnce(&Path) -> Result<T, PackError>,
) -> Result<Installed<T>, PackError> {
    install_with(output, build, || {})
}

/// [`install_atomically`], calling `before_commit` between making the
/// version and installing it, so a test can run other installs there.
fn install_with<T>(
    output: &Path,
    build: impl FnOnce(&Path) -> Result<T, PackError>,
    before_commit: impl FnOnce(),
) -> Result<Installed<T>, PackError> {
    let output = std::path::absolute(output).map_err(|e| io_error("resolve", output, e))?;
    let name = name_of(&output)?;
    let parent = output
        .parent()
        .expect("an absolute path with a file name has a parent");
    std::fs::create_dir_all(parent).map_err(|e| io_error("create", parent, e))?;
    if output.exists() && !output.is_dir() {
        return Err(PackError(format!(
            "{} exists and is not a directory",
            output.display()
        )));
    }
    remove_abandoned(&output)?;
    // Taken first, so a real directory replaced below sorts before the new
    // version (`versions` orders by name).
    let before = stamp();
    let token = token();
    let pid = std::process::id();
    let staging = parent.join(format!(".{name}.build-{token}"));
    std::fs::create_dir(&staging).map_err(|e| io_error("create", &staging, e))?;
    let mut guard = Staging(Some(&staging));
    let result = build(&staging)?;
    let version = parent.join(format!(".{name}.v{}-{pid}", stamp()));
    // Registered before the version exists, so no prune sees it unprotected.
    let pending = Pending::register(&version);
    // Declared after `pending`, so on a failure or a panic before the
    // commit the finished version is removed while still pending.
    let mut uncommitted = Staging(None);
    std::fs::rename(&staging, &version).map_err(|e| io_error("rename", &staging, e))?;
    guard.0 = None;
    uncommitted.0 = Some(&version);
    before_commit();
    let link = parent.join(format!(".{name}.link-{token}"));
    // The commit point is inside each: an error is returned only before it.
    let mut warnings = if LINKS {
        link_to(
            &output,
            &version,
            &link,
            &parent.join(format!(".{name}.v{before}-{pid}")),
        )?
    } else {
        replace_directory(&output, &version, &link)?
    };
    // Committed: `output` names the version, which protects it from here.
    uncommitted.0 = None;
    drop(pending);
    if let Err(error) = prune(&output, if LINKS { KEEP_VERSIONS } else { 0 }) {
        warnings.push(format!(
            "installed, but pruning old versions failed: {error}"
        ));
    }
    Ok(Installed {
        value: result,
        warnings,
    })
}

/// Make `output` a link to `version` through the new link `link`; a real
/// directory at `output` is kept as the version `kept`. Committed once the
/// exchange or the rename succeeds; keeping the old directory after that
/// can only warn (it stays under the `.link-` name, which the next build
/// turns into a version).
#[cfg(unix)]
fn link_to(
    output: &Path,
    version: &Path,
    link: &Path,
    kept: &Path,
) -> Result<Vec<String>, PackError> {
    let target = version.file_name().expect("a version has a name");
    std::os::unix::fs::symlink(target, link).map_err(|e| io_error("link", link, e))?;
    let committed = if output.is_dir() && !is_symlink(output) {
        exchange(link, output).map(|()| true)
    } else {
        std::fs::rename(link, output)
            .map(|()| false)
            .map_err(|e| io_error("replace", output, e))
    };
    match committed {
        Err(error) => {
            if is_symlink(link) {
                let _ = std::fs::remove_file(link);
            }
            Err(error)
        }
        // `link` is the old real directory now.
        Ok(true) => Ok(match std::fs::rename(link, kept) {
            Ok(()) => Vec::new(),
            Err(e) => vec![format!(
                "installed, but the old pack stays at {}: {e}",
                link.display()
            )],
        }),
        Ok(false) => Ok(Vec::new()),
    }
}

#[cfg(not(unix))]
fn link_to(_: &Path, _: &Path, _: &Path, _: &Path) -> Result<Vec<String>, PackError> {
    unreachable!("LINKS is false off unix")
}

#[cfg(target_os = "linux")]
#[expect(
    unsafe_code,
    reason = "Linux renameat2(RENAME_EXCHANGE) atomic directory swap"
)]
fn exchange(first: &Path, second: &Path) -> Result<(), PackError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;
    let a = CString::new(first.as_os_str().as_bytes()).expect("a path without NUL");
    let b = CString::new(second.as_os_str().as_bytes()).expect("a path without NUL");
    // SAFETY: two NUL-terminated paths that outlive the call.
    let status = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if status != 0 {
        return Err(PackError(format!(
            "cannot exchange {} and {}: {}",
            first.display(),
            second.display(),
            io::Error::last_os_error()
        )));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[expect(
    unsafe_code,
    reason = "macOS renamex_np(RENAME_SWAP) atomic directory swap"
)]
fn exchange(first: &Path, second: &Path) -> Result<(), PackError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;
    let a = CString::new(first.as_os_str().as_bytes()).expect("a path without NUL");
    let b = CString::new(second.as_os_str().as_bytes()).expect("a path without NUL");
    // SAFETY: two NUL-terminated paths that outlive the call.
    if unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(PackError(format!(
            "cannot exchange {} and {}: {}",
            first.display(),
            second.display(),
            io::Error::last_os_error()
        )));
    }
    Ok(())
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn exchange(_: &Path, second: &Path) -> Result<(), PackError> {
    Err(PackError(format!(
        "this system has no atomic exchange; cannot swap a real directory at {}",
        second.display()
    )))
}

/// Rename `version` to `output`, moving a directory already there to `old`
/// first and removing it after.
fn replace_directory(output: &Path, version: &Path, old: &Path) -> Result<Vec<String>, PackError> {
    if lexists(output) {
        std::fs::rename(output, old).map_err(|e| io_error("rename", output, e))?;
    }
    if let Err(error) = std::fs::rename(version, output) {
        if lexists(old) {
            let _ = std::fs::rename(old, output);
        }
        return Err(io_error("rename", version, error));
    }
    // Committed: removing the old directory can only warn.
    if lexists(old)
        && let Err(error) = remove(old)
    {
        return Ok(vec![format!("installed, but {error}")]);
    }
    Ok(Vec::new())
}

#[cfg(test)]
#[path = "install_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "install_contract_tests.rs"]
mod contract_tests;
