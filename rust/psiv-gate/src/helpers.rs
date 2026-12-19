//! Locate packaged helpers or build a verified set in a single reservation.
//! A current verifier is usable from inside a narrower capture or Python hold.

mod build;
mod manifest;

use crate::local_inputs::{WAIT_REPORT_S, lock_file, sha256_bytes};
use crate::locations::LockPaths;
use crate::reservation::{ObtainError, Reservation};
use crate::{output, supervise};
use std::collections::BTreeMap;
use std::env;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf, absolute};
use std::process::Command;
use std::time::Duration;

const USAGE: &str = "usage: psiv-gate helpers --root DIR [--check] NAME...
Names: psiv-native-verify, psiv-scene-loads, psiv-oracle
Print a JSON map of binary overrides. --check never reserves or builds.";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Inputs = BTreeMap<String, String>;
type Binaries = BTreeMap<&'static str, PathBuf>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Helper {
    Verifier,
    SceneLoads,
    Oracle,
}

impl Helper {
    fn parse(name: &str) -> Result<Self> {
        match name {
            "psiv-native-verify" => Ok(Self::Verifier),
            "psiv-scene-loads" => Ok(Self::SceneLoads),
            "psiv-oracle" => Ok(Self::Oracle),
            _ => Err(format!("unknown helper {name:?}\n{USAGE}").into()),
        }
    }

    fn binary(self) -> &'static str {
        match self {
            Self::Verifier => "psiv-native-verify",
            Self::SceneLoads => "psiv-scene-loads",
            Self::Oracle => "psiv-oracle",
        }
    }

    fn package(self) -> &'static str {
        match self {
            Self::SceneLoads => "psiv-compare",
            _ => self.binary(),
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Verifier => "PSIV_NATIVE_VERIFY_BINARY",
            Self::SceneLoads => "PSIV_SCENE_LOADS_BINARY",
            Self::Oracle => "PSIV_ORACLE_BINARY",
        }
    }

    fn packaged(self) -> Result<Option<PathBuf>> {
        let Some(raw) = env::var_os(self.key()) else {
            return Ok(None);
        };
        let path = absolute(raw)?;
        if !is_executable(&path) {
            return Err(format!(
                "{} is not an executable file: {}",
                self.key(),
                path.display()
            )
            .into());
        }
        Ok(Some(path))
    }
}

fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Opening a replaced FIFO must not block a worker with the build lock.
fn read_input(path: &Path) -> Result<Vec<u8>> {
    supervise::check_stop()?;
    let mut file = File::options()
        .read(true)
        .custom_flags(nix::fcntl::OFlag::O_NONBLOCK.bits())
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !file.metadata()?.is_file() {
        return Err(format!("not a regular build input: {}", path.display()).into());
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn source_inputs(root: &Path) -> Result<Inputs> {
    let source = read_input(&root.join(manifest::MANIFEST))?;
    let names = manifest::parse(std::str::from_utf8(&source)?)?;
    let mut inputs = Inputs::new();
    for name in names {
        let digest = if name == manifest::MANIFEST {
            sha256_bytes(&source)
        } else {
            sha256_bytes(&read_input(&root.join(name))?)
        };
        inputs.insert(name.to_owned(), digest);
    }
    Ok(inputs)
}

fn current(path: &Path, inputs: &Inputs) -> Result<bool> {
    if !is_executable(path) {
        return Ok(false);
    }
    // The complete identity request fits in an empty pipe. Close the writer
    // before spawn so the standard JSON reader sees EOF without another task.
    let (reader, mut writer) = io::pipe()?;
    writer.write_all(br#"{"operation":"identity"}"#)?;
    drop(writer);
    let response = supervise::exchange(&mut Command::new(path), reader.into());
    supervise::check_stop()?;
    Ok(response.is_ok_and(|out| {
        out.status.success()
            && serde_json::from_slice::<Inputs>(&out.stdout).is_ok_and(|actual| actual == *inputs)
    }))
}

struct Request {
    root: PathBuf,
    workspace: PathBuf,
    target: PathBuf,
    check: bool,
    isolated: bool,
    helpers: Vec<Helper>,
}

impl Request {
    fn parse(args: &[String]) -> Result<Self> {
        let mut args = args.iter().map(String::as_str);
        let mut root = None;
        let mut check = false;
        let mut helpers = Vec::new();
        while let Some(name) = args.next() {
            match name {
                "--root" if root.is_none() => {
                    let path = args
                        .next()
                        .filter(|v| !v.is_empty() && !v.starts_with('-'))
                        .ok_or(USAGE)?;
                    root = Some(PathBuf::from(path));
                }
                "--check" if !check => check = true,
                _ => {
                    let helper = Helper::parse(name)?;
                    if helpers.contains(&helper) {
                        return Err(format!("duplicate helper {name}").into());
                    }
                    helpers.push(helper);
                }
            }
        }
        if helpers.is_empty() {
            return Err(USAGE.into());
        }
        let root = root.ok_or(USAGE)?.canonicalize()?;
        if !root.is_dir() {
            return Err(format!("not a directory: {}", root.display()).into());
        }
        let workspace = match env::var_os("CARGO_TARGET_DIR") {
            Some(path) => absolute(path)?,
            None => root.join("rust/target"),
        };
        let target = workspace.join("rust-helpers");
        // Under an exclusive reservation (such as parallel full-gate lanes),
        // sibling commands like `cargo test --workspace` actively unlink and
        // replace binaries in `self.workspace` (`rust/target/debug/`). Keep
        // helper resolution inside `self.target` (`rust-helpers`) so running
        // verifiers cannot lose `/proc/self/exe` mid-flight.
        let isolated = env::var_os(crate::reservation::HELD).is_some()
            && env::var_os(crate::reservation::CLASS).as_deref()
                == Some(std::ffi::OsStr::new("exclusive"));
        Ok(Self {
            root,
            workspace,
            target,
            check,
            isolated,
            helpers,
        })
    }

    fn candidates(&self) -> impl Iterator<Item = PathBuf> {
        // Preserve the helper/workspace and debug/release search order.
        // Probe only known platform names. Scanning every subdirectory could
        // run unrelated binaries, including products for foreign targets.
        let native = Path::new(env!("PSIV_GATE_TARGET"));
        let explicit = env::var_os("CARGO_BUILD_TARGET")
            .map(PathBuf::from)
            .filter(|path| path.file_name() == Some(path.as_os_str()) && path != native);
        [
            Some(&self.target),
            (!self.isolated).then_some(&self.workspace),
        ]
        .into_iter()
        .flatten()
        .flat_map(move |base| {
            let configured = explicit.as_ref().map(|platform| base.join(platform));
            [configured, Some(base.clone()), Some(base.join(native))]
                .into_iter()
                .flatten()
                .flat_map(|dir| {
                    ["debug", "release"]
                        .into_iter()
                        .map(move |profile| dir.join(profile).join(Helper::Verifier.binary()))
                })
        })
    }

    fn lookup(&self) -> Result<(Binaries, Vec<Helper>)> {
        let mut binaries = Binaries::new();
        let mut missing = Vec::new();
        for &helper in &self.helpers {
            if let Some(path) = helper.packaged()? {
                binaries.insert(helper.key(), path);
                continue;
            }
            if helper == Helper::Verifier {
                let inputs = source_inputs(&self.root)?;
                for path in self.candidates() {
                    if current(&path, &inputs)? {
                        binaries.insert(helper.key(), path);
                        break;
                    }
                }
            }
            if !binaries.contains_key(helper.key()) {
                missing.push(helper);
            }
        }
        Ok((binaries, missing))
    }

    fn provision(&self) -> Result<Binaries> {
        let (found, missing) = self.lookup()?;
        if missing.is_empty() {
            return Ok(found);
        }
        let names = missing
            .iter()
            .map(|h| h.binary())
            .collect::<Vec<_>>()
            .join(", ");
        if self.check {
            return Err(format!("missing or stale: {names}").into());
        }
        let locks = LockPaths::detect(
            &self.root,
            env::var_os("PSIV_HEAVY_LOCK").as_deref(),
            supervise::run_cancellable,
        )?;
        let hold = Reservation::obtain_for_local_build(&locks.heavy, "build", &[]).map_err(
            |e| match e {
                ObtainError::Refused(msg) => format!("{names} missing or stale: {msg}"),
                ObtainError::Cancelled => "build cancelled".to_owned(),
            },
        )?;
        // Parallel gate lanes can inherit the same exclusive reservation.
        // Cargo serializes individual commands, but another lane's clean can
        // otherwise remove our executable between build and identity check.
        // Use the shared reservation path so even an initially absent
        // workspace stays Cargo-owned and cleans cannot remove the lock.
        let mut publication = hold.path().as_os_str().to_owned();
        publication.push(".helpers");
        let _publication = lock_file(
            Path::new(&publication),
            "native helpers",
            Duration::from_secs(WAIT_REPORT_S),
            &|msg| {
                let _ = writeln!(output::stderr(), "psiv-gate helpers: {msg}");
            },
        )?;
        // A preceding builder may already have published a current verifier.
        let (mut binaries, missing) = self.lookup()?;
        if !missing.is_empty() {
            self.build(&hold, &missing, &mut binaries)?;
        }
        Ok(binaries)
    }
}

fn run(args: &[String]) -> Result<()> {
    let mut stdout = output::stdout();
    if matches!(args, [flag] if matches!(flag.as_str(), "-h" | "--help")) {
        writeln!(stdout, "{USAGE}")?;
        return Ok(());
    }
    let binaries = Request::parse(args)?.provision()?;
    supervise::check_stop()?;
    writeln!(stdout, "{}", serde_json::to_string(&binaries)?)?;
    Ok(())
}

/// The binary installs supervision before any identity probe or build.
pub fn run_cli(args: &[String]) -> u8 {
    match run(args) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(output::stderr(), "psiv-gate helpers: {e}");
            2
        }
    }
}
