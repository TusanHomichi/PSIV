//! Verify the two grants that arrived across exec. Admission, queueing and
//! nested reservation policy remain in the launcher. Matching a marker or
//! seeing a lock on some other file cannot stand in for either grant.

use psiv_gate::procfs::{PROC_ROOT, ancestors};
use std::ffi::OsString;
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs, io};

#[derive(PartialEq, Eq)]
struct Inode(u64, u64);

impl Inode {
    fn at(path: impl AsRef<Path>) -> io::Result<Self> {
        let stat = fs::metadata(path)?;
        if !stat.is_file() {
            return Err(io::Error::other("expected a regular lock file"));
        }
        Ok(Self(stat.dev(), stat.ino()))
    }

    fn exclusive(&self, pid: u32, fd: RawFd) -> bool {
        let proc = Path::new(PROC_ROOT).join(pid.to_string());
        if Self::at(proc.join("fd").join(fd.to_string())).as_ref().ok() != Some(self) {
            return false;
        }
        let info = proc.join("fdinfo").join(fd.to_string());
        fs::read_to_string(info).is_ok_and(|text| {
            text.lines().any(|line| {
                let mut fields = line.split_whitespace();
                fields.next() == Some("lock:")
                    && fields.skip(1).take(3).eq(["FLOCK", "ADVISORY", "WRITE"])
            })
        })
    }

    fn held_by_ancestor(&self, pid: u32) -> bool {
        ancestors(pid, Path::new(PROC_ROOT)).any(|parent| {
            let Ok(entries) = fs::read_dir(format!("/proc/{parent}/fd")) else {
                return false;
            };
            entries.flatten().any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .parse::<RawFd>()
                    .is_ok_and(|fd| self.exclusive(parent, fd))
            })
        })
    }
}

// As in heavy_lock.main_checkout, linked worktrees share the common Git
// directory's parent. An exported tree has only its local build directory.
fn git_path(arg: &str) -> Option<PathBuf> {
    let output = Command::new("git")
        .args(["rev-parse", "--path-format=absolute", arg])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = output.stdout.strip_suffix(b"\n")?;
    (!path.is_empty()).then(|| PathBuf::from(OsString::from_vec(path.to_vec())))
}

pub(super) fn check(locks: &[RawFd], class: &str) -> io::Result<()> {
    let build = git_path("--git-common-dir")
        .filter(|p| p.file_name().is_some_and(|s| s == ".git"))
        .and_then(|p| p.parent().map(Path::to_owned))
        .or_else(|| git_path("--show-toplevel"))
        .unwrap_or(env::current_dir()?)
        .join("build");
    let heavy_path = env::var_os("PSIV_HEAVY_LOCK")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| build.join("continuation-heavy.lock"));
    let held = env::var_os("PSIV_HEAVY_LOCK_HELD").map(PathBuf::from);
    if class != "exclusive"
        || env::var_os("PSIV_HEAVY_LOCK_CLASS")
            .is_some_and(|name| !name.is_empty() && name != "exclusive")
        || held.as_deref() != Some(heavy_path.canonicalize()?.as_path())
    {
        return Err(io::Error::other("missing exclusive gate admission"));
    }
    let gate = Inode::at(build.join("gate/.lock"))?;
    let heavy = Inode::at(heavy_path)?;
    let pid = std::process::id();
    // The launcher grants a nested run no descriptor for its parent's
    // heavy lock. Verify that grant on the actual ancestor's open files.
    if gate != heavy
        && locks.iter().all(|fd| *fd >= 3)
        && match locks {
            [first, second] => gate.exclusive(pid, *first) && heavy.exclusive(pid, *second),
            [only] => gate.exclusive(pid, *only) && heavy.held_by_ancestor(pid),
            _ => false,
        }
    {
        return Ok(());
    }
    Err(io::Error::other(
        "expected an exclusive lock on both gate and heavy files from tools/gate.py",
    ))
}
