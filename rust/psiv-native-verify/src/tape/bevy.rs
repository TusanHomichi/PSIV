//! CPU-only Bevy replay. This backend proves input timing, state and saves.
//! It has no editor, extension mapping, rendered capture or RSS contract.

mod evidence;
mod inputs;

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use same_file::Handle;
use serde::Serialize;

use super::TapeArgs;
use super::evidence::{FileIdentity, format_utc_iso};
use super::orchestrate::refuse;
use crate::certification::bevy::check_destination;
use crate::certification::orchestrate::{
    format_stop_signal, reap_descendants, signal_exit_code, stopped_signal,
};
use crate::certification::provenance::write_json_atomic;
use crate::driver::{DEFAULT_CANCEL_GRACE, DEFAULT_TIMEOUT_GRACE, DriverRun};
use evidence::{Evidence, Identity};
use inputs::Inputs;

pub(super) fn preflight(args: &TapeArgs, root: &Path, host: &Path) -> Result<(), String> {
    Inputs::read(args, root, host).map(drop)
}

struct Directory {
    path: PathBuf,
    owner: Handle,
}

impl Directory {
    fn create(path: PathBuf) -> Result<Self, String> {
        let io = |error| format!("cannot create private {}: {error}", path.display());
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        // Never silently adopt an existing output, even an empty directory.
        builder.create(&path).map_err(io)?;
        let owner = Handle::from_path(&path).map_err(io)?;
        Ok(Self { path, owner })
    }

    fn check(&self) -> Result<(), String> {
        let io = |error| format!("cannot inspect {}: {error}", self.path.display());
        let meta = fs::symlink_metadata(&self.path).map_err(io)?;
        if !meta.is_dir() || Handle::from_path(&self.path).map_err(io)? != self.owner {
            return Err(format!(
                "replay directory replaced: {}",
                self.path.display()
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o777 != 0o700 {
                return Err(format!(
                    "replay directory must have mode 0700: {}",
                    self.path.display()
                ));
            }
        }
        Ok(())
    }
}

struct Directories {
    out: Directory,
    native: Directory,
    saves: Directory,
    pack: PathBuf,
}

impl Directories {
    fn create(path: &Path, pack: &Path) -> Result<Self, String> {
        let parent = path.parent().ok_or("replay output must have a parent")?;
        fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        check_destination(path, pack).map_err(|e| e.to_string())?;
        let dirs = Self {
            out: Directory::create(path.to_owned())?,
            native: Directory::create(path.join("native"))?,
            saves: Directory::create(path.join("saves"))?,
            pack: pack.to_owned(),
        };
        dirs.check_all()?;
        Ok(dirs)
    }

    fn check_root(&self) -> Result<(), String> {
        check_destination(&self.out.path, &self.pack).map_err(|e| e.to_string())?;
        self.out.check()
    }

    fn check_all(&self) -> Result<(), String> {
        self.check_root()?;
        self.native.check()?;
        self.saves.check()
    }
}

#[derive(Serialize)]
struct Receipt<'a> {
    backend: &'static str,
    pass: bool,
    host_exit: Option<i32>,
    timed_out: bool,
    interrupted: Option<String>,
    started_at: Option<String>,
    ended_at: Option<String>,
    elapsed_s: Option<f64>,
    runtime_pack: &'a Path,
    inputs: &'a BTreeMap<String, FileIdentity>,
    request_sha256: String,
    identity_before: Identity,
    identity_after: Option<Identity>,
    evidence: Evidence,
    evidence_errors: Vec<String>,
}

impl Receipt<'_> {
    fn interrupt(&mut self, signal: u8) {
        self.interrupted = Some(format_stop_signal(signal));
        self.pass = false;
    }

    fn publish(&self, dirs: &Directories) -> Result<PathBuf, String> {
        dirs.check_root()?;
        let json = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        write_json_atomic(&dirs.out.path, "receipt.json", &(json + "\n"))
    }

    fn finish(mut self, dirs: &Directories) -> Result<u8, String> {
        if let Some(sig) = stopped_signal() {
            self.interrupt(sig);
        }
        // Restore privacy on our open handle if the host relaxed or
        // removed access. A mode change fails the run, but must not prevent
        // us from quarantining a host-supplied verdict. Never chmod a path
        // that could have been replaced while the host was running.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = dirs.out.owner.as_file();
            let permissions = file.metadata().map_err(|e| e.to_string())?.permissions();
            if permissions.mode() & 0o7777 != 0o700 {
                file.set_permissions(fs::Permissions::from_mode(0o700))
                    .map_err(|e| format!("cannot restore private receipt directory: {e}"))?;
                self.pass = false;
                self.evidence_errors
                    .push("receipt directory permissions changed".into());
            }
        }
        dirs.check_root()?;
        match fs::symlink_metadata(dirs.out.path.join("receipt.json")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("cannot inspect receipt: {error}")),
            Ok(_) => {
                // Only this verifier may publish the verdict. The output was
                // created exclusively for this run, so any pre-existing entry
                // came from the host. Move the entry itself, never its target.
                let mut sequence = 0u64;
                let quarantine = loop {
                    let path = dirs.out.path.join(format!("untrusted-{sequence}"));
                    match fs::create_dir(&path) {
                        Ok(()) => break path,
                        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => sequence += 1,
                        Err(err) => return Err(format!("cannot retain untrusted receipt: {err}")),
                    }
                };
                fs::rename(
                    dirs.out.path.join("receipt.json"),
                    quarantine.join("receipt.json"),
                )
                .map_err(|e| format!("cannot move untrusted receipt: {e}"))?;
                self.pass = false;
                self.evidence_errors
                    .push("host supplied a verifier receipt".to_owned());
            }
        }
        let path = self.publish(dirs)?;
        let mut out = crate::output::stdout();
        let verdict = if self.pass { "PASS" } else { "FAIL" };
        let _ = writeln!(out, "Bevy tape: {verdict} receipt={}", path.display());
        for error in &self.evidence_errors {
            let _ = writeln!(out, "  {error}");
        }
        let _ = out.flush();
        // stdout can block long after the child exited. Do not retain a
        // passing certificate for a signal received during publication.
        if let Some(sig) = stopped_signal() {
            if self.interrupted.is_none() {
                self.interrupt(sig);
                self.publish(dirs)?;
            }
            return Ok(signal_exit_code(sig));
        }
        Ok(u8::from(!self.pass))
    }
}

pub(super) fn run(
    args: &TapeArgs,
    root: &Path,
    host: &Path,
    mut env: BTreeMap<String, String>,
    cancel: Option<&AtomicBool>,
) -> u8 {
    let inputs = match Inputs::read(args, root, host) {
        Ok(inputs) => inputs,
        Err(error) => return refuse(&error),
    };
    let verifier = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => return refuse(&format!("cannot locate verifier: {error}")),
    };
    let before = match Identity::collect(root, &verifier, &inputs, &args.out) {
        Ok(identity) => identity,
        Err(error) => return refuse(&error),
    };
    if let Some(signal) = stopped_signal() {
        return signal_exit_code(signal);
    }
    env.retain(|key, _| {
        !key.starts_with("PSIV_")
            && !key.starts_with("WGPU_")
            && !matches!(key.as_str(), "DISPLAY" | "WAYLAND_DISPLAY" | "XAUTHORITY")
    });
    let dirs = match Directories::create(&args.out, &inputs.pack) {
        Ok(dirs) => dirs,
        Err(error) => return refuse(&error),
    };
    env.insert(
        "PSIV_RUNTIME_PACK".into(),
        inputs.pack.display().to_string(),
    );
    env.insert(
        "PSIV_SAVE_DIR".into(),
        dirs.saves.path.display().to_string(),
    );
    let driver = DriverRun {
        root,
        pdeathsig_self_exe: Some(&verifier),
        cancel,
        timeout: Duration::from_secs(args.timeout as u64),
        timeout_grace: DEFAULT_TIMEOUT_GRACE,
        cancel_grace: DEFAULT_CANCEL_GRACE,
    };
    let result = execute(&dirs, &inputs, before, driver, &env);
    reap_descendants();
    result.unwrap_or_else(|error| {
        let _ = writeln!(
            crate::output::stderr(),
            "cannot publish Bevy tape evidence: {error}"
        );
        stopped_signal().map_or(1, signal_exit_code)
    })
}

fn execute(
    dirs: &Directories,
    inputs: &Inputs,
    before: Identity,
    driver: DriverRun<'_>,
    env: &BTreeMap<String, String>,
) -> Result<u8, String> {
    let root = driver.root;
    let verifier = driver
        .pdeathsig_self_exe
        .ok_or("missing replay supervisor")?;
    let request = serde_json::to_string_pretty(&inputs.request).map_err(|e| e.to_string())? + "\n";
    let request_path = write_json_atomic(&dirs.out.path, "request.json", &request)?;
    let mut receipt = Receipt {
        backend: "bevy",
        pass: false,
        host_exit: None,
        timed_out: false,
        interrupted: None,
        started_at: None,
        ended_at: None,
        elapsed_s: None,
        runtime_pack: &inputs.pack,
        inputs: &inputs.files,
        request_sha256: crate::sha256(request.as_bytes()),
        identity_before: before,
        identity_after: None,
        evidence: Evidence::default(),
        evidence_errors: Vec::new(),
    };
    let errors = &mut receipt.evidence_errors;
    evidence::check_inputs(inputs, errors);
    if !errors.is_empty() {
        return receipt.finish(dirs);
    }
    dirs.check_all()?;
    let result = driver.run_program(
        inputs.host.as_os_str(),
        &[
            "--request".into(),
            request_path.into_os_string(),
            "--out".into(),
            dirs.native.path.as_os_str().to_owned(),
        ],
        env,
        &dirs.out.path.join("host.log"),
        |_| {},
    );
    match result {
        Err(error) => errors.push(error),
        Ok(run) => {
            receipt.host_exit = Some(run.exit_code());
            receipt.timed_out = run.status.is_none();
            receipt.interrupted = run.interrupted;
            receipt.started_at = Some(format_utc_iso(run.started_at));
            receipt.ended_at = Some(format_utc_iso(run.ended_at));
            receipt.elapsed_s = Some(run.elapsed.as_secs_f64());
            match run.status {
                Some(0) => {}
                Some(code) => errors.push(format!("host exited {code}")),
                None => errors.push("host timed out".to_owned()),
            }
        }
    }

    // DriverRun has reaped the process tree. Collect identities again before
    // opening the final report and reading the exact files it describes.
    match Identity::collect(root, verifier, inputs, &dirs.out.path) {
        Ok(after) => {
            receipt.identity_before.compare(&after, errors);
            receipt.identity_after = Some(after);
        }
        Err(error) => errors.push(format!("cannot verify replay identity: {error}")),
    }
    evidence::check_inputs(inputs, errors);
    if let Err(error) = receipt.evidence.verify(dirs, inputs, request.as_bytes()) {
        errors.push(error);
    }
    receipt.pass =
        errors.is_empty() && receipt.interrupted.is_none() && receipt.host_exit == Some(0);
    receipt.finish(dirs)
}
