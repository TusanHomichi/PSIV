//! An external lock command must return the result from this invocation.
//! Another verifier can legitimately target the same explicit directory while
//! this one waits. Bind the worker's result to a unique request and the exact
//! bytes it published, without changing the persistent JSON format.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::tape::evidence::read_input;

pub(crate) const WORKER_REQUEST: &str = "PSIV_INTERNAL_WORKER_REQUEST";

pub(crate) struct WorkerReceipt<F> {
    path: PathBuf,
    passed: F,
}

struct Completion(PathBuf);

impl Drop for Completion {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn proof_path(receipt: &Path, request: &str) -> PathBuf {
    receipt.with_extension(format!("worker-{request}"))
}

fn absent(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "cannot inspect worker receipt {}: {error}",
            path.display()
        )),
        Ok(_) => Err(format!("worker receipt already exists: {}", path.display())),
    }
}

/// Keep the completion guard alive until the helper exits, including failed
/// or interrupted exits. The worker creates the proof only on success.
pub(super) struct PendingWorker<F> {
    receipt: WorkerReceipt<F>,
    proof: Completion,
}

impl<F: FnOnce(&serde_json::Value) -> bool> WorkerReceipt<F> {
    pub(crate) fn new(path: PathBuf, passed: F) -> Self {
        Self { path, passed }
    }

    pub(super) fn prepare(self, command: &mut Command) -> Result<PendingWorker<F>, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = std::process::id();
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let request = crate::sha256(format!("{id}-{time}-{sequence}").as_bytes());
        let proof = proof_path(&self.path, &request);
        absent(&self.path)?;
        absent(&proof)?;
        command.env(WORKER_REQUEST, request);
        Ok(PendingWorker {
            receipt: self,
            proof: Completion(proof),
        })
    }
}

impl<F: FnOnce(&serde_json::Value) -> bool> PendingWorker<F> {
    pub(super) fn verify(self) -> Result<(), String> {
        let path = &self.receipt.path;
        let bytes = read_input(path, "worker receipt")
            .map_err(|e| format!("missing or invalid worker receipt: {e}"))?;
        let proof = read_input(&self.proof.0, "worker completion")
            .map_err(|e| format!("missing worker completion: {e}"))?;
        if proof != crate::sha256(&bytes).as_bytes() {
            return Err(format!("worker receipt changed: {}", path.display()));
        }
        let report: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|e| format!("invalid worker receipt: {e}"))?;
        if report["interrupted"].is_null() && (self.receipt.passed)(&report) {
            Ok(())
        } else {
            Err(format!(
                "worker did not report success in {}",
                path.display()
            ))
        }
    }
}

/// Only a successful admitted command may acknowledge a request. The caller
/// supplies the receipt it actually used, never a path from the environment.
pub(crate) fn worker_exit(code: u8, receipt: impl FnOnce() -> Option<PathBuf>) -> u8 {
    if code != 0 {
        return code;
    }
    let Some(request) = std::env::var_os(WORKER_REQUEST) else {
        return code;
    };
    let acknowledge = || -> Result<(), String> {
        let request = request
            .to_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("invalid worker request")?;
        let receipt = receipt().ok_or("worker produced no receipt path")?;
        let bytes = read_input(&receipt, "worker receipt").map_err(|e| e.to_string())?;
        let mut file =
            File::create_new(proof_path(&receipt, request)).map_err(|e| e.to_string())?;
        file.write_all(crate::sha256(&bytes).as_bytes())
            .map_err(|e| e.to_string())
    };
    if let Err(error) = acknowledge() {
        let _ = writeln!(
            crate::output::stderr(),
            "cannot confirm worker receipt: {error}"
        );
        return 2;
    }
    code
}
