//! Move the gate's kept worktree to the commit a gate is about to run on.
//!
//! ```text
//! psiv-gate worktree DIR COMMIT [--cap-gib N]
//! ```
//!
//! Run it anywhere in the repository. A gate in a fresh worktree builds the
//! Rust workspace cold every time, so the steward's gate job keeps one worktree
//! for gates instead and moves it from commit to commit, keeping `rust/target`
//! warm:
//!
//! * a `DIR` that does not exist is added as a detached worktree at `COMMIT`
//!   and marked as the gate's in its own Git directory ([`MARKER`]);
//! * a `DIR` this added before is checked out at `COMMIT` (`--force`) and
//!   cleaned of every untracked and ignored file except `rust/target`
//!   (`git clean -ffdxq -e /rust/target/`); one that cannot be moved (such as a
//!   stale `index.lock` left by a killed gate) is replaced and added again;
//! * the GDExtension libraries ([`LIBRARIES`]) are removed so a Godot run never
//!   loads another commit's binary before cargo builds;
//! * `rust/target` is removed whole once its on-disk allocation exceeds
//!   `--cap-gib` (default [`CAP_GIB`] GiB), or it contains any special
//!   file, link, or artifact newer than the checkout began.
//!
//! Exit 0 ready, 1 a Git or filesystem operation failed, 2 refused (`DIR` is
//! not the gate's worktree of this repository, or invalid CLI arguments).

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

/// Worktree prepared and ready for the gate.
pub const EXIT_OK: i32 = 0;

/// A Git command or filesystem operation failed.
pub const EXIT_FAILED: i32 = 1;

/// Refused: `DIR` is not the gate's worktree of this repository, or CLI usage error.
pub const EXIT_REFUSED: i32 = 2;

/// One gibibyte in bytes (`2^30`).
pub const GIB: u64 = 1 << 30;

/// The target directory the gate's cargo commands build into, relative to the worktree root.
pub const TARGET: &str = "rust/target";

/// The GDExtension libraries a Godot run loads from the worktree (`godot/psiv.gdextension`).
pub const LIBRARIES: [&str; 2] = [
    "rust/target/debug/libpsiv_godot.so",
    "rust/target/release/libpsiv_godot.so",
];

/// The file, in a worktree's own Git directory (`git rev-parse --absolute-git-dir`),
/// that marks it as the gate's: only a worktree this added is ever cleaned.
pub const MARKER: &str = "psiv-gate-worktree";

/// The most `rust/target` may take on disk, in GiB, before it is removed.
pub const CAP_GIB: u64 = 20;

/// Default on-disk cap for `rust/target` in bytes.
pub const DEFAULT_CAP_BYTES: u64 = CAP_GIB * GIB;

const MARKER_CONTENTS: &str = "the gate's kept worktree: psiv-gate worktree\n";

/// Errors returned while preparing the gate's kept worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeError {
    /// `DIR` is not a worktree this tool may move and clean (exit 2).
    Refused(String),
    /// A Git command or filesystem operation failed (exit 1).
    Failed(String),
}

impl WorktreeError {
    /// Process exit code corresponding to this error.
    #[must_use]
    pub const fn exit_code(&self) -> i32 {
        match self {
            Self::Refused(_) => EXIT_REFUSED,
            Self::Failed(_) => EXIT_FAILED,
        }
    }
}

impl fmt::Display for WorktreeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(msg) | Self::Failed(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for WorktreeError {}

fn trim_trailing_newline(bytes: &[u8]) -> &[u8] {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    bytes.strip_suffix(b"\r").unwrap_or(bytes)
}

fn format_args(args: &[OsString]) -> String {
    args.iter()
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

fn git_raw<I, S>(cwd: &Path, args: I) -> Result<Vec<u8>, WorktreeError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let owned: Vec<OsString> = args
        .into_iter()
        .map(|arg| arg.as_ref().to_os_string())
        .collect();
    let output = Command::new("git")
        .args(&owned)
        .current_dir(cwd)
        .output()
        .map_err(|err| {
            WorktreeError::Failed(format!(
                "git {} failed in {}: {err}",
                format_args(&owned),
                cwd.display()
            ))
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(WorktreeError::Failed(format!(
            "git {} failed in {}: {}",
            format_args(&owned),
            cwd.display(),
            stderr.trim()
        )));
    }
    Ok(output.stdout)
}

fn git_text<I, S>(cwd: &Path, args: I) -> Result<String, WorktreeError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let stdout = git_raw(cwd, args)?;
    Ok(String::from_utf8_lossy(&stdout).trim().to_owned())
}

fn git_path<I, S>(cwd: &Path, args: I) -> Result<PathBuf, WorktreeError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Ok(path_line(&git_raw(cwd, args)?))
}

fn path_line(raw: &[u8]) -> PathBuf {
    let path = trim_trailing_newline(raw);
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        PathBuf::from(OsStr::from_bytes(path))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(path).into_owned())
    }
}

/// The canonical `.git` directory shared by the checkout or worktree at `path`.
pub fn common_dir(path: &Path) -> Result<PathBuf, WorktreeError> {
    let raw = git_path(
        path,
        ["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    fs::canonicalize(&raw).map_err(|err| {
        WorktreeError::Failed(format!(
            "cannot resolve git common dir {}: {err}",
            raw.display()
        ))
    })
}

fn git_dir(worktree: &Path) -> Result<PathBuf, WorktreeError> {
    let raw = git_path(worktree, ["rev-parse", "--absolute-git-dir"])?;
    fs::canonicalize(&raw).map_err(|err| {
        WorktreeError::Failed(format!("cannot resolve git dir {}: {err}", raw.display()))
    })
}

fn allocated_bytes(meta: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        meta.blocks().saturating_mul(512)
    }
    #[cfg(not(unix))]
    {
        meta.len()
    }
}

/// Sum the on-disk allocation under `root` without following symlinks, calling
/// `entry_bytes` for each entry inside `root` (matching `os.walk` + `os.lstat`).
pub fn disk_bytes_with<F>(root: &Path, mut entry_bytes: F) -> io::Result<u64>
where
    F: FnMut(&Path, &fs::Metadata) -> io::Result<u64>,
{
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            root.display().to_string(),
        ));
    }
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)?;
            total = total.saturating_add(entry_bytes(&path, &meta)?);
            if meta.file_type().is_dir() {
                stack.push(path);
            }
        }
    }
    Ok(total)
}

/// What `root` takes on disk, as `du` counts it (512-byte blocks): links are
/// never followed.
pub fn disk_bytes(root: &Path) -> io::Result<u64> {
    disk_bytes_with(root, |_path, meta| Ok(allocated_bytes(meta)))
}

/// Whether `path` is the root of a linked worktree of `repo` that this tool
/// added and marked with [`MARKER`].
#[must_use]
pub fn is_gate_worktree(repo: &Path, path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_dir() {
        return false;
    }
    let Ok(toplevel) = git_path(path, ["rev-parse", "--show-toplevel"]) else {
        return false;
    };
    let (Ok(toplevel_canon), Ok(path_canon)) =
        (fs::canonicalize(&toplevel), fs::canonicalize(path))
    else {
        return false;
    };
    if toplevel_canon != path_canon {
        return false;
    }
    let (Ok(wt_git_dir), Ok(wt_common), Ok(repo_common)) =
        (git_dir(path), common_dir(path), common_dir(repo))
    else {
        return false;
    };
    // A copy of another checkout's .git file can identify its marked
    // administration directory. Git must point back to this checkout too.
    let pointer = path_canon.join(".git");
    let Ok(backlink) = fs::read(wt_git_dir.join("gitdir")) else {
        return false;
    };
    wt_common == repo_common
        && wt_git_dir.parent() == Some(repo_common.join("worktrees").as_path())
        && fs::symlink_metadata(&pointer).is_ok_and(|meta| meta.is_file())
        && fs::canonicalize(wt_git_dir.join(path_line(&backlink))).is_ok_and(|p| p == pointer)
        && fs::symlink_metadata(wt_git_dir.join(MARKER))
            .is_ok_and(|marker| marker.file_type().is_file())
}

/// Git for Windows interprets a canonical drive path as a network share
/// named `?`. Only translate the destination argument at the Git boundary.
/// Keep the canonical paths for filesystem operations and identity checks.
fn git_destination(path: &Path) -> Cow<'_, Path> {
    use std::path::{Component, Prefix};

    let mut parts = path.components();
    let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) = (parts.next(), parts.next())
    else {
        return Cow::Borrowed(path);
    };
    let mut root = match prefix.kind() {
        Prefix::VerbatimDisk(drive) => OsString::from(format!(r"{}:\", char::from(drive))),
        Prefix::VerbatimUNC(server, share) => {
            let mut unc = OsString::from(r"\\");
            unc.push(server);
            unc.push(r"\");
            unc.push(share);
            unc.push(r"\");
            unc
        }
        _ => return Cow::Borrowed(path),
    };
    root.push(parts.as_path());
    Cow::Owned(PathBuf::from(root))
}

fn add_worktree(repo: &Path, worktree: &Path, sha: &str) -> Result<(), WorktreeError> {
    // --force: a gate worktree whose directory was deleted is still registered,
    // and `worktree add` would refuse its path.
    git_raw(
        repo,
        [
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("--force"),
            OsStr::new("--detach"),
            OsStr::new("--"),
            git_destination(worktree).as_os_str(),
            OsStr::new(sha),
        ],
    )?;
    let wt_git_dir = git_dir(worktree)?;
    let marker = wt_git_dir.join(MARKER);
    fs::write(&marker, MARKER_CONTENTS).map_err(|err| {
        WorktreeError::Failed(format!("cannot write marker {}: {err}", marker.display()))
    })
}

/// Check every directory before inspecting or removing cache files. The
/// worktree lock covers both this check and the cleanup. A library may
/// itself be a symlink because unlinking it never touches its target.
fn validate_cache_paths(worktree: &Path) -> Result<(), WorktreeError> {
    for library in LIBRARIES {
        let mut path = worktree.to_path_buf();
        let profile = Path::new(library).parent().expect("library has a profile");
        for component in profile {
            path.push(component);
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => {
                    return Err(WorktreeError::Refused(format!(
                        "expected a real cache directory at {}",
                        path.display()
                    )));
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => break,
                Err(err) => {
                    return Err(WorktreeError::Failed(format!(
                        "cannot inspect {}: {err}",
                        path.display()
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Make `worktree` the gate's clean worktree of `repo` at `commit`; return
/// human-readable status lines describing what was done.
pub fn prepare(
    repo: &Path,
    worktree: &Path,
    commit: &str,
    cap_bytes: u64,
) -> Result<Vec<String>, WorktreeError> {
    prepare_with_measure(repo, worktree, commit, cap_bytes, |_, meta| {
        Ok(allocated_bytes(meta))
    })
}

/// Like [`prepare`], routing `rust/target` per-entry disk usage through
/// `measure` so tests can exercise the cap deterministically.
pub fn prepare_with_measure<F>(
    repo: &Path,
    worktree: &Path,
    commit: &str,
    cap_bytes: u64,
    mut measure: F,
) -> Result<Vec<String>, WorktreeError>
where
    F: FnMut(&Path, &fs::Metadata) -> io::Result<u64>,
{
    // Files checked out below must be newer than the preceding build.
    let started = SystemTime::now();
    let mut done = Vec::new();
    let sha = git_text(
        repo,
        [
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{commit}^{{commit}}"),
        ],
    )?;
    let short = &sha[..sha.len().min(12)];

    match fs::symlink_metadata(worktree) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            add_worktree(repo, worktree, &sha)?;
            done.push(format!("added {} at {short}", worktree.display()));
        }
        Err(err) => {
            return Err(WorktreeError::Failed(format!(
                "cannot inspect {}: {err}",
                worktree.display()
            )));
        }
        Ok(_) => {
            if !is_gate_worktree(repo, worktree) {
                return Err(WorktreeError::Refused(format!(
                    "{} is not the gate's worktree of {} \
                     (psiv-gate worktree adds it); it is left as it is",
                    worktree.display(),
                    repo.display()
                )));
            }
            let move_result = git_text(
                worktree,
                ["checkout", "--quiet", "--detach", "--force", &sha],
            )
            .and_then(|_| git_text(worktree, ["clean", "-ffdxq", "-e", &format!("/{TARGET}/")]));
            match move_result {
                Ok(_) => {
                    done.push(format!(
                        "moved {} to {short}, keeping only {TARGET}",
                        worktree.display()
                    ));
                }
                Err(error) => {
                    // A gate stopped mid-checkout can leave its worktree unable to
                    // move, as with a stale index lock. It is the gate's own, so
                    // it is replaced, and that gate builds cold.
                    crate::cleanup::remove_tree(worktree).map_err(|err| {
                        WorktreeError::Failed(format!(
                            "cannot remove broken worktree {}: {err}",
                            worktree.display()
                        ))
                    })?;
                    add_worktree(repo, worktree, &sha)?;
                    done.push(format!(
                        "replaced {} at {short}: it could not be moved ({error})",
                        worktree.display()
                    ));
                }
            }
        }
    }

    validate_cache_paths(worktree)?;
    for library in LIBRARIES {
        let path = worktree.join(library);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_file() || meta.file_type().is_symlink() => {
                fs::remove_file(&path).map_err(|err| {
                    WorktreeError::Failed(format!("cannot remove {}: {err}", path.display()))
                })?;
                done.push(format!("removed {library}"));
            }
            Ok(_) => {}
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) => {}
            Err(err) => {
                return Err(WorktreeError::Failed(format!(
                    "cannot inspect {}: {err}",
                    path.display()
                )));
            }
        }
    }

    let target = worktree.join(TARGET);
    if target.try_exists().map_err(|err| {
        WorktreeError::Failed(format!("cannot inspect {}: {err}", target.display()))
    })? {
        let mut discard = None;
        let used = disk_bytes_with(&target, |path, meta| {
            if !meta.is_dir() {
                if !meta.is_file() {
                    discard = Some("non-regular cache entry");
                } else if meta.modified()? > started {
                    discard = Some("artifact timestamp ahead of checkout");
                }
            }
            measure(path, meta)
        })
        .map_err(|err| {
            WorktreeError::Failed(format!("cannot measure {}: {err}", target.display()))
        })?;
        if used > cap_bytes || discard.is_some() {
            crate::cleanup::remove_tree(&target).map_err(|err| {
                WorktreeError::Failed(format!("cannot remove {}: {err}", target.display()))
            })?;
            let reason = discard.map(str::to_owned).unwrap_or_else(|| {
                format!(
                    "{:.1} GiB, over the {} GiB cap",
                    used as f64 / GIB as f64,
                    cap_bytes as f64 / GIB as f64,
                )
            });
            done.push(format!("removed {TARGET}: {reason}; this gate builds cold"));
        } else {
            done.push(format!(
                "kept {TARGET}: {:.1} GiB",
                used as f64 / GIB as f64
            ));
        }
    } else {
        done.push(format!("no {TARGET}: this gate builds cold"));
    }

    Ok(done)
}

#[derive(Debug, PartialEq, Eq)]
enum ParseOutcome {
    Help,
    Run(CliArgs),
}

#[derive(Debug, PartialEq, Eq)]
struct CliArgs {
    dir: PathBuf,
    commit: String,
    cap_bytes: u64,
}

fn usage() -> String {
    format!(
        "usage: psiv-gate worktree DIR COMMIT [--cap-gib N]\n\
         \n\
         Move the gate's kept worktree to a commit, keeping only its warm rust/target.\n\
         \n\
         positional arguments:\n\
           DIR            the kept worktree (added if it doesn't exist)\n\
           COMMIT         the commit the gate runs on\n\
         \n\
         options:\n\
           --cap-gib N    remove rust/target past this many GiB on disk (default {CAP_GIB})\n\
           -h, --help     show this help message and exit"
    )
}

fn parse_cap_gib(raw: &str) -> Result<u64, String> {
    let value = raw
        .parse::<f64>()
        .map_err(|_| format!("invalid --cap-gib value: {raw}"))?;
    if !value.is_finite() || value < 0.0 {
        return Err(format!("invalid --cap-gib value: {raw}"));
    }
    let max_gib = (u64::MAX / GIB) as f64;
    if value > max_gib {
        return Err(format!("invalid --cap-gib value: {raw}"));
    }
    let bytes = value * (GIB as f64);
    if !bytes.is_finite() || bytes < 0.0 {
        return Err(format!("invalid --cap-gib value: {raw}"));
    }
    Ok(bytes as u64)
}

fn parse_cli_args(args: &[String]) -> Result<ParseOutcome, String> {
    let mut cap_bytes = DEFAULT_CAP_BYTES;
    let mut positionals: Vec<&str> = Vec::new();
    let mut after_double_dash = false;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if after_double_dash {
            positionals.push(arg);
            i += 1;
            continue;
        }
        if arg == "--" {
            after_double_dash = true;
            i += 1;
            continue;
        }
        if matches!(arg, "-h" | "--help") {
            return Ok(ParseOutcome::Help);
        }
        if let Some(raw) = arg.strip_prefix("--cap-gib=") {
            cap_bytes = parse_cap_gib(raw)?;
            i += 1;
            continue;
        }
        if arg == "--cap-gib" {
            let Some(raw) = args.get(i + 1) else {
                return Err("missing value for --cap-gib".to_owned());
            };
            cap_bytes = parse_cap_gib(raw)?;
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            return Err(format!("unrecognized argument: {arg}"));
        }
        positionals.push(arg);
        i += 1;
    }

    match positionals.as_slice() {
        [] => Err("missing required arguments: DIR COMMIT".to_owned()),
        [_] => Err("missing required argument: COMMIT".to_owned()),
        [dir, commit] => {
            if dir.is_empty() {
                return Err("DIR must not be empty".to_owned());
            }
            if commit.is_empty() {
                return Err("COMMIT must not be empty".to_owned());
            }
            Ok(ParseOutcome::Run(CliArgs {
                dir: PathBuf::from(dir),
                commit: (*commit).to_owned(),
                cap_bytes,
            }))
        }
        [_, _, extra, ..] => Err(format!("unexpected argument: {extra}")),
    }
}

/// Entrypoint for `psiv-gate worktree`, executing relative to `cwd`.
pub fn run_cli_in<W: Write, E: Write>(
    cwd: &Path,
    args: &[String],
    stdout: &mut W,
    stderr: &mut E,
) -> i32 {
    let cli = match parse_cli_args(args) {
        Ok(ParseOutcome::Help) => {
            let _ = writeln!(stdout, "{}", usage());
            let _ = stdout.flush();
            return EXIT_OK;
        }
        Ok(ParseOutcome::Run(cli)) => cli,
        Err(err) => {
            let _ = writeln!(stderr, "gate worktree: {err}");
            let _ = writeln!(stderr, "{}", usage());
            return EXIT_REFUSED;
        }
    };

    let cwd_abs = match std::path::absolute(cwd) {
        Ok(path) => path,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "gate worktree: cannot resolve working directory: {err}"
            );
            return EXIT_FAILED;
        }
    };

    let common = match common_dir(&cwd_abs) {
        Ok(path) => path,
        Err(err) => {
            let _ = writeln!(stderr, "gate worktree: {err}");
            return err.exit_code();
        }
    };
    let Some(repo) = common.parent() else {
        let _ = writeln!(
            stderr,
            "gate worktree: git common dir {} has no parent",
            common.display()
        );
        return EXIT_FAILED;
    };

    let worktree = if cli.dir.is_absolute() {
        cli.dir
    } else {
        cwd_abs.join(&cli.dir)
    };

    match prepare(repo, &worktree, &cli.commit, cli.cap_bytes) {
        Ok(lines) => {
            for line in lines {
                if let Err(err) = writeln!(stdout, "gate worktree: {line}") {
                    let _ = writeln!(stderr, "gate worktree: failed to write output: {err}");
                    return EXIT_FAILED;
                }
            }
            let _ = stdout.flush();
            EXIT_OK
        }
        Err(WorktreeError::Refused(msg)) => {
            let _ = writeln!(stderr, "gate worktree: refused: {msg}");
            EXIT_REFUSED
        }
        Err(WorktreeError::Failed(msg)) => {
            let _ = writeln!(stderr, "gate worktree: {msg}");
            EXIT_FAILED
        }
    }
}

/// Entrypoint for `psiv-gate worktree` in the current working directory.
pub fn run_cli<W: Write, E: Write>(args: &[String], stdout: &mut W, stderr: &mut E) -> i32 {
    let cwd = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "gate worktree: cannot read current directory: {err}"
            );
            return EXIT_FAILED;
        }
    };
    run_cli_in(&cwd, args, stdout, stderr)
}

#[cfg(all(test, windows))]
#[test]
fn git_accepts_drive_and_share_roots_without_the_verbatim_prefix() {
    for (input, expected) in [
        (r"\\?\C:\build cache\checkout", r"C:\build cache\checkout"),
        (r"\\?\UNC\server\share\gate", r"\\server\share\gate"),
        (r"\\server\share\gate", r"\\server\share\gate"),
        (r"C:\gate", r"C:\gate"),
        (r"..\gate", r"..\gate"),
    ] {
        assert_eq!(
            git_destination(Path::new(input)).as_ref(),
            Path::new(expected)
        );
    }
}
