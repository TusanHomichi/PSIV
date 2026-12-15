//! Build only under a verified reservation. Keep test binaries in the
//! workspace target out of reach of helper cleanup and partial builds.

use super::{Binaries, Helper, Request, Result, current, is_executable, source_inputs};
use crate::cargo_artifacts::{self, Product};
use crate::reservation::Reservation;
use crate::supervise;
use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The verifier's build script can hash new source while Cargo links stale
/// objects if a retained target came from a checkout with newer timestamps.
/// Give identity-bearing builds fresh intermediates even with no binary left.
struct Objects(PathBuf);

impl Objects {
    fn new(workspace: &Path, root: &Path) -> io::Result<Self> {
        // Leave creation of a missing target and its cache tag to Cargo.
        let build = root.join("build");
        let parent = if workspace.is_dir() {
            workspace
        } else {
            &build
        };
        fs::create_dir_all(parent)?;
        for index in 0..128 {
            let path = parent.join(format!("helper-objects-{}-{index}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other(
            "cannot create a fresh helper build directory",
        ))
    }
}

impl Drop for Objects {
    fn drop(&mut self) {
        let _ = crate::cleanup::remove_tree(&self.0);
    }
}

impl Request {
    fn cargo(&self, hold: &Reservation, verb: &str, helpers: &[Helper]) -> Command {
        let mut cargo = Command::new("cargo");
        cargo
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .env("PSIV_HEAVY_LOCK", hold.path())
            .env("CARGO_TARGET_DIR", &self.target)
            .env_remove("CARGO_BUILD_BUILD_DIR")
            .arg(verb)
            .args(["--locked", "--manifest-path"])
            .arg(self.root.join("rust/Cargo.toml"))
            .arg("--target-dir")
            .arg(&self.target);
        hold.apply_env(&mut cargo);
        for helper in helpers {
            cargo.args(["-p", helper.package()]);
        }
        cargo
    }

    pub(super) fn build(
        &self,
        hold: &Reservation,
        missing: &[Helper],
        binaries: &mut Binaries,
    ) -> Result<()> {
        let identity = missing.contains(&Helper::Verifier);
        if identity && self.candidates().any(|path| path.is_file()) {
            let mut clean = self.cargo(hold, "clean", &[Helper::Verifier]);
            clean.stdout(std::io::stderr());
            let status = supervise::status(&mut clean)?;
            if !status.success() {
                return Err(format!("cannot clean stale verifier: cargo clean {status}").into());
            }
        }

        let objects = identity
            .then(|| Objects::new(&self.workspace, &self.root))
            .transpose()?;
        let mut cargo = self.cargo(hold, "build", missing);
        cargo.args(["--quiet", cargo_artifacts::REPORT_FLAG]);
        if let Some(dir) = &objects {
            cargo.env("CARGO_BUILD_BUILD_DIR", &dir.0);
        }
        let report = cargo_artifacts::capture(&self.root, &mut cargo)?;
        let status = supervise::status(&mut cargo)?;
        if !status.success() {
            return Err(format!("cannot build helpers: cargo build {status}").into());
        }

        let products: Vec<_> = missing
            .iter()
            .map(|&helper| Product::helper(helper.package(), helper.binary(), &self.target))
            .collect();
        let paths = cargo_artifacts::locate(report, &self.root, &products)?;
        for (&helper, path) in missing.iter().zip(paths) {
            if !is_executable(&path) {
                return Err(
                    format!("invalid built {} at {}", helper.binary(), path.display()).into(),
                );
            }
            if helper == Helper::Verifier && !current(&path, &source_inputs(&self.root)?)? {
                return Err("built verifier does not match its current source inputs".into());
            }
            binaries.insert(helper.key(), path);
        }
        Ok(())
    }
}
