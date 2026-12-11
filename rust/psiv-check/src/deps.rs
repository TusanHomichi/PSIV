//! The kit dependency rule: no `rust/kit-*` crate depends on a `psiv-*`
//! crate, so the kit crates stay game-independent and reusable.
//!
//! The manifests are parsed with `cargo_toml`, so the hosted documentation
//! check, which has no cargo, runs the rule too. The kit crates are the
//! workspace members (`[workspace] members` of `rust/Cargo.toml`) whose
//! `[package] name` starts `kit-`. Every dependency table of each counts:
//! `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]` and their
//! `[target.<cfg>.*]` forms. A dependency resolves to the package it names:
//! a `workspace = true` entry through `[workspace.dependencies]`, a
//! `package = "..."` rename to that package, and a `path = "..."` to the
//! `[package] name` of the manifest it points at. A resolved name starting
//! `psiv-` or `psiv_` fails.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use cargo_toml::{Dependency, DepsSet, Manifest, Target};

/// The workspace manifest, holding `[workspace] members` and
/// `[workspace.dependencies]`.
pub const WORKSPACE_MANIFEST: &str = "rust/Cargo.toml";

/// The package-name prefix of a kit crate.
const KIT_PREFIX: &str = "kit-";

fn is_psiv_name(name: &str) -> bool {
    name.starts_with("psiv-") || name.starts_with("psiv_")
}

fn parse(path: &Path) -> Result<Manifest, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("cannot read: {error}"))?;
    Manifest::from_slice(&bytes).map_err(|error| format!("cannot parse: {error}"))
}

/// The `[package] name` of the manifest in directory `dir`, if it parses.
fn package_name(dir: &Path) -> Option<String> {
    parse(&dir.join("Cargo.toml"))
        .ok()?
        .package
        .map(|package| package.name)
}

/// The package a dependency entry names: its `package` rename or its key,
/// replaced by the `[package] name` at its `path` when it has one (`base` is
/// the directory the path is relative to).
fn resolved_package(key: &str, dep: &Dependency, base: &Path) -> String {
    let named = dep.package().unwrap_or(key).to_owned();
    dep.detail()
        .and_then(|detail| detail.path.as_deref())
        .and_then(|path| package_name(&base.join(path)))
        .unwrap_or(named)
}

/// Which dependency table an entry sits in.
#[derive(Clone, Copy)]
enum Kind {
    Normal,
    Dev,
    Build,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Normal, Kind::Dev, Kind::Build];

    /// The table's TOML key.
    fn key(self) -> &'static str {
        match self {
            Kind::Normal => "dependencies",
            Kind::Dev => "dev-dependencies",
            Kind::Build => "build-dependencies",
        }
    }

    fn of(self, manifest: &Manifest) -> &DepsSet {
        match self {
            Kind::Normal => &manifest.dependencies,
            Kind::Dev => &manifest.dev_dependencies,
            Kind::Build => &manifest.build_dependencies,
        }
    }

    fn of_target(self, target: &Target) -> &DepsSet {
        match self {
            Kind::Normal => &target.dependencies,
            Kind::Dev => &target.dev_dependencies,
            Kind::Build => &target.build_dependencies,
        }
    }
}

/// One dependency table: its kind and, for `[target.<cfg>.*]`, its cfg.
struct Table<'m> {
    kind: Kind,
    target: Option<&'m str>,
    deps: &'m DepsSet,
}

impl std::fmt::Display for Table<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.target {
            Some(cfg) => write!(f, "target.{cfg}.{}", self.kind.key()),
            None => f.write_str(self.kind.key()),
        }
    }
}

/// Every dependency table of one manifest.
fn tables(manifest: &Manifest) -> Vec<Table<'_>> {
    let mut out: Vec<Table<'_>> = Kind::ALL
        .into_iter()
        .map(|kind| Table {
            kind,
            target: None,
            deps: kind.of(manifest),
        })
        .collect();
    for (cfg, target) in &manifest.target {
        out.extend(Kind::ALL.into_iter().map(|kind| Table {
            kind,
            target: Some(cfg.as_str()),
            deps: kind.of_target(target),
        }));
    }
    out
}

/// The workspace's parsed manifest: its members and the packages its
/// `[workspace.dependencies]` entries resolve to.
struct Workspace {
    dir: PathBuf,
    members: Vec<String>,
    dependencies: BTreeMap<String, String>,
}

impl Workspace {
    fn read(root: &Path) -> Result<Option<Self>, String> {
        let path = root.join(WORKSPACE_MANIFEST);
        if !path.is_file() {
            return Ok(None);
        }
        let manifest = parse(&path).map_err(|error| format!("{WORKSPACE_MANIFEST}: {error}"))?;
        let dir = path.parent().unwrap_or(root).to_path_buf();
        let Some(workspace) = manifest.workspace else {
            return Ok(None);
        };
        let dependencies = workspace
            .dependencies
            .iter()
            .map(|(key, dep)| (key.clone(), resolved_package(key, dep, &dir)))
            .collect();
        Ok(Some(Self {
            dir,
            members: workspace.members,
            dependencies,
        }))
    }

    /// The package a member's dependency entry resolves to.
    fn resolve(&self, key: &str, dep: &Dependency, member_dir: &Path) -> String {
        match dep {
            Dependency::Inherited(_) => self
                .dependencies
                .get(key)
                .cloned()
                .unwrap_or_else(|| key.to_owned()),
            _ => resolved_package(key, dep, member_dir),
        }
    }
}

/// The problems of the kit dependency rule at `root`, and how many kit
/// manifests it read. A tree without a Cargo workspace has nothing to check.
pub fn check(root: &Path) -> (Vec<String>, usize) {
    let workspace = match Workspace::read(root) {
        Ok(Some(workspace)) => workspace,
        Ok(None) => return (Vec::new(), 0),
        Err(problem) => return (vec![problem], 0),
    };
    let mut problems = Vec::new();
    let mut manifests = 0;
    for member in &workspace.members {
        let member_dir = workspace.dir.join(member);
        let label = format!("rust/{member}/Cargo.toml");
        let manifest = match parse(&member_dir.join("Cargo.toml")) {
            Ok(manifest) => manifest,
            Err(error) => {
                problems.push(format!("{label}: workspace member {error}"));
                continue;
            }
        };
        let Some(package) = &manifest.package else {
            continue;
        };
        if !package.name.starts_with(KIT_PREFIX) {
            continue;
        }
        manifests += 1;
        for table in tables(&manifest) {
            for (key, dep) in table.deps {
                let name = workspace.resolve(key, dep, &member_dir);
                if is_psiv_name(&name) {
                    problems.push(format!(
                        "{label}: [{table}] `{key}` is the PSIV crate `{name}`; kit crates stay game-independent"
                    ));
                }
            }
        }
    }
    (problems, manifests)
}

/// The one summary line for a run that read `manifests` kit manifests.
#[must_use]
pub fn summary(manifests: usize, problems: usize) -> String {
    format!("kit deps: checked {manifests} kit manifest(s); {problems} problem(s)")
}
