//! Typed run-root snapshots, `extension_list.cfg` preparation and safe cleanup.
//!
//! Ports the run-root lifecycle (`create_run_root`, `remove_run_root`,
//! `RunRoot::release`, `prepare`, `prepared`, `library_path`, `snapshot_file`,
//! `snapshot_tree`) into safe Rust with no Python subprocesses and no `unsafe`.
//!
//! Receipts written to [`RUN_ROOT_RECORD`] preserve the exact 12-key JSON
//! contract consumed by existing CLI tools.

mod cleanup;
mod create;
mod git_files;
mod prepare;
mod snapshot;

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde_json::{Map, Number, Value};

pub use cleanup::remove_run_root;
pub(crate) use create::write_incomplete_record;
pub use create::{create_run_root, create_run_root_with_hooks};
pub use git_files::repo_godot_files;
pub use prepare::{prepare, prepared};
pub use snapshot::{sha256_file, snapshot_file, snapshot_tree, snapshot_tree_with_linker};

/// Relative path of Godot's GDExtension index inside a project directory.
pub const EXTENSION_INDEX: &str = ".godot/extension_list.cfg";

/// The GDExtension entry required for PSIV's native classes to load.
pub const EXTENSION_ENTRY: &str = "res://psiv.gdextension";

/// Shared library file name loaded by `godot/psiv.gdextension`.
pub const LIBRARY_NAME: &str = "libpsiv_godot.so";

/// JSON record describing a run root and its snapshotted inputs.
pub const RUN_ROOT_RECORD: &str = "run-root.json";

/// Pack entry name inside a run root (symlink to version dir, or snapshot dir).
pub const RUN_ROOT_PACK: &str = "runtime-pack";

/// Failure creating, preparing, inspecting or removing a run root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRootError(pub String);

impl RunRootError {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for RunRootError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for RunRootError {}

impl From<RunRootError> for String {
    fn from(error: RunRootError) -> Self {
        error.0
    }
}

/// Supported Cargo build profiles for `libpsiv_godot.so`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuildProfile {
    Debug,
    Release,
}

impl BuildProfile {
    pub const ALL: [Self; 2] = [Self::Debug, Self::Release];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Release => "release",
        }
    }

    pub fn parse(value: &str) -> Result<Self, RunRootError> {
        match value {
            "debug" => Ok(Self::Debug),
            "release" => Ok(Self::Release),
            _ => Err(RunRootError(format!(
                "unknown build profile {value:?}; one of debug, release"
            ))),
        }
    }
}

impl fmt::Display for BuildProfile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for BuildProfile {
    type Err = RunRootError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

/// How the library snapshot inside a run root was materialized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LibraryCopy {
    Reflink,
    Copy,
}

impl LibraryCopy {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reflink => "reflink",
            Self::Copy => "copy",
        }
    }

    pub fn parse(value: &str) -> Result<Self, RunRootError> {
        match value {
            "reflink" => Ok(Self::Reflink),
            "copy" => Ok(Self::Copy),
            _ => Err(RunRootError(format!("unknown library_copy {value:?}"))),
        }
    }
}

impl fmt::Display for LibraryCopy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for LibraryCopy {
    type Err = RunRootError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

/// How the runtime pack inside a run root was materialized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PackCopy {
    Link,
    Hardlink,
    Copy,
}

impl PackCopy {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::Hardlink => "hardlink",
            Self::Copy => "copy",
        }
    }

    pub fn parse(value: &str) -> Result<Self, RunRootError> {
        match value {
            "link" => Ok(Self::Link),
            "hardlink" => Ok(Self::Hardlink),
            "copy" => Ok(Self::Copy),
            _ => Err(RunRootError(format!("unknown pack_copy {value:?}"))),
        }
    }
}

impl fmt::Display for PackCopy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for PackCopy {
    type Err = RunRootError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

/// Typed options for [`create_run_root`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRootOptions {
    pub profile: BuildProfile,
    pub projects: usize,
    pub library: Option<PathBuf>,
    pub pack: Option<PathBuf>,
    pub source: PathBuf,
}

impl RunRootOptions {
    #[must_use]
    pub fn new(source: impl Into<PathBuf>) -> Self {
        Self {
            profile: BuildProfile::Debug,
            projects: 1,
            library: None,
            pack: None,
            source: source.into(),
        }
    }

    #[must_use]
    pub fn with_profile(mut self, profile: BuildProfile) -> Self {
        self.profile = profile;
        self
    }

    #[must_use]
    pub fn with_projects(mut self, projects: usize) -> Self {
        self.projects = projects;
        self
    }

    #[must_use]
    pub fn with_library(mut self, library: impl Into<PathBuf>) -> Self {
        self.library = Some(library.into());
        self
    }

    #[must_use]
    pub fn with_pack(mut self, pack: impl Into<PathBuf>) -> Self {
        self.pack = Some(pack.into());
        self
    }
}

/// Typed representation of `run-root.json`, compatible with existing consumers.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRootRecord {
    pub root: PathBuf,
    pub projects: Vec<PathBuf>,
    pub profile: BuildProfile,
    pub library: PathBuf,
    pub library_sha256: String,
    pub library_source: PathBuf,
    pub library_copy: LibraryCopy,
    pub pack: Option<PathBuf>,
    pub pack_target: Option<PathBuf>,
    pub pack_copy: Option<PackCopy>,
    pub pack_sha256: Option<String>,
    pub created_s: f64,
}

impl RunRootRecord {
    /// Encode as the exact 12-key JSON object consumed by CLI tools.
    pub fn to_json(&self) -> Result<Value, RunRootError> {
        let mut projects = Vec::with_capacity(self.projects.len());
        for project in &self.projects {
            projects.push(Value::String(path_to_utf8(project)?.to_owned()));
        }
        let created_s = Number::from_f64(self.created_s)
            .ok_or_else(|| RunRootError(format!("non-finite created_s: {}", self.created_s)))?;
        let mut map = Map::new();
        map.insert("created_s".to_owned(), Value::Number(created_s));
        map.insert(
            "library".to_owned(),
            Value::String(path_to_utf8(&self.library)?.to_owned()),
        );
        map.insert(
            "library_copy".to_owned(),
            Value::String(self.library_copy.as_str().to_owned()),
        );
        map.insert(
            "library_sha256".to_owned(),
            Value::String(self.library_sha256.clone()),
        );
        map.insert(
            "library_source".to_owned(),
            Value::String(path_to_utf8(&self.library_source)?.to_owned()),
        );
        map.insert("pack".to_owned(), opt_path_json(self.pack.as_deref())?);
        map.insert(
            "pack_copy".to_owned(),
            self.pack_copy
                .map_or(Value::Null, |kind| Value::String(kind.as_str().to_owned())),
        );
        map.insert(
            "pack_sha256".to_owned(),
            self.pack_sha256
                .as_ref()
                .map_or(Value::Null, |digest| Value::String(digest.clone())),
        );
        map.insert(
            "pack_target".to_owned(),
            opt_path_json(self.pack_target.as_deref())?,
        );
        map.insert(
            "profile".to_owned(),
            Value::String(self.profile.as_str().to_owned()),
        );
        map.insert("projects".to_owned(), Value::Array(projects));
        map.insert(
            "root".to_owned(),
            Value::String(path_to_utf8(&self.root)?.to_owned()),
        );
        Ok(Value::Object(map))
    }

    /// Pretty-printed sorted JSON with a trailing newline, matching `run-root.json`.
    pub fn to_pretty_json_line(&self) -> Result<String, RunRootError> {
        let value = self.to_json()?;
        let mut text = serde_json::to_string_pretty(&value)
            .map_err(|error| RunRootError(format!("cannot encode {RUN_ROOT_RECORD}: {error}")))?;
        text.push('\n');
        Ok(text)
    }

    /// Decode a `run-root.json` JSON value back into a typed record.
    pub fn from_json(value: &Value) -> Result<Self, RunRootError> {
        let obj = value
            .as_object()
            .ok_or_else(|| RunRootError(format!("{RUN_ROOT_RECORD} must be a JSON object")))?;
        let req_str = |key: &str| -> Result<&str, RunRootError> {
            obj.get(key)
                .and_then(Value::as_str)
                .ok_or_else(|| RunRootError(format!("{RUN_ROOT_RECORD} missing string {key:?}")))
        };
        let opt_str = |key: &str| -> Result<Option<&str>, RunRootError> {
            match obj.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.as_str())),
                Some(_) => Err(RunRootError(format!(
                    "{RUN_ROOT_RECORD} field {key:?} must be string or null"
                ))),
            }
        };
        let project_values = obj
            .get("projects")
            .and_then(Value::as_array)
            .ok_or_else(|| RunRootError(format!("{RUN_ROOT_RECORD} missing array \"projects\"")))?;
        let mut projects = Vec::with_capacity(project_values.len());
        for entry in project_values {
            let text = entry.as_str().ok_or_else(|| {
                RunRootError(format!(
                    "{RUN_ROOT_RECORD} \"projects\" entries must be strings"
                ))
            })?;
            projects.push(PathBuf::from(text));
        }
        let created_s = obj
            .get("created_s")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .ok_or_else(|| {
                RunRootError(format!("{RUN_ROOT_RECORD} missing finite \"created_s\""))
            })?;
        Ok(Self {
            root: PathBuf::from(req_str("root")?),
            projects,
            profile: BuildProfile::parse(req_str("profile")?)?,
            library: PathBuf::from(req_str("library")?),
            library_sha256: req_str("library_sha256")?.to_owned(),
            library_source: PathBuf::from(req_str("library_source")?),
            library_copy: LibraryCopy::parse(req_str("library_copy")?)?,
            pack: opt_str("pack")?.map(PathBuf::from),
            pack_target: opt_str("pack_target")?.map(PathBuf::from),
            pack_copy: opt_str("pack_copy")?.map(PackCopy::parse).transpose()?,
            pack_sha256: opt_str("pack_sha256")?.map(str::to_owned),
            created_s,
        })
    }
}

/// A materialized run root; `project()` is the first worker's `--path`.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRoot {
    pub root: PathBuf,
    pub projects: Vec<PathBuf>,
    pub library: PathBuf,
    pub library_sha256: String,
    pub record: RunRootRecord,
}

impl RunRoot {
    #[must_use]
    pub fn project(&self) -> &Path {
        &self.projects[0]
    }

    #[must_use]
    pub fn pack(&self) -> PathBuf {
        self.root.join(RUN_ROOT_PACK)
    }

    #[must_use]
    pub fn record_path(&self) -> PathBuf {
        self.root.join(RUN_ROOT_RECORD)
    }

    pub fn record_json(&self) -> Result<Value, RunRootError> {
        self.record.to_json()
    }

    /// Remove the projects, library snapshot and pack link/copy, keeping
    /// `run-root.json` for evidence.
    pub fn release(&self) -> Result<(), RunRootError> {
        remove_run_root(&self.root, true)
    }

    /// Remove the entire run root including `run-root.json` and the directory.
    pub fn remove(&self) -> Result<(), RunRootError> {
        remove_run_root(&self.root, false)
    }
}

/// Injection hooks for deterministic fault and swap-race testing.
pub type PrepareHook<'a> = &'a mut dyn FnMut(&Path) -> Result<bool, RunRootError>;
pub type SnapshotTreeHook<'a> = &'a mut dyn FnMut(&Path, &Path) -> Result<PackCopy, RunRootError>;

#[derive(Default)]
pub struct CreateHooks<'a> {
    pub prepare: Option<PrepareHook<'a>>,
    pub snapshot_tree: Option<SnapshotTreeHook<'a>>,
}

/// The library path a project beside `source`'s `rust/` loads for `profile`.
#[must_use]
pub fn library_path(source: &Path, profile: BuildProfile) -> PathBuf {
    source
        .join("rust")
        .join("target")
        .join(profile.as_str())
        .join(LIBRARY_NAME)
}

pub(crate) fn path_to_utf8(path: &Path) -> Result<&str, RunRootError> {
    path.to_str()
        .ok_or_else(|| RunRootError(format!("path is not valid UTF-8: {}", path.display())))
}

fn opt_path_json(path: Option<&Path>) -> Result<Value, RunRootError> {
    match path {
        Some(value) => Ok(Value::String(path_to_utf8(value)?.to_owned())),
        None => Ok(Value::Null),
    }
}
