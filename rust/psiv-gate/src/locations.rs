//! All worktrees of one checkout share the same gate and work reservations.

use std::env;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[derive(Debug, PartialEq, Eq)]
pub struct LockPaths {
    /// Serializes gates, including their receipts.
    pub gate: PathBuf,
    /// Coordinates all work classes. An override may be cwd-relative.
    pub heavy: PathBuf,
}

impl LockPaths {
    pub fn current() -> io::Result<Self> {
        Ok(Self::at(
            &env::current_dir()?,
            env::var_os("PSIV_HEAVY_LOCK").as_deref(),
        ))
    }

    /// The common Git directory names the main checkout even from a linked
    /// worktree. A separate Git directory has no such relationship to its
    /// parent, so use the checkout's own top level in that case. An exported
    /// source tree has no Git root and uses the caller's directory.
    #[must_use]
    pub fn at(start: &Path, heavy_override: Option<&OsStr>) -> Self {
        Self::detect(start, heavy_override, |cmd| {
            Ok::<_, std::convert::Infallible>(cmd.output().ok())
        })
        .unwrap_or_else(|never| match never {})
    }

    /// Resolve the same paths under the gate's cancellable command supervisor.
    /// An absent Git checkout falls back to local paths. A stopped lookup
    /// propagates the interruption before either reservation can be acquired.
    pub fn detect<E>(
        start: &Path,
        heavy_override: Option<&OsStr>,
        mut run: impl FnMut(&mut Command) -> Result<Option<Output>, E>,
    ) -> Result<Self, E> {
        let mut git_path = |what: &str| -> Result<Option<PathBuf>, E> {
            let output = run(Command::new("git").current_dir(start).args([
                "rev-parse",
                "--path-format=absolute",
                what,
            ]))?;
            Ok(output
                .filter(|out| out.status.success())
                .and_then(|output| {
                    // Only strip the newline Git added. Spaces, tabs and even
                    // non-UTF-8 bytes can be part of a Unix path.
                    let bytes = output.stdout.strip_suffix(b"\n")?;
                    (!bytes.is_empty()).then(|| PathBuf::from(OsString::from_vec(bytes.to_vec())))
                }))
        };
        let checkout = git_path("--git-common-dir")?
            .filter(|common| common.file_name().is_some_and(|s| s == ".git"))
            .and_then(|common| common.parent().map(Path::to_owned));
        let build = match checkout {
            Some(root) => root,
            None => git_path("--show-toplevel")?.unwrap_or_else(|| start.to_owned()),
        }
        .join("build");
        let heavy = heavy_override
            .filter(|path| !path.is_empty())
            .map_or_else(|| build.join("continuation-heavy.lock"), PathBuf::from);
        Ok(Self {
            gate: build.join("gate/.lock"),
            heavy,
        })
    }
}
