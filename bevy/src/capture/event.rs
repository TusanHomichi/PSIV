//! Boot, render and seal event-driven live-plane observations.

use std::ffi::OsString;
use std::path::Path;

use bevy::prelude::App;
use kit_bevy_host::AdapterPolicy;
use psiv_frame::harness::{HarnessStepper, ShotSchedule};

use super::runner::{
    Readback, boot_capture_resource, encode_readback, serialize_receipt, with_live_planes,
};
use super::validate::{CaptureInputs, prepare_inputs};
use super::{CAPTURE_BACKEND, CAPTURE_PATH, CaptureEntryReceipt, CaptureReceipt};
use crate::isolation::{FreshFileTarget, path_utf8};
use crate::session_host::{PsivSessionResource, read_sim_clock};

/// Event probes start from the event fixture, never from a staged save.
pub(super) fn prepare_event(
    receipt: &Path,
    lookup: impl FnMut(&str) -> Option<OsString>,
    name: &str,
) -> Result<CaptureInputs, String> {
    let inputs = prepare_inputs(receipt, lookup)?;
    if inputs.seed.is_some() {
        return Err(format!("a source save conflicts with {name} capture"));
    }
    Ok(inputs)
}

#[derive(Default)]
pub(super) struct EventCaptures {
    entries: Vec<CaptureEntryReceipt>,
    readbacks: u64,
}

impl EventCaptures {
    /// Share a single GPU readback if two labels fall on the same frame.
    pub(super) fn draw<'a>(
        &mut self,
        app: &mut App,
        readback: &mut Readback<'_>,
        tick: u64,
        images: impl IntoIterator<Item = &'a FreshFileTarget>,
        state: &str,
    ) -> Result<(), String> {
        if app
            .world()
            .resource::<PsivSessionResource>()
            .presenter()
            .tick()
            != tick
        {
            return Err(format!("capture is not on the requested event tick {tick}"));
        }
        let clock = read_sim_clock(app.world());
        let pixels = readback(app)?;
        if read_sim_clock(app.world()) != clock {
            return Err(format!(
                "capture advanced the presentation clock at tick {tick}"
            ));
        }
        let (rgb_sha256, png) = encode_readback(&pixels)?;
        self.readbacks += 1;
        for image in images {
            image.write_atomic_new(&png)?;
            self.entries.push(CaptureEntryReceipt {
                tick,
                shot: path_utf8(image.path(), "event screenshot")?,
                state: Some(state.to_owned()),
                rgb_sha256: rgb_sha256.clone(),
            });
        }
        Ok(())
    }
}

pub(super) fn run_event(
    inputs: &CaptureInputs,
    capture: impl FnOnce(
        &mut HarnessStepper,
        &mut App,
        &mut Readback<'_>,
    ) -> Result<EventCaptures, String>,
) -> Result<CaptureReceipt, String> {
    let mut stepper = HarnessStepper::new(inputs.selectors.clone(), ShotSchedule::Unset);
    let resource = boot_capture_resource(
        inputs.boundary.pack().canonical(),
        &inputs.save_dir,
        &stepper,
        None,
    )?;
    let result = with_live_planes(resource, |app, adapter, readback| {
        adapter
            .verify(AdapterPolicy::SoftwareVulkan)
            .map_err(|e| e.to_string())?;
        let captures = capture(&mut stepper, app, readback)?;
        Ok(CaptureReceipt {
            backend: CAPTURE_BACKEND.to_owned(),
            path: CAPTURE_PATH.to_owned(),
            adapter,
            source_save: None,
            readbacks: captures.readbacks,
            captures: captures.entries,
        })
    })?;
    inputs.boundary.pack().verify_untouched()?;
    inputs
        .boundary
        .validate_private_empty_child_dir(&inputs.save_dir, "PSIV_SAVE_DIR")?;
    let bytes = serialize_receipt(inputs.receipt_target.path(), &result)?;
    inputs.receipt_target.write_atomic_new(&bytes)?;
    Ok(result)
}
