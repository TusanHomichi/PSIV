//! Atomic publication of paused post-input observations.

use super::super::graphics::Readback;
use super::{RUNTIME_PACK_ENV, ReplayRequestPlan};
use crate::isolation::{PathBoundary, path_utf8, read_regular_non_symlink_bytes, sha256_hex};
use psiv_data::capture::{
    BEVY_BACKEND_NAME, BEVY_LIVE_PLANES_PATH, BevyAdapterReceipt, CaptureEntryReceipt,
    CaptureReceipt,
};
use psiv_data::tape_replay::ObservationOutcome;
use same_file::Handle;
use std::path::Path;

pub(super) struct Shots {
    boundary: PathBoundary,
    identity: Handle,
    report: String,
    receipt: CaptureReceipt<BevyAdapterReceipt>,
}

impl Shots {
    pub(super) fn start(plan: &ReplayRequestPlan, first: &Readback) -> Result<Self, String> {
        let out = &plan.out_boundary;
        out.verify_private_dir("--out")?;
        let dir = out.create_private_child_dir("observations")?;
        let boundary = PathBoundary::open_private_empty_dir(
            out.pack().clone(),
            &dir,
            "observations",
            RUNTIME_PACK_ENV,
        )?;
        let identity = Handle::from_path(&dir).map_err(|e| e.to_string())?;
        Ok(Self {
            boundary,
            identity,
            report: path_utf8(plan.native_json_target.path(), "report")?,
            receipt: CaptureReceipt {
                backend: BEVY_BACKEND_NAME.into(),
                path: BEVY_LIVE_PLANES_PATH.into(),
                adapter: first.adapter.clone(),
                source_save: None,
                captures: Vec::new(),
                readbacks: 0,
            },
        })
    }

    fn check(&self) -> Result<(), String> {
        self.boundary.verify_private_dir("observations")?;
        if Handle::from_path(self.boundary.dir()).map_err(|e| e.to_string())? != self.identity {
            return Err("observation directory replaced during replay".into());
        }
        Ok(())
    }

    pub(super) fn write(
        &mut self,
        row: &mut ObservationOutcome,
        tick: u64,
        pixels: &Readback,
    ) -> Result<(), String> {
        self.check()?;
        if pixels.adapter != self.receipt.adapter {
            return Err("software adapter changed during tape playback".into());
        }
        let path = self.boundary.dir().join(format!("{}.png", row.label));
        let target = self
            .boundary
            .validate_fresh_canonical_child(&path, "observation")?;
        let shot = path_utf8(target.path(), "observation")?;
        target.write_atomic_new(&pixels.png)?;
        if self
            .receipt
            .captures
            .last()
            .is_none_or(|last| last.tick != tick)
        {
            self.receipt.readbacks += 1;
        }
        self.receipt.captures.push(CaptureEntryReceipt {
            tick,
            shot: shot.clone(),
            state: Some(self.report.clone()),
            rgb_sha256: pixels.rgb_sha256.clone(),
        });
        row.capture = Some(shot);
        row.capture_file_sha256 = Some(sha256_hex(&pixels.png));
        Ok(())
    }

    pub(super) fn verify(&self, rows: &[ObservationOutcome]) -> Result<(), String> {
        self.check()?;
        for row in rows {
            let Some(shot) = &row.capture else {
                continue;
            };
            let bytes = read_regular_non_symlink_bytes(Path::new(shot), "observation")?;
            if row.capture_file_sha256.as_ref() != Some(&sha256_hex(&bytes)) {
                return Err(format!("capture changed before publication: {}", row.label));
            }
        }
        Ok(())
    }

    pub(super) fn into_receipt(self) -> CaptureReceipt<BevyAdapterReceipt> {
        self.receipt
    }
}
