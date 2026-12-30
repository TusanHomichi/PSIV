//! Git resolution, environment scrubbing, and pinned-main `psiv-gate` archive/build.

use super::scope::run_step;
use super::{PrGateError, check_stopped, short12};
use nix::unistd::{AccessFlags, access};
use psiv_gate::supervise;
use std::collections::BTreeMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The ref whose copies of the worktree and input tools run, resolved once per run.
pub(super) const TOOLS_FROM: &str = "origin/main";

fn run_git(cwd: &Path, args: &[&str]) -> Result<Option<Output>, PrGateError> {
    check_stopped()?;
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(cwd);
    match supervise::run_cancellable(&mut cmd) {
        Ok(out) => Ok(out),
        Err(err) if err.kind() == io::ErrorKind::Interrupted => {
            check_stopped()?;
            let _ = std::io::Write::write_fmt(
                &mut psiv_gate::output::stderr(),
                format_args!("pr gate: git interrupted: {err}\n"),
            );
            Err(PrGateError::Unsupervised("git was interrupted".into()))
        }
        Err(err) => {
            let _ = std::io::Write::write_fmt(
                &mut psiv_gate::output::stderr(),
                format_args!("pr gate: git failed: {err}\n"),
            );
            Err(PrGateError::Unsupervised("git couldn't run".into()))
        }
    }
}

/// `commit`'s full SHA, or `None` if this checkout does not have it.
pub(super) fn resolve(here: &Path, commit: &str) -> Result<Option<String>, PrGateError> {
    let spec = format!("{commit}^{{commit}}");
    let Some(out) = run_git(here, &["rev-parse", "--verify", "--quiet", &spec])? else {
        return Ok(None);
    };
    if !out.status.success() {
        return Ok(None);
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((!sha.is_empty()).then_some(sha))
}

/// Whether `commit` already has `ancestor` in its history.
pub(super) fn has(here: &Path, ancestor: &str, commit: &str) -> Result<bool, PrGateError> {
    let Some(out) = run_git(here, &["merge-base", "--is-ancestor", ancestor, commit])? else {
        return Ok(false);
    };
    Ok(out.status.success())
}

/// The commit currently checked out in `worktree`.
pub(super) fn head_of(worktree: &Path) -> Result<String, PrGateError> {
    let Some(out) = run_git(worktree, &["rev-parse", "HEAD"])? else {
        return Err(PrGateError::Unsupervised(
            "cannot read worktree HEAD".into(),
        ));
    };
    if !out.status.success() {
        return Err(PrGateError::Unsupervised(
            "cannot read worktree HEAD".into(),
        ));
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if sha.is_empty() {
        return Err(PrGateError::Unsupervised(
            "cannot read worktree HEAD".into(),
        ));
    }
    Ok(sha)
}

/// The canonical `.git` directory shared by this checkout and its worktrees.
pub(super) fn git_common_dir(here: &Path) -> Result<PathBuf, PrGateError> {
    let Some(out) = run_git(
        here,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?
    else {
        return Err(PrGateError::Unsupervised(
            "the repository's Git directory couldn't be found".into(),
        ));
    };
    let raw = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !out.status.success() || raw.is_empty() {
        return Err(PrGateError::Unsupervised(
            "the repository's Git directory couldn't be found".into(),
        ));
    }
    fs::canonicalize(&raw).map_err(|_| {
        PrGateError::Unsupervised("the repository's Git directory couldn't be found".into())
    })
}

/// Validate that pinned `main` is a full lowercase hex Git commit SHA (40..=64).
pub(super) fn validate_main_sha(main: &str) -> Result<&str, PrGateError> {
    if (40..=64).contains(&main.len())
        && main.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        Ok(main)
    } else {
        Err(PrGateError::Unsupervised(
            "the pinned main revision isn't a full Git commit SHA".into(),
        ))
    }
}

/// Copy `base` without inherited `PSIV_*_BINARY` overrides, then insert `extra`.
pub(super) fn scrubbed_env<I, K, V>(
    base: I,
    extra: &[(OsString, OsString)],
) -> BTreeMap<OsString, OsString>
where
    I: IntoIterator<Item = (K, V)>,
    K: Into<OsString>,
    V: Into<OsString>,
{
    let mut cleaned = BTreeMap::new();
    for (k, v) in base {
        let key: OsString = k.into();
        if is_psiv_binary_override(&key) {
            continue;
        }
        cleaned.insert(key, v.into());
    }
    for (k, v) in extra {
        cleaned.insert(k.clone(), v.clone());
    }
    cleaned
}

fn is_psiv_binary_override(key: &OsStr) -> bool {
    let bytes = key.as_encoded_bytes();
    bytes.starts_with(b"PSIV_") && bytes.ends_with(b"_BINARY")
}

/// Archive pinned `main` from the Git object database into `build_dir` and
/// build its `psiv-gate` binary with Cargo inside `scope`.
pub(super) fn build_main_gate(
    here: &Path,
    main: &str,
    scope: &str,
    build_dir: &Path,
) -> Result<PathBuf, PrGateError> {
    let common = git_common_dir(here)?;
    validate_main_sha(main)?;
    let short = short12(main);
    let tar_path = build_dir.join("main.tar");
    let src_dir = build_dir.join("src");
    let target_dir = build_dir.join("target");
    fs::create_dir_all(&src_dir).map_err(|err| {
        let _ = std::io::Write::write_fmt(
            &mut psiv_gate::output::stderr(),
            format_args!(
                "pr gate: cannot create archive directory {}: {err}\n",
                src_dir.display()
            ),
        );
        PrGateError::Unsupervised("the temporary archive directory couldn't be created".into())
    })?;
    let clean = scrubbed_env(env::vars_os(), &[]);

    let archive_cmd = vec![
        "git".into(),
        "--git-dir".into(),
        common.to_string_lossy().into_owned(),
        "archive".into(),
        "--format=tar".into(),
        "--output".into(),
        tar_path.to_string_lossy().into_owned(),
        main.to_owned(),
    ];
    if run_step(&archive_cmd, build_dir, scope, Some(&clean))? != 0 {
        return Err(PrGateError::Unsupervised(format!(
            "trusted main's tree at {short} couldn't be archived"
        )));
    }

    let extract_cmd = vec![
        "tar".into(),
        "-xf".into(),
        tar_path.to_string_lossy().into_owned(),
        "-C".into(),
        src_dir.to_string_lossy().into_owned(),
    ];
    if run_step(&extract_cmd, build_dir, scope, Some(&clean))? != 0 {
        return Err(PrGateError::Unsupervised(format!(
            "trusted main's tree at {short} couldn't be extracted"
        )));
    }
    let _ = fs::remove_file(&tar_path);

    let cargo_cmd = vec![
        "cargo".into(),
        "build".into(),
        "--release".into(),
        "--locked".into(),
        "--manifest-path".into(),
        "rust/Cargo.toml".into(),
        "--target-dir".into(),
        target_dir.to_string_lossy().into_owned(),
        "--bin".into(),
        "psiv-gate".into(),
    ];
    if run_step(&cargo_cmd, &src_dir, scope, Some(&clean))? != 0 {
        return Err(PrGateError::Unsupervised(format!(
            "trusted main's psiv-gate at {short} couldn't be built"
        )));
    }

    let binary = target_dir.join("release").join("psiv-gate");
    let meta = fs::symlink_metadata(&binary).map_err(|_| {
        PrGateError::Unsupervised(format!(
            "trusted main's psiv-gate at {short} is missing its executable"
        ))
    })?;
    if meta.file_type().is_symlink() {
        return Err(PrGateError::Unsupervised(format!(
            "trusted main's psiv-gate at {short} is a symlink"
        )));
    }
    if !meta.file_type().is_file()
        || meta.file_type().is_fifo()
        || access(&binary, AccessFlags::X_OK).is_err()
    {
        return Err(PrGateError::Unsupervised(format!(
            "trusted main's psiv-gate at {short} isn't executable"
        )));
    }
    fs::canonicalize(&binary).map_err(|_| {
        PrGateError::Unsupervised(format!(
            "trusted main's psiv-gate at {short} is missing its executable"
        ))
    })
}
