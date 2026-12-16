//! Observe MeetingRika on the actual Bevy session, including deferred draws.

use std::{
    ffi::{OsStr, OsString},
    fs,
    path::Path,
};

use bevy::prelude::App;
use psiv_frame::harness::{
    DebugVar, HarnessStepper, MEETING_RIKA_EVENT, MeetingRikaProbe, play_observation,
};
use serde_json::json;

use super::CaptureReceipt;
use super::event::{EventCaptures, prepare_event, run_event};
use super::runner::{Readback, step_capture};
use super::validate::CaptureInputs;
use crate::isolation::{FreshFileTarget, path_utf8};
use crate::live_planes::{snapshot_live_planes, sync_live_planes_in_world};
use crate::session_host::{PsivSessionResource, read_sim_clock};

pub(super) struct MeetingPlan {
    inputs: CaptureInputs,
    observations: FreshFileTarget,
}

fn reserved(name: &OsStr) -> bool {
    let name = name.as_encoded_bytes().to_ascii_lowercase();
    matches!(
        name.as_slice(),
        b"fixture.json" | b"holt-exit.png" | b"fixture-complete.png"
    ) || name
        .strip_prefix(b"dialogue-")
        .and_then(|s| s.strip_suffix(b".png"))
        .is_some_and(|s| s.len() >= 3 && s.iter().all(u8::is_ascii_digit))
}

impl MeetingPlan {
    pub(super) fn prepare(
        receipt: &Path,
        lookup: impl FnMut(&str) -> Option<OsString>,
    ) -> Result<Self, String> {
        let inputs = prepare_event(receipt, lookup, "meeting")?;
        let selectors = &inputs.selectors;
        if selectors.hex_u16(DebugVar::Event) != Some(MEETING_RIKA_EVENT) {
            return Err(format!(
                "meeting requires PSIV_DEBUG_EVENT={MEETING_RIKA_EVENT:#06x}"
            ));
        }
        for var in [DebugVar::AutocloseScene, DebugVar::RetailPace] {
            if !selectors.is_one(var) {
                return Err(format!("meeting requires {}=1", var.name()));
            }
        }
        for var in DebugVar::ALL {
            if selectors.present(var)
                && !matches!(
                    var,
                    DebugVar::Event
                        | DebugVar::AutocloseScene
                        | DebugVar::RetailPace
                        | DebugVar::Route
                        | DebugVar::SceneTicks
                )
            {
                return Err(format!("{} conflicts with meeting capture", var.name()));
            }
        }

        // Page count is discovered at runtime. Reserve the entire portable
        // output namespace before boot and revalidate each actual target.
        if receipt.file_name().is_some_and(reserved) {
            return Err(format!(
                "--receipt {} collides with meeting output",
                receipt.display()
            ));
        }
        let dir = inputs.boundary.dir();
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if reserved(&entry.file_name()) {
                return Err(format!(
                    "meeting output {} already exists",
                    entry.path().display()
                ));
            }
        }
        let observations = inputs
            .boundary
            .validate_fresh_canonical_child(&dir.join("fixture.json"), "meeting observations")?;
        Ok(Self {
            inputs,
            observations,
        })
    }

    fn capture(
        &self,
        stepper: &mut HarnessStepper,
        app: &mut App,
        readback: &mut Readback<'_>,
    ) -> Result<EventCaptures, String> {
        let mut probe = MeetingRikaProbe::default();
        let mut rows = Vec::new();
        let mut captures = EventCaptures::default();
        let state_path = path_utf8(self.observations.path(), "meeting observations")?;
        let mut pending = Vec::new();
        loop {
            step_capture(app, stepper, psiv_runtime::Pad::NEUTRAL)?;
            let tick = app
                .world()
                .resource::<PsivSessionResource>()
                .presenter()
                .tick();
            // The original observer sampled state at the start of physics
            // and deferred capture until the next frame_post_draw. Do not
            // skip observing this tick if it also supplies a deferred image.
            if !pending.is_empty() {
                captures.draw(app, readback, tick, &pending, &state_path)?;
                pending.clear();
            }
            if probe.complete() {
                break;
            }
            let resource = app.world().resource::<PsivSessionResource>();
            let labels = probe.observe(resource.session(), resource.presenter())?;
            if labels.is_empty() {
                continue;
            }

            let clock = read_sim_clock(app.world());
            sync_live_planes_in_world(app.world_mut())?;
            if read_sim_clock(app.world()) != clock {
                return Err(format!(
                    "meeting observation advanced the clock at tick {tick}"
                ));
            }
            let planes = snapshot_live_planes(app.world());
            let resource = app.world().resource::<PsivSessionResource>();
            let state = play_observation(
                resource.session(),
                resource.presenter(),
                planes.poison_flash_visible,
                planes.text_visible,
                None,
            )
            .ok_or_else(|| format!("no synced field observation at tick {tick}"))?;
            for name in labels {
                let path = self.inputs.boundary.dir().join(format!("{name}.png"));
                pending.push(
                    self.inputs
                        .boundary
                        .validate_fresh_canonical_child(&path, "meeting screenshot")?,
                );
                rows.push(json!({"name": name, "state": state}));
            }
        }
        let fixture = json!({"complete": true, "fixture": true, "checkpoints": rows});
        let bytes = serde_json::to_vec_pretty(&fixture).map_err(|error| error.to_string())?;
        self.observations.write_atomic_new(&bytes)?;
        Ok(captures)
    }
}

/// Capture the isolated meeting without directing the player or reading a save.
///
/// # Errors
///
/// Refuses conflicting selectors or occupied destinations before boot. A
/// missing page sequence, Holt exit or join flag prevents a final receipt.
pub fn run_meeting_rika_from_env(receipt: &Path) -> Result<CaptureReceipt, String> {
    let plan = MeetingPlan::prepare(receipt, |name| std::env::var_os(name))?;
    run_event(&plan.inputs, |stepper, app, readback| {
        plan.capture(stepper, app, readback)
    })
}
