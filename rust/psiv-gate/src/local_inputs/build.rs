//! Git identity queries, snapshot checkout, dirty-tree checks, and heavy-locked
//! build invocation for `local_inputs`.

use std::collections::BTreeMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use super::{BuildOptions, Entry, Error, HEAVY_LOCK_ENV, ROM_NAME, fs_ops};
use crate::locations::LockPaths;
use crate::reservation::{ObtainError, Reservation};
use crate::supervise;

pub(super) fn git(
    cwd: &Path,
    args: &[impl AsRef<OsStr>],
    index_file: Option<&Path>,
) -> Result<String, Error> {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(cwd);
    if let Some(index) = index_file {
        cmd.env("GIT_INDEX_FILE", index);
    }
    let failed = |message: &str| {
        let args = args
            .iter()
            .map(|arg| arg.as_ref().to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        Error::Refused(format!("git {args} failed in {}: {message}", cwd.display()))
    };
    let output = supervise::output(&mut cmd).map_err(|err| failed(&err.to_string()))?;
    if !output.status.success() {
        return Err(failed(String::from_utf8_lossy(&output.stderr).trim()));
    }
    // Preserve leading spaces in porcelain status reports.
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end_matches('\n')
        .to_owned())
}

fn exit_status_code(status: ExitStatus) -> i32 {
    status
        .code()
        .unwrap_or_else(|| status.signal().map_or(1, |sig| -sig))
}

/// The main checkout whose `.git` directory `worktree` shares.
pub fn main_checkout(worktree: &Path) -> Result<PathBuf, Error> {
    let common = git(
        worktree,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        None,
    )?;
    Path::new(&common)
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            Error::Refused(format!(
                "git common dir {common} in {} has no parent",
                worktree.display()
            ))
        })
}

fn expand_command_arg(part: &str, rom: &Path, output: &Path) -> OsString {
    if part == "{rom}" {
        return rom.as_os_str().to_os_string();
    }
    if part == "{output}" {
        return output.as_os_str().to_os_string();
    }
    let rom_s = rom.to_string_lossy();
    let out_s = output.to_string_lossy();
    OsString::from(part.replace("{rom}", &rom_s).replace("{output}", &out_s))
}

fn apply_extra_env(cmd: &mut Command, extra: &[(OsString, Option<OsString>)]) {
    for (k, v) in extra {
        match v {
            Some(val) => {
                cmd.env(k, val);
            }
            None => {
                cmd.env_remove(k);
            }
        }
    }
}

/// Build `entry` into `output` from the snapshot `source`, under a trusted
/// in-process heavy-lock reservation resolved for `worktree`, with Cargo's
/// target directory inside `source`.
pub fn build_with_lock(
    entry: &Entry,
    worktree: &Path,
    source: &Path,
    output: &Path,
) -> Result<(), Error> {
    build_with_lock_options(entry, worktree, source, output, &BuildOptions::default())
}

/// Same as [`build_with_lock`], with explicit [`BuildOptions`].
pub fn build_with_lock_options(
    entry: &Entry,
    worktree: &Path,
    source: &Path,
    output: &Path,
    options: &BuildOptions,
) -> Result<(), Error> {
    let rom_in_source = source.join(ROM_NAME);
    let expanded: Vec<OsString> = entry
        .command
        .iter()
        .map(|part| expand_command_arg(part, &rom_in_source, output))
        .collect();
    if expanded.is_empty() {
        return Err(Error::BuildFailed(format!(
            "{}: empty build command",
            entry.name
        )));
    }

    let initial_lock_override = match &options.heavy_lock_env {
        Some(explicit) => explicit.clone().filter(|v| !v.is_empty()),
        None => env::var_os(HEAVY_LOCK_ENV).filter(|v| !v.is_empty()),
    };
    let lock_override = match initial_lock_override {
        Some(raw) => Some(fs_ops::abspath(
            Path::new(&raw),
            options.caller_cwd.as_deref(),
        )?),
        None => None,
    };
    let lock_path = LockPaths::detect(
        worktree,
        lock_override.as_deref().map(Path::as_os_str),
        supervise::run_cancellable,
    )?
    .heavy;

    let reservation =
        Reservation::obtain_for_local_build(&lock_path, entry.lock_class, &options.extra_env)
            .map_err(|err| match err {
                ObtainError::Refused(msg) => Error::Refused(msg),
                ObtainError::Cancelled => Error::BuildFailed("cancelled".to_owned()),
            })?;

    let cargo_target = source.join(&options.cargo_target);
    let mut run = Command::new(&expanded[0]);
    run.args(&expanded[1..]).current_dir(source);
    apply_extra_env(&mut run, &options.extra_env);
    run.env(HEAVY_LOCK_ENV, reservation.path());
    reservation.apply_env(&mut run);
    run.env("CARGO_TARGET_DIR", cargo_target);

    let status = supervise::status(&mut run)?;
    drop(reservation);
    if !status.success() {
        return Err(Error::BuildExited {
            code: exit_status_code(status),
        });
    }
    Ok(())
}

/// The Git tree ids `entry`'s snapshot holds: each `copy` at `HEAD`, verified
/// to contain the exact keyed object ids in `trees`.
pub fn snapshot_trees(
    entry: &Entry,
    worktree: &Path,
    trees: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, Error> {
    let mut ids = BTreeMap::new();
    for &copy in entry.copies {
        let spec = format!("HEAD:{copy}");
        let id = git(worktree, &["rev-parse", &spec], None)?;
        ids.insert(copy.to_owned(), id);
    }
    for (path, tree_id) in trees {
        let copy = entry
            .copies
            .iter()
            .copied()
            .find(|&c| path == c || path.strip_prefix(c).is_some_and(|r| r.starts_with('/')));
        let Some(copy) = copy else {
            return Err(Error::BuildFailed(format!(
                "{}: {path} is keyed but no copy holds it",
                entry.name
            )));
        };
        let inner = path
            .strip_prefix(copy)
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or("");
        let held = if inner.is_empty() {
            ids[copy].clone()
        } else {
            let spec = format!("{}:{inner}", ids[copy]);
            git(worktree, &["rev-parse", &spec], None)?
        };
        if held != *tree_id {
            return Err(Error::BuildFailed(format!(
                "{}: its inputs changed while they were copied, so nothing was cached; run this again",
                entry.name
            )));
        }
    }
    Ok(ids)
}

const SNAPSHOT_INDEX_NAME: &str = ".psiv-snapshot.index";

struct IndexCleanup(PathBuf);

impl Drop for IndexCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        let mut lock_name = self.0.as_os_str().to_os_string();
        lock_name.push(".lock");
        let _ = fs::remove_file(PathBuf::from(lock_name));
    }
}

struct SourceCleanup {
    path: PathBuf,
    armed: bool,
}

impl SourceCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for SourceCleanup {
    fn drop(&mut self) {
        if self.armed {
            let _ = crate::cleanup::remove_tree(&self.path);
        }
    }
}

/// Check out the Git trees in `trees` by id into `source` using a temporary
/// Git index, and copy `rom` into `source/Phantasy Star IV (USA).md` with
/// owner-only permissions (`0o600`).
///
/// Creates `source` with owner-only permissions (`0o700`) before checking out
/// trees or creating the temporary index so staging files are never exposed
/// even under permissive umasks (`000` or `022`). Removes any partial checkout
/// or ROM copy on failure.
///
/// Git runs with the caller's normal trust boundary unchanged (no
/// `safe.directory` override or config suppression); only `GIT_INDEX_FILE` is
/// set for the temporary index, matching `tools/local_inputs.py`.
pub fn snapshot(
    worktree: &Path,
    trees: &BTreeMap<String, String>,
    rom: &Path,
    source: &Path,
) -> Result<(), Error> {
    if source.file_name().is_none() {
        return Err(Error::Io(io::Error::other(format!(
            "invalid snapshot path {}",
            source.display()
        ))));
    }

    for (tree, tree_id) in trees {
        if tree.is_empty()
            || tree.starts_with('/')
            || tree.contains('\\')
            || tree == SNAPSHOT_INDEX_NAME
            || tree
                .split('/')
                .any(|seg| seg.is_empty() || seg == "." || seg == "..")
        {
            return Err(Error::BuildFailed(format!(
                "invalid snapshot tree prefix {tree:?}"
            )));
        }
        if tree_id.is_empty() || tree_id.starts_with('-') {
            return Err(Error::BuildFailed(format!(
                "invalid snapshot tree id {tree_id:?}"
            )));
        }
    }

    let mut source_cleanup = if fs_ops::lexists(source) {
        fs_ops::enforce_private_dir_mode(source)?;
        None
    } else {
        if let Some(parent) = source.parent()
            && !parent.as_os_str().is_empty()
            && !fs_ops::lexists(parent)
        {
            fs_ops::ensure_private_dir(parent)?;
        }
        fs_ops::create_private_dir(source)?;
        Some(SourceCleanup::new(source.to_path_buf()))
    };

    let index = source.join(SNAPSHOT_INDEX_NAME);
    let _index_guard = IndexCleanup(index.clone());

    for (tree, tree_id) in trees {
        let prefix = format!("--prefix={tree}/");
        git(worktree, &["read-tree", &prefix, tree_id], Some(&index))?;
    }
    let mut checkout_prefix = OsString::from("--prefix=");
    checkout_prefix.push(source.as_os_str());
    checkout_prefix.push("/");
    git(
        worktree,
        &[
            OsString::from("checkout-index"),
            OsString::from("--all"),
            checkout_prefix,
        ],
        Some(&index),
    )?;
    drop(_index_guard);

    fs_ops::restrict_tree_to_owner(source)?;

    let mut src_rom = File::open(rom)?;
    if !src_rom.metadata()?.is_file() {
        return Err(Error::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("ROM path {} is not a regular file", rom.display()),
        )));
    }
    let rom_dst = source.join(ROM_NAME);
    fs_ops::copy_private_file_from(&mut src_rom, &rom_dst)?;

    if let Some(guard) = source_cleanup.as_mut() {
        guard.disarm();
    }
    Ok(())
}

pub(super) fn refuse_dirty(worktree: &Path, trees: &[&str]) -> Result<(), Error> {
    let mut args: Vec<&str> = vec!["status", "--porcelain", "--untracked-files=all", "--"];
    args.extend_from_slice(trees);
    let status = git(worktree, &args, None)?;
    let dirty: Vec<&str> = status
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| line.get(3..).unwrap_or(line))
        .collect();
    if !dirty.is_empty() {
        let shown: Vec<&str> = dirty.iter().copied().take(5).collect();
        let suffix = if dirty.len() > 5 { ", ..." } else { "" };
        return Err(Error::Refused(format!(
            "uncommitted changes under the paths that key runtime-pack ({}{suffix}), so this \
             tree has no cache entry. Commit them, or build the pack in place: \
             docs/DEVELOPMENT.md, \"Prepare the local pack\"",
            shown.join(", ")
        )));
    }
    Ok(())
}
