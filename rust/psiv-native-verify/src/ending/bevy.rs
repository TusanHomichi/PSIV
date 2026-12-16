//! Phase-driven ending capture over the same live planes, adapter and RGB24
//! contract as scheduled Bevy verification.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use psiv_data::capture::DEFAULT_EVENT_FRAME;
use psiv_data::ending::{CREDITS_DEADLINE, STAFF_DEADLINE};
use same_file::Handle;
use serde_json::{Value, json};

use super::runner::{EndingError, EndingRunConfig, require_fresh_outputs};
use crate::certification::bevy::{self, ReceiptClaim};
use crate::certification::orchestrate::reap_descendants;
use crate::certification::provenance::quarantine_report;
use crate::driver::interruption_reason;
use crate::ending_shared::{Ending, Frame};
use crate::scan::Scan;
use crate::tape::evidence::PackFingerprint;

#[derive(Debug, Clone)]
pub(super) struct BevyHost {
    pub(super) program: PathBuf,
    pub(super) pack: PathBuf,
}

impl BevyHost {
    pub(super) fn resolve(
        root: &Path,
        explicit: Option<&Path>,
        env: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        Ok(Self {
            program: bevy::resolve_bevy_host(explicit, env)?,
            pack: bevy::resolve_runtime_pack(root)?,
        })
    }
}

/// Keep the output claim alive through the final receipt rename. Oracle and
/// comparison helpers run in between and can also create or change files.
pub(super) struct BevyLaunch<'a> {
    host: &'a BevyHost,
    scan: Scan<'a>,
    program_sha: String,
    pack: PackFingerprint,
    claim: ReceiptClaim,
    published: Cell<bool>,
}

fn fail(error: impl std::fmt::Display) -> EndingError {
    EndingError::Runtime(error.to_string())
}

// A stopped read is an interrupted run, not a drift or corrupt-file verdict.
fn scanned<T, E: std::fmt::Display>(
    scan: Scan<'_>,
    result: Result<T, E>,
) -> Result<T, EndingError> {
    scan.check().map_err(EndingError::Interrupted)?;
    result.map_err(fail)
}

impl Drop for BevyLaunch<'_> {
    fn drop(&mut self) {
        if !self.published.get() && self.claim.check_root().is_ok() {
            let _ = quarantine_report(self.claim.path(), "receipt.json");
        }
    }
}

impl<'a> BevyLaunch<'a> {
    pub(super) fn prepare(
        host: &'a BevyHost,
        dir: &Path,
        scan: Scan<'a>,
    ) -> Result<Self, EndingError> {
        let program_sha = scanned(scan, scan.sha256_file(&host.program))?;
        let pack = scanned(scan, scan.pack_fingerprint(&host.pack))?;
        let dir = bevy::receipt_directory(dir, &host.pack).map_err(fail)?;
        let claim = ReceiptClaim::acquire(&dir).map_err(fail)?;
        Ok(Self {
            host,
            scan,
            program_sha,
            pack,
            claim,
            published: Cell::new(false),
        })
    }

    fn check(&self) -> Result<(), EndingError> {
        self.claim.check().map_err(fail)?;
        let dir = self.claim.path();
        for name in ["receipt.json", "comparisons.json"] {
            if quarantine_report(dir, name).map_err(fail)? {
                return Err(fail(format!(
                    "untrusted {name} appeared in {}",
                    dir.display()
                )));
            }
        }
        if scanned(self.scan, self.scan.sha256_file(&self.host.program))? != self.program_sha
            || scanned(self.scan, self.scan.pack_fingerprint(&self.host.pack))? != self.pack
        {
            return Err(fail(
                "Bevy host or runtime pack changed during ending verification",
            ));
        }
        Ok(())
    }

    pub(super) fn run<P: Frame>(
        self,
        ending: &Ending<'_, P>,
        config: &EndingRunConfig,
    ) -> Result<Box<LiveEvidence<'a>>, EndingError> {
        self.check()?;
        let dir = self.claim.path();
        require_fresh_outputs(ending, dir)?;
        let receipt = dir.join("bevy.json");
        match fs::symlink_metadata(&receipt) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(fail(e)),
            Ok(_) => return Err(fail("Bevy host receipt already exists")),
        }
        let saves = dir.join("saves");
        bevy::prepare_private_fresh_saves_dir(&saves, ending.kind).map_err(fail)?;
        let saves_handle = Handle::from_path(&saves).map_err(fail)?;
        let mut env =
            bevy::live_planes_env(&config.inherited_env, &saves, &self.host.pack).map_err(fail)?;
        for (key, value) in [
            ("PSIV_DEBUG_EVENT", "0x8021"),
            ("PSIV_DEBUG_ROUTE", "1"),
            ("PSIV_DEBUG_SCENE_TICKS", "1"),
        ] {
            env.insert(key.into(), value.into());
        }
        let log = dir.join("native.log");
        let exec = config.driver().run_program(
            self.host.program.as_os_str(),
            &[
                "--ending".into(),
                ending.kind.into(),
                "--receipt".into(),
                receipt.into_os_string(),
            ],
            &env,
            &log,
            |_| {},
        );
        reap_descendants();
        let interrupted = exec
            .as_ref()
            .ok()
            .and_then(|e| e.interrupted.clone())
            .or_else(|| interruption_reason(config.cancel.as_deref()));
        if let Some(reason) = interrupted {
            return Err(EndingError::Interrupted(reason));
        }
        config.check_exit(&exec.map_err(fail)?, &log)?;
        self.check()?;
        let artifacts = Artifacts::read(ending, dir, &saves_handle, self.scan)?;
        let provenance = json!({
            "host": self.host.program,
            "host_sha256": self.program_sha,
            "runtime_pack": self.host.pack,
            "pack_manifest_sha256": self.pack.manifest_sha256,
            "pack_files_sha256": scanned(self.scan, self.scan.sha256_bytes(&serde_json::to_vec(&self.pack.entries).map_err(fail)?))?,
            "adapter": artifacts.host.adapter,
            "path": artifacts.host.path,
            "readbacks": artifacts.host.readbacks,
            "receipt": dir.join("bevy.json"),
            "receipt_sha256": artifacts.receipt_sha,
            "captures_sha256": artifacts.captures_sha,
        });
        Ok(Box::new(LiveEvidence {
            launch: self,
            saves_handle,
            rows: artifacts.rows,
            receipt_sha: artifacts.receipt_sha,
            captures_sha: artifacts.captures_sha,
            digests: artifacts.digests,
            provenance,
        }))
    }
}

struct Artifacts {
    host: bevy::BevyHostReceipt,
    rows: Value,
    receipt_sha: String,
    captures_sha: String,
    digests: Vec<String>,
}

impl Artifacts {
    fn read<P: Frame>(
        ending: &Ending<'_, P>,
        dir: &Path,
        saves_handle: &Handle,
        scan: Scan<'_>,
    ) -> Result<Self, EndingError> {
        let saves = dir.join("saves");
        let meta = fs::symlink_metadata(&saves).map_err(fail)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o7777 != 0o700 {
                return Err(fail("ending save directory must remain private (0700)"));
            }
        }
        if !meta.is_dir()
            || &Handle::from_path(&saves).map_err(fail)? != saves_handle
            || fs::read_dir(&saves).map_err(fail)?.next().is_some()
        {
            return Err(fail("ending save directory changed during capture"));
        }
        let state = dir.join("captures.json");
        let receipt = scanned(
            scan,
            scan.read_artifact(&dir.join("bevy.json"), "Bevy ending receipt"),
        )?;
        let captures = scanned(scan, scan.read_artifact(&state, "ending observations"))?;
        let host = scanned(scan, bevy::read_host_receipt(&receipt, scan))?;
        let rows: Value = kit_diag::from_str(std::str::from_utf8(&captures).map_err(fail)?)
            .map_err(|error| fail(error.message))?;
        ending.check_viewport(&rows, [320, 224]).map_err(fail)?;
        if host.captures.len() != ending.pairs.len() || host.readbacks != ending.pairs.len() as u64
        {
            return Err(fail("expected one live readback for every ending phase"));
        }
        let deadline = match super::EndingScene::parse(ending.kind).map_err(fail)? {
            super::EndingScene::Staff => STAFF_DEADLINE,
            super::EndingScene::Credits => CREDITS_DEADLINE,
        };
        let mut digests = Vec::with_capacity(ending.pairs.len());
        for (i, (pair, capture)) in ending.pairs.iter().zip(&host.captures).enumerate() {
            let shot = dir.join(format!("{}.png", pair.label()));
            if rows[i]["tick"].as_u64() != Some(capture.tick)
                || !(DEFAULT_EVENT_FRAME..=deadline).contains(&capture.tick)
                || shot.to_str() != Some(capture.shot.as_str())
                || state.to_str() != capture.state.as_deref()
            {
                return Err(fail(format!(
                    "Bevy capture disagrees with {} phase at tick {}",
                    pair.label(),
                    capture.tick
                )));
            }
            digests.push(scanned(
                scan,
                bevy::checked_shot(&shot, &capture.rgb_sha256, capture.tick, scan),
            )?);
        }
        Ok(Self {
            host,
            rows,
            receipt_sha: scanned(scan, scan.sha256_bytes(&receipt))?,
            captures_sha: scanned(scan, scan.sha256_bytes(&captures))?,
            digests,
        })
    }
}

pub(super) struct LiveEvidence<'a> {
    launch: BevyLaunch<'a>,
    saves_handle: Handle,
    pub(super) rows: Value,
    receipt_sha: String,
    captures_sha: String,
    digests: Vec<String>,
    pub(super) provenance: Value,
}

impl LiveEvidence<'_> {
    pub(super) fn recheck<P: Frame>(
        &self,
        ending: &Ending<'_, P>,
        compared: &[String],
    ) -> Result<(), EndingError> {
        self.launch.check()?;
        let current = Artifacts::read(
            ending,
            self.launch.claim.path(),
            &self.saves_handle,
            self.launch.scan,
        )?;
        if current.receipt_sha != self.receipt_sha
            || current.captures_sha != self.captures_sha
            || current.digests != self.digests
            || current.digests != compared
        {
            return Err(fail(
                "Bevy ending artifacts changed between launch and comparison",
            ));
        }
        Ok(())
    }

    pub(super) fn check_destination(&self) -> Result<(), EndingError> {
        self.launch.claim.check().map_err(fail)
    }

    pub(super) fn mark_published(&self) {
        self.launch.published.set(true);
    }
}
