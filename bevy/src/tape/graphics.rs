//! Optional live-planes display for completed gameplay frames. The input
//! app owns the only stepper, including while the display borrows its session.

use std::collections::BTreeSet;

use bevy::prelude::App;
use kit_bevy_host::{AdapterPolicy, OffscreenDriver};
use psiv_data::capture::BevyAdapterReceipt;
use psiv_data::tape_replay::ObservationRequest;
use psiv_frame::{HEIGHT, WIDTH};

use crate::bevy_host::{HostTelemetry, collect_telemetry};
use crate::controls::assert_flat_telemetry;
use crate::isolation::sha256_hex;
use crate::live_planes::{
    live_plane_textures_ready, prepare_live_planes_driver, sync_live_planes_in_world,
};
use crate::session_host::{DisplayPath, PsivSessionResource, display_app, read_sim_clock};

pub(super) struct Readback {
    pub(super) adapter: BevyAdapterReceipt,
    pub(super) png: Vec<u8>,
    pub(super) rgb_sha256: String,
}

pub(super) struct Display {
    app: App,
    driver: OffscreenDriver,
    adapter: BevyAdapterReceipt,
    base: HostTelemetry,
    frames: BTreeSet<u64>,
}

impl Display {
    pub(super) fn prepare(
        input: &mut App,
        observations: &[ObservationRequest],
    ) -> Result<Option<Box<Self>>, String> {
        let frames: BTreeSet<_> = observations
            .iter()
            .filter(|o| o.capture == Some(true))
            .map(|o| o.frame)
            .collect();
        if frames.is_empty() {
            return Ok(None);
        }
        Self::prepare_live_planes(input, frames).map(Some)
    }

    #[inline(never)]
    fn prepare_live_planes(input: &mut App, frames: BTreeSet<u64>) -> Result<Box<Self>, String> {
        let diagnostics = input
            .world()
            .get_resource::<PsivSessionResource>()
            .ok_or_else(|| "tape display lost the replay session".to_owned())?
            .battle_art_diagnostics();
        if !diagnostics.is_empty() {
            return Err(diagnostics.join("; "));
        }
        let session = take_session(input)?;
        // Warm up the live planes at title boot, with no simulation systems
        // installed. Later renders run only for distinct requested frames.
        let mut app = display_app(session, DisplayPath::LivePlanes)?;
        match Self::finish_live_planes(&mut app) {
            Ok((driver, adapter, base)) => {
                input.insert_resource(take_session(&mut app)?);
                Ok(Box::new(Self {
                    app,
                    driver,
                    adapter,
                    base,
                    frames,
                }))
            }
            Err(err) => {
                if let Ok(session) = take_session(&mut app) {
                    input.insert_resource(session);
                }
                Err(err)
            }
        }
    }

    fn finish_live_planes(
        app: &mut App,
    ) -> Result<(OffscreenDriver, BevyAdapterReceipt, HostTelemetry), String> {
        let clock = read_sim_clock(app.world());
        let mut driver = OffscreenDriver::finish_app(app).map_err(|e| e.to_string())?;
        prepare_live_planes_driver(app, &mut driver)?;
        if clock != read_sim_clock(app.world()) {
            return Err("display preparation advanced the tape clock".into());
        }
        let receipt = driver.adapter_receipt();
        receipt
            .verify(AdapterPolicy::SoftwareVulkan)
            .map_err(|e| e.to_string())?;
        let adapter: BevyAdapterReceipt = serde_json::to_value(receipt)
            .and_then(serde_json::from_value)
            .map_err(|e| format!("invalid software adapter receipt: {e}"))?;
        adapter.validate_software_vulkan()?;
        let base = collect_telemetry(app);
        Ok((driver, adapter, base))
    }

    pub(super) fn read_at(
        &mut self,
        input: &mut App,
        frame: u64,
    ) -> Result<Option<Readback>, String> {
        if !self.frames.remove(&frame) {
            return Ok(None);
        }
        let clock = read_sim_clock(input.world());
        self.app.insert_resource(take_session(input)?);
        let result = self.read_pixels();
        // Return the same session even on a failed upload or readback. The
        // sequencer also verifies its pad, step stamp and SAVE counters.
        input.insert_resource(take_session(&mut self.app)?);
        if clock != read_sim_clock(input.world()) {
            return Err(format!("display advanced the clock at frame {frame}"));
        }
        result.map(Some)
    }

    fn read_pixels(&mut self) -> Result<Readback, String> {
        sync_live_planes_in_world(self.app.world_mut())?;
        let rgb = self
            .driver
            .rerender_and_read_rgb24(&mut self.app, live_plane_textures_ready, read_sim_clock)
            .map_err(|e| e.to_string())?;
        assert_flat_telemetry(self.base, collect_telemetry(&self.app))?;
        let png = psiv_pack::png::encode_rgb(WIDTH as u32, HEIGHT as u32, &rgb)
            .map_err(|e| format!("cannot encode observation: {e}"))?;
        Ok(Readback {
            adapter: self.adapter.clone(),
            png,
            rgb_sha256: sha256_hex(&rgb),
        })
    }
}

fn take_session(app: &mut App) -> Result<PsivSessionResource, String> {
    app.world_mut()
        .remove_resource::<PsivSessionResource>()
        .ok_or_else(|| "tape display lost the replay session".to_owned())
}
