//! Headless display and readback controls. The windowed client uses the
//! same session and update schedules without owning an offscreen driver.

use super::*;
use crate::bevy_host::{HostTelemetry, collect_telemetry};
use crate::live_planes::{
    LivePlanesSnapshot, live_plane_textures_are_clear, prepare_live_planes_driver,
    snapshot_live_planes, sync_live_planes_in_world,
};
use kit_bevy_host::{AdapterPolicy, AdapterReceipt, HeadlessConfig, OffscreenDriver};
use psiv_frame::presenter::TickToken;

/// Install the same cameras, sprites, and textures for keyboard and scheduled
/// input. The caller owns clock advancement and the timing of uploads.
pub(crate) fn display_app(
    resource: PsivSessionResource,
    display_path: DisplayPath,
) -> Result<App, String> {
    display_app_with_adapter(resource, display_path, AdapterPolicy::SoftwareVulkan)
}

fn display_app_with_adapter(
    resource: PsivSessionResource,
    display_path: DisplayPath,
    adapter: AdapterPolicy,
) -> Result<App, String> {
    build_display_app(resource, display_path, |app, width, height| {
        let config = HeadlessConfig {
            adapter,
            ..HeadlessConfig::software_vulkan(width, height)
        };
        crate::bevy_host::configure_headless_app(app, config).map_err(|e| e.to_string())
    })
}

/// Standalone headless Bevy 0.20.1 host driving one isolated PSIV `Session`.
pub struct PsivPreviewHost {
    app: App,
    driver: OffscreenDriver,
    paths: IsolatedPaths,
    display_path: DisplayPath,
    pending_gpu_render: bool,
}

impl PsivPreviewHost {
    /// Boots an isolated PSIV host on a fresh scratch directory using a verified
    /// software Vulkan adapter (no window, audio, or physical input device required).
    ///
    /// # Errors
    ///
    /// Returns an error if path isolation, pack loading, session boot, adapter
    /// verification, or offscreen pipeline preparation fails.
    pub fn new(config: BootConfig) -> Result<Self, String> {
        Self::with_adapter(config, AdapterPolicy::SoftwareVulkan)
    }

    /// Boots the same isolated host under an explicit adapter policy.
    /// Deterministic capture and certification keep their software Vulkan policy.
    ///
    /// # Errors
    ///
    /// Fails if boot or pipeline preparation fails, or the adapter fails the
    /// requested policy.
    pub fn with_adapter(config: BootConfig, adapter: AdapterPolicy) -> Result<Self, String> {
        let paths = IsolatedPaths::create_seeded(
            &config.pack_dir,
            &config.scratch_dir,
            config.seed_slot_0.as_deref(),
        )?;

        Self::from_paths(&config, paths, adapter)
    }

    pub(crate) fn from_paths(
        config: &BootConfig,
        paths: IsolatedPaths,
        adapter: AdapterPolicy,
    ) -> Result<Self, String> {
        Self::boot_display(config, paths, adapter, None, None)
    }

    // Only an explicit field-fixture driver boots directly onto the field under HarnessStepper.
    pub(crate) fn from_field_fixture(
        config: &BootConfig,
        paths: IsolatedPaths,
        stepper: HarnessStepper,
    ) -> Result<Self, String> {
        if config.start_at_title {
            return Err(
                "field fixture must boot directly onto the field (start_at_title=false)".into(),
            );
        }
        Self::boot_display(
            config,
            paths,
            AdapterPolicy::SoftwareVulkan,
            None,
            Some(stepper),
        )
    }

    // Only an explicit seeded fixture bypasses the initial Title menu.
    // The title after defeat still reads the isolated store via normal input.
    pub(crate) fn from_seeded_fixture(
        config: &BootConfig,
        paths: IsolatedPaths,
        slot: usize,
        stepper: HarnessStepper,
    ) -> Result<Self, String> {
        Self::boot_display(
            config,
            paths,
            AdapterPolicy::SoftwareVulkan,
            Some(slot),
            Some(stepper),
        )
    }

    fn boot_display(
        config: &BootConfig,
        paths: IsolatedPaths,
        adapter: AdapterPolicy,
        slot: Option<usize>,
        stepper: Option<HarnessStepper>,
    ) -> Result<Self, String> {
        let resource = PsivSessionResource::load_with_slot(config, &paths, slot, stepper.as_ref())?;
        let mut app = display_app_with_adapter(resource, config.display_path, adapter)?;
        if let Some(stepper) = stepper {
            app.insert_resource(HarnessStepperResource::new(stepper));
        }
        install_session_schedules(&mut app, config.display_path);

        let driver = OffscreenDriver::finish_app(&mut app).map_err(|e| e.to_string())?;
        let mut host = Self {
            app,
            driver,
            paths,
            display_path: config.display_path,
            pending_gpu_render: false,
        };
        host.sync_and_prepare()?;
        Ok(host)
    }

    #[must_use]
    pub fn display_path(&self) -> DisplayPath {
        self.display_path
    }

    #[must_use]
    pub fn live_planes_snapshot(&self) -> Option<LivePlanesSnapshot> {
        (self.display_path == DisplayPath::LivePlanes)
            .then(|| snapshot_live_planes(self.app.world()))
    }

    #[must_use]
    pub fn live_plane_textures_are_clear(&self) -> bool {
        self.display_path == DisplayPath::LivePlanes
            && live_plane_textures_are_clear(self.app.world())
    }

    #[must_use]
    pub fn paths(&self) -> &IsolatedPaths {
        &self.paths
    }

    #[must_use]
    pub fn adapter_receipt(&self) -> &AdapterReceipt {
        self.driver.adapter_receipt()
    }

    #[must_use]
    pub fn telemetry(&self) -> HostTelemetry {
        collect_telemetry(&self.app)
    }

    #[must_use]
    pub fn state(&self) -> &PsivSessionResource {
        self.app.world().resource::<PsivSessionResource>()
    }

    #[must_use]
    pub fn session(&self) -> &Session {
        self.state().session()
    }

    #[must_use]
    pub fn presenter(&self) -> &PresentationState {
        self.state().presenter()
    }

    #[must_use]
    pub fn clock(&self) -> SimClock {
        self.state().clock()
    }

    /// Invalidates warm [`RenderCaches`] (and shared live plane caches when on
    /// [`DisplayPath::LivePlanes`]) and marks both CPU and GPU frames dirty so
    /// the next draw re-composes cleanly from cold caches without ticking.
    pub fn invalidate_caches(&mut self) {
        self.app
            .world_mut()
            .resource_mut::<PsivSessionResource>()
            .invalidate_caches();
        if self.display_path == DisplayPath::LivePlanes {
            self.app
                .world_mut()
                .resource_mut::<LivePlanesResource>()
                .invalidate_all();
        }
        self.pending_gpu_render = true;
    }

    /// Updates render-time [`RenderOptions`] without advancing any clock or
    /// invalidating warm caches.
    pub fn set_render_options(&mut self, options: RenderOptions) {
        let changed = {
            let mut state = self.app.world_mut().resource_mut::<PsivSessionResource>();
            let changed = state.render_options() != options;
            state.set_render_options(options);
            changed
        };
        if changed {
            self.pending_gpu_render = true;
        }
    }

    /// Steps one frame through the full Bevy schedule (`PreUpdate` -> `FixedUpdate`
    /// -> `Update` -> `RenderApp`) using real `KeyboardInput` edges and uploads
    /// the rendered frame during `Update`.
    ///
    /// # Errors
    ///
    /// Fails closed if the offscreen driver is poisoned or required Bevy
    /// time/input resources are missing.
    pub fn step(&mut self, held: &[KeyCode]) -> Result<(), String> {
        self.step_with_defer(held, false)
    }

    /// Steps one frame through the same real Bevy schedule (`PreUpdate` ->
    /// `FixedUpdate` -> `Update` -> `RenderApp`) using real `KeyboardInput`
    /// edges while deferring software frame rendering/upload until the next
    /// [`Self::rgb24`] or [`Self::step`].
    ///
    /// # Errors
    ///
    /// Fails closed if the offscreen driver is poisoned or required Bevy
    /// time/input resources are missing.
    pub fn fast_step(&mut self, held: &[KeyCode]) -> Result<(), String> {
        self.step_with_defer(held, true)
    }

    /// Steps `count` frames with `held` via [`Self::fast_step`].
    ///
    /// # Errors
    ///
    /// Returns the first error reported by [`Self::fast_step`].
    pub fn fast_step_n(&mut self, held: &[KeyCode], count: usize) -> Result<(), String> {
        for _ in 0..count {
            self.fast_step(held)?;
        }
        Ok(())
    }

    fn step_with_defer(&mut self, held: &[KeyCode], defer_upload: bool) -> Result<(), String> {
        let prev_defer = {
            let mut res = self.app.world_mut().resource_mut::<PsivSessionResource>();
            std::mem::replace(&mut res.defer_upload, defer_upload)
        };
        if let Err(err) = self.driver.step(&mut self.app, held) {
            self.app
                .world_mut()
                .resource_mut::<PsivSessionResource>()
                .defer_upload = prev_defer;
            return Err(err.to_string());
        }
        if !defer_upload {
            self.pending_gpu_render = false;
        }
        Ok(())
    }

    /// Renders any dirty or stale frame via warm `Renderer::compose_frame`,
    /// uploads it to the nearest 320x224 Bevy texture, settles pipelines with
    /// zero fixed timesteps, and reads back RGB24 pixels from the GPU.
    ///
    /// # Errors
    ///
    /// Returns an error if the current mode or observation is refused by
    /// `Renderer::compose_frame`, if clocks drift during render preparation, or
    /// if GPU readback fails.
    pub fn rgb24(&mut self) -> Result<Vec<u8>, String> {
        let synced = self.sync_dirty_frame()?;
        let gate = ready_gate(self.display_path);
        let pixels = if synced || self.pending_gpu_render {
            self.driver
                .rerender_and_read_rgb24(&mut self.app, gate, read_sim_clock)
                .map_err(|e| e.to_string())?
        } else {
            self.driver
                .read_rgb24(&mut self.app, gate, read_sim_clock)
                .map_err(|e| e.to_string())?
        };
        self.pending_gpu_render = false;
        Ok(pixels)
    }

    /// Forces a genuine zero-fixed-step GPU render pass and reads back fresh
    /// RGB24 pixels without advancing any clock or re-uploading a clean
    /// software frame (while still syncing if dirty, invalidated, or stale).
    ///
    /// # Errors
    ///
    /// Returns an error if the current mode or observation is refused by
    /// `Renderer::compose_frame`, if clocks drift during re-render, or if GPU
    /// readback fails.
    pub fn rerender_rgb24(&mut self) -> Result<Vec<u8>, String> {
        let _ = self.sync_dirty_frame()?;
        let gate = ready_gate(self.display_path);
        let pixels = self
            .driver
            .rerender_and_read_rgb24(&mut self.app, gate, read_sim_clock)
            .map_err(|e| e.to_string())?;
        self.pending_gpu_render = false;
        Ok(pixels)
    }

    /// Forces a genuine zero-fixed-step warm re-sync, GPU render pass, and
    /// RGB24 readback without advancing any clock or invalidating warm caches.
    ///
    /// # Errors
    ///
    /// Returns an error if the current mode or observation is refused, if
    /// clocks drift during re-render, or if GPU readback fails.
    pub fn force_rerender_rgb24(&mut self) -> Result<Vec<u8>, String> {
        self.app
            .world_mut()
            .resource_mut::<PsivSessionResource>()
            .mark_frame_dirty();
        let _ = self.sync_dirty_frame()?;
        let gate = ready_gate(self.display_path);
        let pixels = self
            .driver
            .rerender_and_read_rgb24(&mut self.app, gate, read_sim_clock)
            .map_err(|e| e.to_string())?;
        self.pending_gpu_render = false;
        Ok(pixels)
    }

    /// Returns an independent cold `psiv_frame::Frame` produced through the
    /// same `Renderer::compose_frame` entry with fresh `RenderCaches::new`,
    /// without touching warm caches or advancing any clock.
    ///
    /// # Errors
    ///
    /// Returns an error if `Renderer::compose_frame` refuses the current state.
    pub fn software_frame(&self) -> Result<PixelFrame, String> {
        self.state().compose_expected_frame()
    }

    fn sync_and_prepare(&mut self) -> Result<(), String> {
        let _ = self.sync_dirty_frame()?;
        match self.display_path {
            DisplayPath::StrictCompose => self
                .driver
                .prepare(&mut self.app, frame_texture_ready, read_sim_clock)
                .map_err(|e| e.to_string())?,
            DisplayPath::LivePlanes => {
                prepare_live_planes_driver(&mut self.app, &mut self.driver)?;
            }
        }
        self.pending_gpu_render = false;
        Ok(())
    }

    fn sync_dirty_frame(&mut self) -> Result<bool, String> {
        if !self.state().needs_sync() {
            if let Some(err) = self.state().last_render_error() {
                return Err(err.to_owned());
            }
            return Ok(false);
        }
        let result = match self.display_path {
            DisplayPath::StrictCompose => {
                let world = self.app.world_mut();
                let frame_tex = world.resource::<FrameTexture>().clone();
                world.resource_scope(|world, mut state: Mut<PsivSessionResource>| {
                    let mut images = world.resource_mut::<Assets<Image>>();
                    sync_frame_into_assets(&mut state, &frame_tex, &mut images)
                })
            }
            DisplayPath::LivePlanes => sync_live_planes_in_world(self.app.world_mut()),
        };
        self.pending_gpu_render = true;
        if let Err(err) = result {
            self.driver.mark_dirty();
            return Err(err);
        }
        Ok(true)
    }

    /// Returns `true` when `FrameTexture`'s CPU backing buffer is completely
    /// cleared to opaque black (`[0, 0, 0, 255]`).
    #[must_use]
    pub(crate) fn frame_texture_is_black(&self) -> bool {
        let world = self.app.world();
        let handle = &world.resource::<FrameTexture>().image;
        let images = world.resource::<Assets<Image>>();
        images
            .get(handle)
            .and_then(|image| image.data.as_deref())
            .is_some_and(|data| {
                data.len() == WIDTH * HEIGHT * 4
                    && data
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|&px| px == [0, 0, 0, 255])
            })
    }

    /// Advances `Session` once without observing through `PresentationState` or
    /// flipping `frame_dirty`, for negative controls proving stale-observation
    /// detection fails closed.
    pub(crate) fn probe_unobserved_session_step(&mut self, pad: Pad) {
        let mut res = self.app.world_mut().resource_mut::<PsivSessionResource>();
        let _ = res.session.frame(pad);
    }

    /// Starts a presentation tick without observing a frame or flipping
    /// `frame_dirty`, for negative controls proving mid-tick refusal and recovery.
    pub(crate) fn probe_begin_mid_tick(&mut self) -> TickToken {
        let mut res = self.app.world_mut().resource_mut::<PsivSessionResource>();
        let state = &mut *res;
        let activity = state.session.activity();
        state.presenter.begin_tick(Some(activity))
    }

    /// Finishes an in-flight mid-tick started by [`Self::probe_begin_mid_tick`].
    pub(crate) fn probe_finish_mid_tick(&mut self, token: TickToken, pad: Pad) {
        let mut res = self.app.world_mut().resource_mut::<PsivSessionResource>();
        let state = &mut *res;
        let frame = state.session.frame(pad);
        let effects =
            state
                .presenter
                .observe_frame(token, &state.session, frame, &state.battle_assets);
        state.apply_step_effects(effects);
    }
}
