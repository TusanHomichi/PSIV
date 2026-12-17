//! Bevy replay proves input timing, state and saves. Requested screenshots
//! use live planes on software Vulkan. No Godot or RSS claims are made.

mod evidence;
mod graphics;
mod inputs;
pub(crate) mod presentations;

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use same_file::Handle;
use serde::{Deserialize, Serialize};

use super::TapeArgs;
use super::evidence::{FileIdentity, format_utc_iso};
use super::orchestrate::refuse;
use crate::certification::bevy::check_destination;
use crate::certification::orchestrate::{
    format_stop_signal, reap_descendants, signal_exit_code, stopped_signal,
};
use crate::certification::provenance::write_json_atomic;
use crate::driver::{DEFAULT_CANCEL_GRACE, DEFAULT_TIMEOUT_GRACE, DriverRun};
use crate::scan::Scan;
use evidence::Evidence;
pub(crate) use evidence::Identity;
use inputs::Inputs;

pub(crate) fn preflight(args: &TapeArgs, root: &Path, host: &Path) -> Result<(), String> {
    Inputs::read(args, root, host, Scan::UntilStop(None)).map(drop)
}

pub(crate) struct Directory {
    pub(crate) path: PathBuf,
    owner: Handle,
}

impl Directory {
    pub(crate) fn create(path: PathBuf) -> Result<Self, String> {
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

    fn open_existing(path: PathBuf) -> Result<Self, String> {
        // Remove a trailing slash or "/." before probing the final component.
        // On Unix either suffix otherwise follows a directory symlink.
        let path: PathBuf = path.components().collect();
        if !path
            .symlink_metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?
            .is_dir()
        {
            return Err(format!(
                "expected a real replay directory: {}",
                path.display()
            ));
        }
        let owner = Handle::from_path(&path).map_err(|e| e.to_string())?;
        let directory = Self { path, owner };
        directory.check()?;
        Ok(directory)
    }

    /// Restore access through the pinned handle, never through a path
    /// that a child might have redirected to another directory.
    pub(crate) fn restore_mode(&self) -> Result<bool, String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = self.owner.as_file();
            let permissions = file.metadata().map_err(|e| e.to_string())?.permissions();
            if permissions.mode() & 0o7777 != 0o700 {
                file.set_permissions(fs::Permissions::from_mode(0o700))
                    .map_err(|e| format!("cannot restore private receipt directory: {e}"))?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn check(&self) -> Result<(), String> {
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
            if meta.permissions().mode() & 0o7777 != 0o700 {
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    backend: String,
    pass: bool,
    host_exit: Option<i32>,
    timed_out: bool,
    interrupted: Option<String>,
    started_at: Option<String>,
    ended_at: Option<String>,
    elapsed_s: Option<f64>,
    runtime_pack: PathBuf,
    inputs: BTreeMap<String, FileIdentity>,
    request_sha256: String,
    identity_before: Identity,
    identity_after: Option<Identity>,
    evidence: Evidence,
    evidence_errors: Vec<String>,
}

impl Receipt {
    fn interrupt(&mut self, reason: String) {
        self.interrupted = Some(reason);
        self.pass = false;
    }

    fn publish(&self, dirs: &Directories) -> Result<PathBuf, String> {
        dirs.check_root()?;
        let json = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        write_json_atomic(&dirs.out.path, "receipt.json", &(json + "\n"))
    }

    fn finish(mut self, dirs: Directories, cancel: Option<&AtomicBool>) -> Result<Outcome, String> {
        if dirs.out.restore_mode()? {
            self.pass = false;
            self.evidence_errors
                .push("receipt directory permissions changed".into());
        }
        dirs.check_root()?;
        if crate::certification::provenance::quarantine_report(&dirs.out.path, "receipt.json")? {
            self.pass = false;
            self.evidence_errors
                .push("host supplied a verifier receipt".to_owned());
        }
        let path = crate::certification::provenance::publish_cancellable(
            &mut self,
            || crate::driver::interruption_reason(cancel),
            Self::interrupt,
            |receipt| receipt.publish(&dirs),
        )?;
        Ok(Outcome {
            dirs,
            receipt: self,
            path,
        })
    }
}

/// A completed worker run. Routes keep the directory handles and hashes
/// alive so later CONTINUE probes cannot silently alter an earlier one.
pub(crate) struct Outcome {
    dirs: Directories,
    receipt: Receipt,
    pub(crate) path: PathBuf,
}

impl Outcome {
    pub(crate) fn passed(&self) -> bool {
        self.receipt.pass
    }
    pub(crate) fn errors(&self) -> &[String] {
        &self.receipt.evidence_errors
    }
    pub(crate) fn interrupted(&self) -> Option<&str> {
        self.receipt.interrupted.as_deref()
    }
    pub(crate) fn report(&self) -> Option<&psiv_data::tape_replay::TapeReplayReport> {
        self.receipt.evidence.report.as_ref()
    }
    pub(crate) fn recorded(&self, name: &str) -> Option<&str> {
        self.receipt.evidence.sha(name)
    }
    pub(crate) fn input(&self, name: &str) -> Option<&str> {
        self.receipt.inputs.get(name).map(|id| id.sha256.as_str())
    }
    pub(crate) fn before(&self) -> &Identity {
        &self.receipt.identity_before
    }
    pub(crate) fn after(&self) -> Option<&Identity> {
        self.receipt.identity_after.as_ref()
    }

    pub(crate) fn recheck_path(&self, path: &Path, digest: &str, scan: Scan<'_>) -> bool {
        self.dirs.check_all().is_ok()
            && path.parent() == Some(&self.dirs.native.path)
            && scan
                .read_artifact(path, "checkpoint")
                .and_then(|bytes| scan.sha256_bytes(&bytes))
                .is_ok_and(|hash| hash == digest)
    }
    pub(crate) fn recheck(&self, scan: Scan<'_>) -> Result<(), String> {
        for (name, expected) in &self.receipt.inputs {
            let actual = scan.file_identity(Path::new(&expected.path))?;
            if actual != *expected {
                return Err(format!("{name} changed after replay"));
            }
        }
        self.receipt.evidence.recheck(&self.dirs, scan)?;
        let bytes = scan.read_artifact(&self.path, "tape receipt")?;
        let expected =
            serde_json::to_string_pretty(&self.receipt).map_err(|e| e.to_string())? + "\n";
        if bytes != expected.as_bytes() {
            return Err("tape receipt changed after verification".into());
        }
        Ok(())
    }

    fn withdraw(&mut self, reason: String) -> Result<(), String> {
        if self.receipt.interrupted.is_none() {
            self.receipt.interrupt(reason);
            self.receipt.publish(&self.dirs)?;
        }
        Ok(())
    }

    fn print(mut self) -> Result<u8, String> {
        let path = &self.path;
        let mut out = crate::output::stdout();
        let verdict = if self.receipt.pass { "PASS" } else { "FAIL" };
        let _ = writeln!(out, "Bevy tape: {verdict} receipt={}", path.display());
        for error in &self.receipt.evidence_errors {
            let _ = writeln!(out, "  {error}");
        }
        let _ = out.flush();
        // stdout can block long after the child exited. Do not retain a
        // passing certificate for a signal received during publication.
        if let Some(sig) = stopped_signal() {
            self.withdraw(format_stop_signal(sig))?;
            return Ok(signal_exit_code(sig));
        }
        Ok(u8::from(!self.receipt.pass))
    }
}

pub(super) fn run(
    args: &TapeArgs,
    root: &Path,
    host: &Path,
    env: BTreeMap<String, String>,
    cancel: Option<&AtomicBool>,
) -> u8 {
    let result = match replay(args, root, host, env, cancel, &args.out) {
        Ok(outcome) => outcome.print(),
        Err(super::TapeError::Validation(error)) => return refuse(&error),
        Err(error) => Err(error.to_string()),
    };
    result.unwrap_or_else(|error| {
        let _ = writeln!(
            crate::output::stderr(),
            "cannot publish Bevy tape evidence: {error}"
        );
        stopped_signal().map_or(1, signal_exit_code)
    })
}

/// The parent route already owns its reservation. Reuse the same supervisor
/// and receipt checks without recursing through command-line admission.
pub(crate) fn replay(
    args: &TapeArgs,
    root: &Path,
    host: &Path,
    mut env: BTreeMap<String, String>,
    cancel: Option<&AtomicBool>,
    run_output: &Path,
) -> Result<Outcome, super::TapeError> {
    use super::TapeError;
    let scan = Scan::UntilStop(cancel);
    scan.check().map_err(TapeError::Interrupted)?;
    let validation = |error| match crate::driver::interruption_reason(cancel) {
        Some(reason) => TapeError::Interrupted(reason),
        None => TapeError::Validation(error),
    };
    let inputs = Inputs::read(args, root, host, scan).map_err(validation)?;
    let verifier = std::env::current_exe()
        .map_err(|e| TapeError::Validation(format!("cannot locate verifier: {e}")))?;
    let before = Identity::collect(
        root,
        &verifier,
        &inputs.host,
        &inputs.pack,
        run_output,
        scan,
    )
    .map_err(validation)?;
    if let Some(reason) = crate::driver::interruption_reason(cancel) {
        return Err(TapeError::Interrupted(reason));
    }
    env.retain(|key, _| {
        !key.starts_with("PSIV_")
            && !key.starts_with("WGPU_")
            && !matches!(key.as_str(), "DISPLAY" | "WAYLAND_DISPLAY" | "XAUTHORITY")
    });
    let request = serde_json::to_string_pretty(&inputs.request)
        .map_err(|e| validation(e.to_string()))?
        + "\n";
    let request_sha256 = scan.sha256_bytes(request.as_bytes()).map_err(validation)?;
    let dirs = Directories::create(&args.out, &inputs.pack).map_err(TapeError::Validation)?;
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
    let result = execute(
        dirs,
        &inputs,
        before,
        (&request, request_sha256),
        driver,
        &env,
        run_output,
    );
    reap_descendants();
    let mut outcome = result.map_err(TapeError::Runtime)?;
    if let Some(reason) = crate::driver::interruption_reason(cancel) {
        outcome.withdraw(reason).map_err(TapeError::Runtime)?;
    }
    Ok(outcome)
}

fn execute(
    dirs: Directories,
    inputs: &Inputs,
    before: Identity,
    (request, request_sha256): (&str, String),
    driver: DriverRun<'_>,
    env: &BTreeMap<String, String>,
    run_output: &Path,
) -> Result<Outcome, String> {
    let root = driver.root;
    let cancel = driver.cancel;
    let scan = Scan::UntilStop(cancel);
    let verifier = driver
        .pdeathsig_self_exe
        .ok_or("missing replay supervisor")?;
    let request_path = write_json_atomic(&dirs.out.path, "request.json", request)?;
    let mut receipt = Receipt {
        backend: "bevy".into(),
        pass: false,
        host_exit: None,
        timed_out: false,
        interrupted: None,
        started_at: None,
        ended_at: None,
        elapsed_s: None,
        runtime_pack: inputs.pack.clone(),
        inputs: inputs.files.clone(),
        request_sha256,
        identity_before: before,
        identity_after: None,
        evidence: Evidence::default(),
        evidence_errors: Vec::new(),
    };
    let errors = &mut receipt.evidence_errors;
    evidence::check_inputs(inputs, errors, scan);
    if !errors.is_empty() {
        return receipt.finish(dirs, cancel);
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

    // The outer reservation allows only a bounded time to reap the host and
    // publish both receipts. A cancelled replay cannot certify any output.
    receipt.interrupted = receipt
        .interrupted
        .or_else(|| crate::driver::interruption_reason(cancel));
    if receipt.interrupted.is_some() {
        errors.push("replay interrupted before postflight verification".into());
        return receipt.finish(dirs, cancel);
    }
    // DriverRun has reaped the process tree. Collect identities again before
    // opening the final report and reading the exact files it describes.
    match Identity::collect(root, verifier, &inputs.host, &inputs.pack, run_output, scan) {
        Ok(after) => {
            receipt.identity_before.compare(&after, errors);
            receipt.identity_after = Some(after);
        }
        Err(error) => errors.push(format!("cannot verify replay identity: {error}")),
    }
    if let Some(reason) = crate::driver::interruption_reason(cancel) {
        receipt.interrupted = Some(reason);
        errors.push("replay interrupted during postflight verification".into());
        return receipt.finish(dirs, cancel);
    }
    evidence::check_inputs(inputs, errors, scan);
    if let Err(error) = receipt
        .evidence
        .verify(&dirs, inputs, request.as_bytes(), scan)
    {
        errors.push(error);
    }
    receipt.pass =
        errors.is_empty() && receipt.interrupted.is_none() && receipt.host_exit == Some(0);
    receipt.finish(dirs, cancel)
}
