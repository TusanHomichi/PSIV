//! Safe Godot argv construction bound to a run root's prepared project.
//!
//! Accepts any [`RunRootView`] (compatible with `crate::run_root::RunRoot`
//! from commit `a9a814a5`) without duplicating run-root creation or snapshot
//! logic.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::GodotError;
use super::probe::{VersionProbeError, VersionProbeOutput, probe_version};
use super::resolve::{GodotEnv, GodotExecutable, find_on_path, resolve_with};

/// Read-only view of a run root's directory and prepared project copies.
///
/// Matches the `root: PathBuf` and `projects: Vec<PathBuf>` fields of
/// `crate::run_root::RunRoot` so the parent wiring only needs a trivial impl
/// to pass `&RunRoot` directly into [`godot_command`].
pub trait RunRootView {
    /// The run root directory (used in ownership diagnostics).
    fn root(&self) -> &Path;

    /// The prepared project directories owned by this run root.
    fn projects(&self) -> &[PathBuf];
}

impl<T: RunRootView + ?Sized> RunRootView for &T {
    fn root(&self) -> &Path {
        (**self).root()
    }

    fn projects(&self) -> &[PathBuf] {
        (**self).projects()
    }
}

/// Borrowed run-root layout for callers holding typed `root` and `projects`
/// paths directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunRootPaths<'a> {
    pub root: &'a Path,
    pub projects: &'a [PathBuf],
}

impl<'a> RunRootPaths<'a> {
    /// Construct a borrowed view over `root` and `projects`.
    #[must_use]
    pub const fn new(root: &'a Path, projects: &'a [PathBuf]) -> Self {
        Self { root, projects }
    }
}

impl RunRootView for RunRootPaths<'_> {
    fn root(&self) -> &Path {
        self.root
    }

    fn projects(&self) -> &[PathBuf] {
        self.projects
    }
}

/// Optional arguments for [`godot_command`] and [`godot_command_for`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GodotCommandOptions {
    /// Specific worker project inside the run root (defaults to `projects[0]`).
    pub project: Option<PathBuf>,
    /// Optional wrapper prefix placed ahead of Godot (for example `["timeout", "9s"]`).
    pub prefix: Vec<OsString>,
    /// Arguments passed to Godot after `--path <project>`.
    pub args: Vec<OsString>,
}

impl GodotCommandOptions {
    /// Empty options selecting `projects[0]` with no prefix or extra arguments.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Select a specific project directory owned by the run root.
    #[must_use]
    pub fn with_project(mut self, project: impl Into<PathBuf>) -> Self {
        self.project = Some(project.into());
        self
    }

    /// Prepend a wrapper command prefix (for example `["timeout", "9s"]`).
    #[must_use]
    pub fn with_prefix<I, S>(mut self, prefix: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.prefix = prefix.into_iter().map(Into::into).collect();
        self
    }

    /// Set the extra arguments appended after `--path <project>`.
    #[must_use]
    pub fn with_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    /// Append one argument after `--path <project>`.
    #[must_use]
    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }
}

/// A safe, shell-free Godot argv bound to a verified [`GodotExecutable`] and a
/// project owned by a run root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GodotCommand {
    program: OsString,
    args: Vec<OsString>,
    godot: GodotExecutable,
    project: PathBuf,
}

impl GodotCommand {
    /// The executable launched (`prefix[0]` when prefixed, else Godot's path).
    #[must_use]
    pub fn program(&self) -> &OsStr {
        &self.program
    }

    /// Arguments passed to [`Self::program`].
    #[must_use]
    pub fn args(&self) -> &[OsString] {
        &self.args
    }

    /// The verified Godot executable embedded in this command.
    #[must_use]
    pub fn godot(&self) -> &GodotExecutable {
        &self.godot
    }

    /// The run-root project directory passed to `--path`.
    #[must_use]
    pub fn project(&self) -> &Path {
        &self.project
    }

    /// Full argv (`[program, args...]`), matching `tools/godot.py`'s `godot_command`.
    #[must_use]
    pub fn argv(&self) -> Vec<OsString> {
        let mut out = Vec::with_capacity(1 + self.args.len());
        out.push(self.program.clone());
        out.extend(self.args.iter().cloned());
        out
    }

    /// Full argv validated as UTF-8 strings (for JSON bridges or diagnostics).
    pub fn argv_utf8(&self) -> Result<Vec<String>, GodotError> {
        self.argv()
            .into_iter()
            .map(|item| {
                item.into_string().map_err(|raw| {
                    GodotError::new(format!(
                        "Godot command element is not valid UTF-8: {}",
                        Path::new(&raw).display()
                    ))
                })
            })
            .collect()
    }

    /// Convert directly into a `std::process::Command` without shell expansion.
    #[must_use]
    pub fn to_std_command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.args);
        cmd
    }
}

fn contains_nul(value: &OsStr) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        value.as_bytes().contains(&0)
    }
    #[cfg(not(unix))]
    {
        value.to_string_lossy().contains('\0')
    }
}

fn is_path_flag(arg: &OsStr) -> bool {
    if arg == OsStr::new("--path") {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        arg.as_bytes().starts_with(b"--path=")
    }
    #[cfg(not(unix))]
    {
        arg.to_str().is_some_and(|text| text.starts_with("--path="))
    }
}

fn select_project<R: RunRootView + ?Sized>(
    run_root: &R,
    requested: Option<&Path>,
) -> Result<PathBuf, GodotError> {
    let projects = run_root.projects();
    let project = match requested {
        Some(path) => path,
        None => projects.first().map(PathBuf::as_path).ok_or_else(|| {
            GodotError::new(format!(
                "run root {} has no projects",
                run_root.root().display()
            ))
        })?,
    };
    if !projects
        .iter()
        .any(|candidate| candidate.as_path() == project)
    {
        return Err(GodotError::new(format!(
            "{} is not a project of the run root {}",
            project.display(),
            run_root.root().display()
        )));
    }
    if contains_nul(project.as_os_str()) {
        return Err(GodotError::new(
            "run-root project path must not contain a NUL byte",
        ));
    }
    Ok(project.to_path_buf())
}

fn validate_options(options: &GodotCommandOptions) -> Result<(), GodotError> {
    if let Some(first) = options.prefix.first()
        && first.is_empty()
    {
        return Err(GodotError::new("command prefix program must not be empty"));
    }
    for item in &options.prefix {
        if contains_nul(item) {
            return Err(GodotError::new(
                "command prefix argument must not contain a NUL byte",
            ));
        }
    }
    let mut after_user_separator = false;
    for arg in &options.args {
        if contains_nul(arg) {
            return Err(GodotError::new(
                "Godot argument must not contain a NUL byte",
            ));
        }
        if !after_user_separator {
            if arg == OsStr::new("--") {
                after_user_separator = true;
            } else if is_path_flag(arg) {
                return Err(GodotError::new(
                    "Godot arguments must not pass --path; godot_command binds the run root project",
                ));
            }
        }
    }
    Ok(())
}

/// Build a safe [`GodotCommand`] using an already-validated [`GodotExecutable`].
pub fn godot_command_for<R: RunRootView + ?Sized>(
    run_root: &R,
    godot: GodotExecutable,
    options: &GodotCommandOptions,
) -> Result<GodotCommand, GodotError> {
    let project = select_project(run_root, options.project.as_deref())?;
    validate_options(options)?;
    if contains_nul(godot.path().as_os_str()) {
        return Err(GodotError::new(
            "Godot executable path must not contain a NUL byte",
        ));
    }

    let mut args = Vec::with_capacity(options.prefix.len() + 3 + options.args.len());
    let program = if let Some((first, rest)) = options.prefix.split_first() {
        args.extend(rest.iter().cloned());
        args.push(godot.path().as_os_str().to_os_string());
        first.clone()
    } else {
        godot.path().as_os_str().to_os_string()
    };
    args.push(OsString::from("--path"));
    args.push(project.as_os_str().to_os_string());
    args.extend(options.args.iter().cloned());

    Ok(GodotCommand {
        program,
        args,
        godot,
        project,
    })
}

/// Validate project ownership and options, resolve the pinned Godot executable
/// from `env` and `version_file`, and construct the one safe [`GodotCommand`].
pub fn godot_command<R: RunRootView + ?Sized>(
    run_root: &R,
    options: &GodotCommandOptions,
    env: &GodotEnv,
    version_file: &Path,
) -> Result<GodotCommand, GodotError> {
    godot_command_with(
        run_root,
        options,
        env,
        version_file,
        find_on_path,
        probe_version,
    )
}

/// Like [`godot_command`], with injectable `which` and `--version` probe hooks.
pub fn godot_command_with<R: RunRootView + ?Sized, W, P>(
    run_root: &R,
    options: &GodotCommandOptions,
    env: &GodotEnv,
    version_file: &Path,
    which: W,
    probe: P,
) -> Result<GodotCommand, GodotError>
where
    W: FnMut(&str, Option<&str>) -> Option<PathBuf>,
    P: FnMut(&Path) -> Result<VersionProbeOutput, VersionProbeError>,
{
    let _ = select_project(run_root, options.project.as_deref())?;
    validate_options(options)?;
    let godot = resolve_with(env, version_file, which, probe)?;
    godot_command_for(run_root, godot, options)
}
