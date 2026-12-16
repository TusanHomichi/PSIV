//! Capture the ending at completed presentation ticks. Scheduled captures
//! keep their separate pre-step clock.

use std::ffi::OsString;
use std::path::Path;

use bevy::prelude::App;
use kit_bevy_host::{AdapterPolicy, AdapterReceipt};
use psiv_frame::harness::{DebugVar, ENDING_EVENT, EndingProbe, HarnessStepper, ShotSchedule};
use psiv_frame::{HEIGHT, WIDTH};

use super::runner::{
    Readback, boot_capture_resource, encode_readback, serialize_receipt, step_capture,
    with_live_planes,
};
use super::validate::{CaptureInputs, output_key, prepare_inputs};
use super::{CAPTURE_BACKEND, CAPTURE_PATH, CaptureEntryReceipt, CaptureReceipt};
use crate::isolation::{FreshFileTarget, path_utf8};
use crate::session_host::{PsivSessionResource, read_sim_clock};

pub(super) struct EndingPlan {
    inputs: CaptureInputs,
    images: Vec<(&'static str, FreshFileTarget)>,
    observations: FreshFileTarget,
}

impl EndingPlan {
    pub(super) fn prepare(
        receipt: &Path,
        probe: &EndingProbe,
        lookup: impl FnMut(&str) -> Option<OsString>,
    ) -> Result<Self, String> {
        let inputs = prepare_inputs(receipt, lookup)?;
        if inputs.seed.is_some() {
            return Err("a source save conflicts with ending capture".into());
        }
        if inputs.selectors.hex_u16(DebugVar::Event) != Some(ENDING_EVENT) {
            return Err(format!(
                "ending capture requires PSIV_DEBUG_EVENT={ENDING_EVENT:#06x}"
            ));
        }
        // Keep the entry tick, pad and game state independent of ambient
        // debug selectors. Only the two read-only trace flags are optional.
        for var in DebugVar::ALL {
            if inputs.selectors.present(var)
                && !matches!(
                    var,
                    DebugVar::Event | DebugVar::Route | DebugVar::SceneTicks
                )
            {
                return Err(format!("{} conflicts with ending capture", var.name()));
            }
        }
        let receipt_key = output_key(inputs.receipt_target.path());
        let target = |name: &str| {
            let path = inputs.boundary.dir().join(name);
            if output_key(&path) == receipt_key {
                return Err(format!("ending output {name} collides with --receipt"));
            }
            inputs
                .boundary
                .validate_fresh_canonical_child(&path, "ending output")
        };
        let observations = target("captures.json")?;
        let images = probe
            .labels()
            .into_iter()
            .map(|label| Ok((label, target(&format!("{label}.png"))?)))
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self {
            inputs,
            images,
            observations,
        })
    }

    fn capture(
        &self,
        probe: &mut EndingProbe,
        stepper: &mut HarnessStepper,
        app: &mut App,
        adapter: AdapterReceipt,
        readback: &mut Readback<'_>,
    ) -> Result<CaptureReceipt, String> {
        adapter
            .verify(AdapterPolicy::SoftwareVulkan)
            .map_err(|e| e.to_string())?;
        let mut rows = Vec::with_capacity(self.images.len());
        let mut captures = Vec::with_capacity(self.images.len());
        let state_path = path_utf8(self.observations.path(), "ending observations")?;
        for (label, image) in &self.images {
            let sample = loop {
                step_capture(app, stepper, psiv_runtime::Pad::NEUTRAL)?;
                let resource = app.world().resource::<PsivSessionResource>();
                if let Some(sample) = probe.observe(resource.session(), resource.presenter())? {
                    break sample;
                }
            };
            if sample.label() != *label {
                return Err(format!(
                    "unexpected ending phase {}, expected {label}",
                    sample.label()
                ));
            }
            let clock = read_sim_clock(app.world());
            let pixels = readback(app)?;
            if read_sim_clock(app.world()) != clock {
                return Err(format!(
                    "ending capture {label} advanced the presentation clock"
                ));
            }
            let (rgb_sha256, png) = encode_readback(&pixels)?;
            image.write_atomic_new(&png)?;
            rows.push(sample.row([WIDTH as u32, HEIGHT as u32]));
            captures.push(CaptureEntryReceipt {
                tick: sample.tick,
                shot: path_utf8(image.path(), "ending screenshot")?,
                state: Some(state_path.clone()),
                rgb_sha256,
            });
        }
        if !probe.complete() {
            return Err("ending capture finished before its final phase".to_owned());
        }
        let json = serde_json::to_vec_pretty(&rows).map_err(|error| error.to_string())?;
        self.observations.write_atomic_new(&json)?;
        Ok(CaptureReceipt {
            source_save: None,
            backend: CAPTURE_BACKEND.to_owned(),
            path: CAPTURE_PATH.to_owned(),
            adapter,
            readbacks: captures.len() as u64,
            captures,
        })
    }
}

/// Render a staff or credits sequence on the same live-plane GPU path as
/// scheduled captures. Publish the completion receipt last.
///
/// # Errors
///
/// Refuses conflicting selectors or occupied destinations before boot, and
/// fails without publishing a receipt on incomplete or drifting sequences.
pub fn run_ending_capture_from_env(
    receipt: &Path,
    mut probe: EndingProbe,
) -> Result<CaptureReceipt, String> {
    let plan = EndingPlan::prepare(receipt, &probe, |key| std::env::var_os(key))?;
    let inputs = &plan.inputs;
    let mut stepper = HarnessStepper::new(inputs.selectors.clone(), ShotSchedule::Unset);
    let resource = boot_capture_resource(
        inputs.boundary.pack().canonical(),
        &inputs.save_dir,
        &stepper,
        None,
    )?;
    let result = with_live_planes(resource, |app, adapter, readback| {
        plan.capture(&mut probe, &mut stepper, app, adapter, readback)
    })?;
    inputs.boundary.pack().verify_untouched()?;
    inputs
        .boundary
        .validate_private_empty_child_dir(&inputs.save_dir, "PSIV_SAVE_DIR")?;
    let bytes = serialize_receipt(inputs.receipt_target.path(), &result)?;
    inputs.receipt_target.write_atomic_new(&bytes)?;
    Ok(result)
}
