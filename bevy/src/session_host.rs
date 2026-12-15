//! Thin PSIV Bevy 0.20.1 development host over `psiv-runtime::Session`,
//! `psiv-frame::presenter::PresentationState`, `RenderCaches`, and
//! `psiv-frame::software::Renderer::compose_frame`.
//!
//! No game logic, mode dispatch, or rasterization is duplicated here:
//! - every simulation step passes an 8-bit `Pad` derived from real Bevy
//!   `KeyboardInput` edges through `PresentationState::step` (`begin_tick` ->
//!   `Session::frame(pad)` -> `observe_frame`), sharing `psiv-godot`'s
//!   engine-free presentation observer and typed `HostEffects`,
//! - both cold independent expected frames (`compose_expected_frame`) and warm
//!   GPU-uploaded textures (`compose_warm_frame`) enter the exact same
//!   `Renderer::compose_frame` entry over immutable `&PresentationState`
//!   borrows without cloning or advancing any simulation or presentation clock,
//! - warm `RenderCaches` persist across real, skipped, repeated, and forced
//!   zero-tick warm renders, and are invalidated immediately on errors,
//!   title restores, or explicit invalidation requests,
//! - unsupported or stale states (such as Battle without a mounted stage,
//!   Game Over, mid-tick draws, or unobserved session advances) surface
//!   `psiv_frame::software::Unsupported` verbatim, invalidate warm caches, and
//!   clear `FrameTexture` without leaving stale pixels visible.

mod offscreen;
#[cfg(test)]
mod tests;

pub use offscreen::PsivPreviewHost;

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Mutex;

use bevy::prelude::*;
use kit_bevy_host::{
    HeadlessConfig, clear_rgba8_image, configure_headless_app, gpu_image_ready,
    upload_rgb24_to_rgba8_image,
};
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::battle::art::Pictures as BattlePictures;
use psiv_frame::battle::stage::Stage;
use psiv_frame::harness::{BattleFixtureOutcome, HarnessStepper, StepDriver, StepOutcome};
use psiv_frame::presenter::{CameraTarget, HostEffects, PresentationState, TickToken};
use psiv_frame::software::{RenderCaches, RenderOptions, RenderResidency, Renderer, Unsupported};
use psiv_frame::surface::Sheet;
use psiv_frame::{Frame as PixelFrame, HEIGHT, Rect, WIDTH};
use psiv_runtime::{FrameMode, Pad, SaveStore, Session};

use crate::bevy_host::{FrameTexture, install_sprite_display};
use crate::isolation::IsolatedPaths;
use crate::keymap;
use crate::live_planes::{
    LivePlanesResource, install_live_planes_display, live_plane_textures_ready,
    sync_live_planes_system,
};

/// Full retail 320x224 frame rectangle for coverage assertions.
pub const FULL_RECT: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

/// Single shared composition entry used by both cold independent expected
/// rendering (`RenderCaches::new()`) and warm texture rendering (`&mut self.caches`).
fn compose_frame_entry(
    renderer: &Renderer,
    presenter: &PresentationState,
    caches: &mut RenderCaches,
    session: &Session,
    pack: &PackOverlay,
    options: RenderOptions,
) -> Result<PixelFrame, Unsupported> {
    renderer.compose_frame(presenter, caches, session, pack, options)
}

/// Shared `Update` schedule ordering sets for PSIV Bevy hosts.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostUpdateSet {
    /// Sync the observed session/presentation state into GPU display assets.
    SyncDisplay,
    /// Update window viewport sizing and host lifecycle checks after sync.
    Present,
}

/// Which display path renders the observed [`PresentationState`] into Bevy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DisplayPath {
    /// Single 1:1 sprite uploaded from strict `Renderer::compose_frame`.
    #[default]
    StrictCompose,
    /// Nearest-filtered sprites for the shared field, stage, picture and
    /// window planes, with a final camera pass for screen-wide effects.
    LivePlanes,
}

/// Interactive-style battle asset source over `PackOverlay`, matching
/// `psiv-godot`'s `PackAssets` policy so sandbox battles with 320x160
/// backgrounds and non-CRAM enemy pixels render cleanly while recording art
/// diagnostics, yet failing closed whenever a referenced battle art sheet
/// cannot be read or decoded.
pub(crate) struct HostBattleAssets {
    overlay: PackOverlay,
    diagnostics: Mutex<Vec<String>>,
    sheet_errors: Mutex<Vec<String>>,
}

impl HostBattleAssets {
    pub(crate) fn new(overlay: PackOverlay) -> Self {
        Self {
            overlay,
            diagnostics: Mutex::new(Vec::new()),
            sheet_errors: Mutex::new(Vec::new()),
        }
    }

    fn diagnostics(&self) -> Vec<String> {
        self.diagnostics
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    fn take_sheet_errors(&self) -> Vec<String> {
        self.sheet_errors
            .lock()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default()
    }

    fn has_sheet_errors(&self) -> bool {
        self.sheet_errors
            .lock()
            .is_ok_and(|guard| !guard.is_empty())
    }
}

impl BattlePictures for HostBattleAssets {
    fn sheet(&self, path: &str) -> Result<Sheet, String> {
        match self.overlay.sheet(path) {
            Ok(sheet) => Ok(sheet),
            Err(err) => {
                let message = format!("battle art sheet {path}: {err}");
                if let Ok(mut guard) = self.sheet_errors.lock() {
                    guard.push(message.clone());
                }
                Err(message)
            }
        }
    }

    fn invalid_art(&self, error: String) -> Result<(), String> {
        if let Ok(mut guard) = self.diagnostics.lock() {
            guard.push(error.clone());
        }
        if self.has_sheet_errors() {
            return Err(error);
        }
        Ok(())
    }

    fn unknown_colour(&self, path: &str) -> Result<(), String> {
        if let Ok(mut guard) = self.diagnostics.lock() {
            guard.push(format!("unknown_colour:{path}"));
        }
        Ok(())
    }
}

fn collect_effects_error(effects: &HostEffects, battle_stage_mounted: bool) -> Option<String> {
    let mut parts = Vec::new();
    parts.extend(effects.errors.iter().cloned());
    if let Some(fault) = &effects.battle.fault {
        parts.push(format!("battle fault: {fault}"));
    }
    if battle_stage_mounted {
        if let Some(err) = &effects.battle.error {
            parts.push(format!("battle error: {err}"));
        } else if effects.battle.abort_battle {
            parts.push("battle aborted because start could not be presented".to_owned());
        }
    }
    if let Some(failure) = effects
        .title
        .as_ref()
        .and_then(|title| title.failure.as_ref())
    {
        parts.push(format!("title failure: {failure:?}"));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// Explicit boot configuration for one isolated [`PsivPreviewHost`].
#[derive(Debug, Clone)]
pub struct BootConfig {
    /// Explicit mounted pack directory (e.g. `packs/sandbox`).
    pub pack_dir: PathBuf,
    /// Fresh non-existent scratch directory outside `pack_dir`.
    pub scratch_dir: PathBuf,
    /// Boot at Title (`Session::start(..).power_on()`) instead of direct field.
    pub start_at_title: bool,
    /// Load and arm `BattleFiles` (required for encounter/camp tables).
    pub enable_battles: bool,
    /// Mount `Stage::load` onto `PresentationState` so battles render through
    /// `StagePlane` and `Renderer::compose_frame`. Set `false` for negative
    /// controls proving unmounted battles fail closed.
    pub mount_battle_stage: bool,
    /// Attach an isolated `SaveStore` under `<scratch>/saves`. Set `false` only
    /// for negative controls testing storeless save refusal.
    pub attach_save_store: bool,
    /// Optional source `.sram` file copied read-only into `<scratch>/saves/slot_1.sram`.
    pub seed_slot_0: Option<PathBuf>,
    /// Display path driving Bevy's GPU output (`StrictCompose` or `LivePlanes`).
    pub display_path: DisplayPath,
}

/// Snapshot of every simulation and presentation clock that must remain
/// immutable during render preparation and GPU readback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimClock {
    pub steps: u64,
    pub main_frame_count: u16,
    pub animation_tick: u64,
    pub title_elapsed: Option<u32>,
}

/// ECS resource owning the PSIV `Session`, `Renderer`, persistent warm
/// `RenderCaches`, `PackOverlay`, and shared `PresentationState` observer.
#[derive(Resource)]
pub struct PsivSessionResource {
    session: Session,
    renderer: Option<Renderer>,
    caches: Option<RenderCaches>,
    pack: PackOverlay,
    battle_assets: HostBattleAssets,
    battle_stage_mounted: bool,
    presenter: PresentationState,
    render_options: RenderOptions,
    last_effects: Option<HostEffects>,
    last_camera_target: CameraTarget,
    pending_title_teardown: bool,
    steps: u64,
    render_uploads: u64,
    cache_invalidations: u64,
    caches_warm: bool,
    defer_upload: bool,
    frame_dirty: bool,
    last_rendered_frame: Option<PixelFrame>,
    last_render_error: Option<String>,
    latched_step_error: Option<String>,
}

impl PsivSessionResource {
    /// Builds the resource over validated isolated paths without touching any
    /// repository or ambient user directories.
    ///
    /// # Errors
    ///
    /// Returns an error if pack loading, renderer loading, render cache setup,
    /// battle loading, presentation manifest loading, or session boot fails.
    pub fn load(config: &BootConfig, paths: &IsolatedPaths) -> Result<Self, String> {
        let pack = PackOverlay::base(paths.pack_dir());
        let data =
            GameData::load(paths.pack_dir()).map_err(|e| format!("GameData::load failed: {e}"))?;
        let renderer =
            Renderer::load(&data, &pack).map_err(|e| format!("Renderer::load failed: {e}"))?;
        let caches = RenderCaches::load(&data, &pack)
            .map_err(|e| format!("RenderCaches::load failed: {e}"))?;
        let mut start = Session::start(data);
        if config.enable_battles {
            let battles = BattleFiles::load(paths.pack_dir())
                .map_err(|e| format!("BattleFiles::load failed: {e}"))?;
            start = start.with_battles(battles);
        }
        if config.attach_save_store {
            start = start.with_saves(SaveStore::new(paths.save_dir()));
        }
        let session = if config.start_at_title {
            start.power_on()?
        } else {
            start.field()?
        };
        let mut presenter = PresentationState::default();
        let manifest_errors = presenter.configure_manifest(&pack);
        if !manifest_errors.is_empty() {
            return Err(format!(
                "PresentationState::configure_manifest failed: {}",
                manifest_errors.join("; ")
            ));
        }
        let battle_stage_mounted = config.enable_battles && config.mount_battle_stage;
        if battle_stage_mounted {
            let stage = Stage::load(&pack, session.runtime().dialogue_pack())
                .map_err(|e| format!("Stage::load failed: {e}"))?;
            presenter.set_stage(stage);
        }
        let boot_effects = presenter.enter_field(&session);
        let last_camera_target = boot_effects.camera_target;
        let battle_assets = HostBattleAssets::new(pack.clone());
        let latched_step_error = collect_effects_error(&boot_effects, battle_stage_mounted);
        Ok(Self {
            session,
            renderer: Some(renderer),
            caches: Some(caches),
            pack,
            battle_assets,
            battle_stage_mounted,
            presenter,
            render_options: RenderOptions::default(),
            last_effects: Some(boot_effects),
            last_camera_target,
            pending_title_teardown: false,
            steps: 0,
            render_uploads: 0,
            cache_invalidations: 0,
            caches_warm: false,
            defer_upload: false,
            frame_dirty: true,
            last_rendered_frame: None,
            last_render_error: None,
            latched_step_error,
        })
    }

    /// Wraps an already-booted live-planes capture session with strict
    /// [`Renderer`] and [`RenderCaches`] disabled so strict image backfilling
    /// is impossible.
    pub(crate) fn from_capture_parts(
        session: Session,
        pack: PackOverlay,
        battle_assets: HostBattleAssets,
        presenter: PresentationState,
        render_options: RenderOptions,
        boot_effects: HostEffects,
    ) -> Self {
        Self::from_headless_parts(
            session,
            pack,
            battle_assets,
            presenter,
            render_options,
            boot_effects,
            true,
        )
    }

    /// Wraps an already-booted headless session with strict [`Renderer`] and
    /// [`RenderCaches`] disabled. When `latch_art_diagnostics` is `false`
    /// (tape replay), non-fatal battle art diagnostics stay in
    /// [`Self::battle_art_diagnostics`] while real `sheet_errors` and
    /// `HostEffects` / battle / title errors still fail closed.
    pub(crate) fn from_headless_parts(
        session: Session,
        pack: PackOverlay,
        battle_assets: HostBattleAssets,
        presenter: PresentationState,
        render_options: RenderOptions,
        boot_effects: HostEffects,
        latch_art_diagnostics: bool,
    ) -> Self {
        let last_camera_target = boot_effects.camera_target;
        let mut boot_errors = battle_assets.take_sheet_errors();
        if latch_art_diagnostics && boot_errors.is_empty() {
            boot_errors.extend(battle_assets.diagnostics());
        }
        if let Some(err) = collect_effects_error(&boot_effects, true) {
            boot_errors.push(err);
        }
        let latched_step_error = (!boot_errors.is_empty()).then(|| boot_errors.join("; "));
        Self {
            session,
            renderer: None,
            caches: None,
            pack,
            battle_assets,
            battle_stage_mounted: true,
            presenter,
            render_options,
            last_effects: Some(boot_effects),
            last_camera_target,
            pending_title_teardown: false,
            steps: 0,
            render_uploads: 0,
            cache_invalidations: 0,
            caches_warm: false,
            defer_upload: true,
            frame_dirty: true,
            last_rendered_frame: None,
            last_render_error: None,
            latched_step_error,
        }
    }

    #[must_use]
    pub fn session(&self) -> &Session {
        &self.session
    }

    #[must_use]
    pub fn presenter(&self) -> &PresentationState {
        &self.presenter
    }

    #[must_use]
    pub fn caches(&self) -> Option<&RenderCaches> {
        self.caches.as_ref()
    }

    #[must_use]
    pub fn render_residency(&self) -> RenderResidency {
        self.caches
            .as_ref()
            .map_or_else(RenderResidency::default, RenderCaches::residency)
    }

    #[must_use]
    pub fn render_options(&self) -> RenderOptions {
        self.render_options
    }

    #[must_use]
    pub fn animation(&self) -> &FieldAnimation {
        self.presenter.animation()
    }

    #[must_use]
    pub fn pack(&self) -> &PackOverlay {
        &self.pack
    }

    #[must_use]
    pub fn battle_art_diagnostics(&self) -> Vec<String> {
        self.battle_assets.diagnostics()
    }

    #[must_use]
    pub fn last_camera_target(&self) -> CameraTarget {
        self.last_camera_target
    }

    #[must_use]
    pub fn last_effects(&self) -> Option<&HostEffects> {
        self.last_effects.as_ref()
    }

    #[must_use]
    pub fn clock(&self) -> SimClock {
        SimClock {
            steps: self.steps,
            main_frame_count: self.session.main_frame_count(),
            animation_tick: self.presenter.tick(),
            title_elapsed: self.session.title().map(|view| view.elapsed),
        }
    }

    #[must_use]
    pub fn render_uploads(&self) -> u64 {
        self.render_uploads
    }

    #[must_use]
    pub fn cache_invalidations(&self) -> u64 {
        self.cache_invalidations
    }

    #[must_use]
    pub fn caches_warm(&self) -> bool {
        self.caches_warm
    }

    #[must_use]
    pub fn last_frame_mode(&self) -> Option<FrameMode> {
        self.last_effects.as_ref().map(|effects| effects.mode)
    }

    #[must_use]
    pub fn last_camp_save_written(&self) -> Option<usize> {
        self.last_effects
            .as_ref()
            .and_then(|effects| effects.camp_save_written)
    }

    #[must_use]
    pub fn last_camp_save_error(&self) -> Option<&str> {
        self.last_effects
            .as_ref()
            .and_then(|effects| effects.camp_save_error.as_ref())
            .map(|err| err.error.as_str())
    }

    #[must_use]
    pub fn last_rendered_frame(&self) -> Option<&PixelFrame> {
        self.last_rendered_frame.as_ref()
    }

    #[must_use]
    pub fn last_render_error(&self) -> Option<&str> {
        self.last_render_error.as_deref()
    }

    #[must_use]
    pub fn latched_step_error(&self) -> Option<&str> {
        self.latched_step_error.as_deref()
    }

    pub(crate) fn is_upload_deferred(&self) -> bool {
        self.defer_upload
    }

    pub(crate) fn needs_sync(&self) -> bool {
        self.frame_dirty
            || self.latched_step_error.is_some()
            || !self.presenter.is_synced_with(&self.session)
    }

    pub(crate) fn take_pending_title_teardown(&mut self) -> bool {
        std::mem::take(&mut self.pending_title_teardown)
    }

    pub(crate) fn record_live_sync_ok(&mut self, total_uploads: u64) {
        self.frame_dirty = false;
        self.caches_warm = true;
        self.last_rendered_frame = None;
        self.last_render_error = None;
        self.render_uploads = total_uploads;
    }

    pub(crate) fn record_live_sync_error(&mut self, err: &str) {
        self.invalidate_caches_only();
        self.frame_dirty = true;
        self.last_rendered_frame = None;
        self.last_render_error = Some(err.to_owned());
    }

    /// Marks the software frame dirty so the next sync re-composes and uploads
    /// through the existing warm [`RenderCaches`] without advancing any clock.
    pub fn mark_frame_dirty(&mut self) {
        self.frame_dirty = true;
        self.last_rendered_frame = None;
        self.last_render_error = None;
    }

    fn invalidate_caches_only(&mut self) {
        if let Some(caches) = self.caches.as_mut() {
            caches.invalidate();
        }
        self.caches_warm = false;
        self.cache_invalidations = self.cache_invalidations.saturating_add(1);
    }

    /// Drops all cached buffers in [`RenderCaches`] immediately and marks the
    /// frame dirty so the next draw re-composes cleanly from cold caches.
    pub fn invalidate_caches(&mut self) {
        self.invalidate_caches_only();
        self.mark_frame_dirty();
    }

    /// Updates render-time presentation options without mutating clocks or
    /// invalidating warm caches, marking the frame dirty only if options changed.
    pub fn set_render_options(&mut self, options: RenderOptions) {
        if self.render_options != options {
            self.render_options = options;
            self.mark_frame_dirty();
        }
    }

    // The unmounted-stage diagnostic can inspect the failed start until
    // the next input. Its recovery stamp is valid only on that observation.
    fn finish_battle_observation(&mut self) {
        if let Some(effects) = self.last_effects.as_mut()
            && effects.battle.abort_battle
        {
            self.presenter
                .recover_failed_battle(&mut self.session, effects);
        }
    }

    /// Advances `PresentationState` and `Session` by exactly one 60 Hz frame
    /// using `pad` via [`PresentationState::step`] (`begin_tick` ->
    /// `Session::frame` -> `observe_frame`), without rasterizing or touching
    /// GPU resources.
    pub fn step_with_pad(&mut self, pad: Pad) {
        self.finish_battle_observation();
        let before = self.presenter.tick();
        let effects = if self.battle_stage_mounted {
            self.presenter
                .step(&mut self.session, pad, &self.battle_assets)
        } else {
            // The unmounted-stage control needs to exercise the renderer's
            // refusal while the encounter is still active, before recovery.
            self.presenter
                .step_before_recovery(&mut self.session, pad, &self.battle_assets)
        };
        if self.presenter.tick() == before {
            self.reject_step(&effects);
            return;
        }
        self.apply_step_effects(effects);
    }

    /// Advances `PresentationState` and `Session` by one tick through PSIV's
    /// shared [`HarnessStepper`] (post-boot fixture hooks, `RetailPace`,
    /// `Title`/`BattleDriver` dispatch) without touching GPU resources.
    pub(crate) fn step_harness(
        &mut self,
        stepper: &mut HarnessStepper,
        host_pad: Pad,
    ) -> StepOutcome {
        self.finish_battle_observation();
        let outcome = stepper.step(
            &mut self.session,
            &mut self.presenter,
            &self.battle_assets,
            host_pad,
        );
        if outcome.driver == StepDriver::Rejected {
            self.reject_step(&outcome.effects);
            return outcome;
        }
        if !outcome.hooks.errors.is_empty() {
            self.latch_step_error(outcome.hooks.errors.join("; "));
        }
        if let Some(BattleFixtureOutcome::Failed { error }) = &outcome.hooks.battle_fixture {
            self.latch_step_error(format!("battle fixture failed: {error}"));
        }
        for hook_effects in &outcome.hooks.effects {
            self.apply_effect_side_effects(hook_effects);
        }
        self.apply_step_effects(outcome.effects.clone());
        outcome
    }

    pub(crate) fn latch_host_error(&mut self, err: String) {
        self.latch_step_error(err);
    }

    fn latch_step_error(&mut self, err: String) {
        if self.latched_step_error.is_none() {
            self.latched_step_error = Some(err);
        }
    }

    fn latch_effects_and_battle_errors(&mut self, effects: &HostEffects) {
        let sheet_errors = self.battle_assets.take_sheet_errors();
        if !sheet_errors.is_empty() {
            self.latch_step_error(sheet_errors.join("; "));
        }
        if let Some(err) = collect_effects_error(effects, self.battle_stage_mounted) {
            self.latch_step_error(err);
        }
    }

    fn apply_effect_side_effects(&mut self, effects: &HostEffects) {
        self.latch_effects_and_battle_errors(effects);
        if effects.title_restored {
            self.invalidate_caches_only();
            self.pending_title_teardown = true;
        }
    }

    fn reject_step(&mut self, effects: &HostEffects) {
        self.latch_effects_and_battle_errors(effects);
        self.mark_frame_dirty();
    }

    fn apply_step_effects(&mut self, effects: HostEffects) {
        self.apply_effect_side_effects(&effects);
        self.last_camera_target = effects.camera_target;
        self.last_effects = Some(effects);
        self.steps = self.steps.saturating_add(1);
        self.mark_frame_dirty();
    }

    /// Composes an independent cold expected frame through
    /// [`Renderer::compose_frame`] using fresh [`RenderCaches::new`] without
    /// mutating the host's warm caches or advancing any clock.
    ///
    /// # Errors
    ///
    /// Returns [`Unsupported`] messages verbatim for modes or stale
    /// observations refused by `Renderer::compose_frame`.
    pub fn compose_expected_frame(&self) -> Result<PixelFrame, String> {
        let Some(renderer) = self.renderer.as_ref() else {
            return Err("strict software Renderer is disabled on live-planes capture host".into());
        };
        let mut cold_caches = RenderCaches::new();
        compose_frame_entry(
            renderer,
            &self.presenter,
            &mut cold_caches,
            &self.session,
            &self.pack,
            self.render_options,
        )
        .map_err(|e| e.to_string())
    }

    /// Composes the current observed frame through the same
    /// [`Renderer::compose_frame`] entry using the host's persistent warm
    /// [`RenderCaches`].
    ///
    /// On any composition refusal, invalidates `self.caches` immediately so no
    /// stale or partially populated buffers survive.
    ///
    /// # Errors
    ///
    /// Returns [`Unsupported`] messages verbatim for modes or stale
    /// observations refused by `Renderer::compose_frame`.
    pub fn compose_warm_frame(&mut self) -> Result<PixelFrame, String> {
        let (Some(renderer), Some(caches)) = (&self.renderer, &mut self.caches) else {
            return Err("strict software Renderer is disabled on live-planes capture host".into());
        };
        let result = compose_frame_entry(
            renderer,
            &self.presenter,
            caches,
            &self.session,
            &self.pack,
            self.render_options,
        )
        .map_err(|e| e.to_string());
        if result.is_ok() {
            self.caches_warm = true;
        } else {
            self.invalidate_caches_only();
        }
        result
    }
    #[cfg(test)]
    pub(crate) fn set_defer_upload_for_test(&mut self, defer: bool) {
        self.defer_upload = defer;
    }

    #[cfg(test)]
    pub(crate) fn begin_mid_tick_for_test(&mut self) -> TickToken {
        let activity = self.session.activity();
        self.presenter.begin_tick(Some(activity))
    }

    #[cfg(test)]
    pub(crate) fn finish_mid_tick_for_test(&mut self, token: TickToken, pad: Pad) {
        let frame = self.session.frame(pad);
        let effects =
            self.presenter
                .observe_frame(token, &self.session, frame, &self.battle_assets);
        self.apply_step_effects(effects);
    }

    #[cfg(test)]
    pub(crate) fn unobserved_session_step_for_test(&mut self, pad: Pad) {
        let _ = self.session.frame(pad);
    }

    #[cfg(test)]
    pub(crate) fn start_debug_battle_and_step_for_test(&mut self, formation: u16) {
        let _ = self.session.debug_battle(formation);
        self.step_with_pad(Pad::NEUTRAL);
    }

    #[cfg(test)]
    pub(crate) fn start_mounted_debug_battle_for_test(&mut self, formation: u16) {
        let battle = self.session.debug_battle(formation);
        let mut effects =
            self.presenter
                .observe_battle_frame(&self.battle_assets, &self.session, battle);
        self.presenter
            .recover_failed_battle(&mut self.session, &mut effects);
        self.apply_effect_side_effects(&effects);
        self.step_with_pad(Pad::NEUTRAL);
    }

    #[cfg(test)]
    pub(crate) fn observe_synthetic_frame_for_test(&mut self, frame: psiv_runtime::Frame) {
        let token = self.presenter.begin_tick(Some(self.session.activity()));
        let effects = self.presenter.observe_synthetic_frame(
            token,
            &self.session,
            frame,
            &self.battle_assets,
        );
        self.apply_step_effects(effects);
    }

    #[cfg(test)]
    pub(crate) fn clear_latched_step_error_for_test(&mut self) {
        self.latched_step_error = None;
    }

    #[cfg(test)]
    pub(crate) fn presenter_mut_for_test(&mut self) -> &mut PresentationState {
        &mut self.presenter
    }
}

/// Optional ECS resource installing PSIV's shared [`HarnessStepper`] and an
/// explicit stepping pause gate into [`step_session_system`].
///
/// When absent, [`step_session_system`] continues to call
/// [`PsivSessionResource::step_with_pad`] directly so existing sandbox and
/// windowed display paths stay unchanged. When present, [`step_session_system`]
/// routes each unpaused `FixedUpdate` tick through
/// [`PsivSessionResource::step_harness`] (updating `HarnessStepper`'s
/// `TapeBoundaryCounters`) and holds simulation stationary while paused.
#[derive(Resource)]
pub(crate) struct HarnessStepperResource {
    stepper: HarnessStepper,
    paused: bool,
}

impl HarnessStepperResource {
    #[must_use]
    pub(crate) fn new(stepper: HarnessStepper) -> Self {
        Self {
            stepper,
            paused: false,
        }
    }

    #[must_use]
    pub(crate) fn stepper(&self) -> &HarnessStepper {
        &self.stepper
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }
}

pub(crate) fn step_session_system(
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<PsivSessionResource>,
    stepper: Option<ResMut<HarnessStepperResource>>,
) {
    let pad = keymap::pad_from_keys(&keys);
    match stepper {
        Some(mut stepper) => {
            if stepper.paused {
                return;
            }
            let _ = state.step_harness(&mut stepper.stepper, pad);
        }
        None => state.step_with_pad(pad),
    }
}

fn clear_texture_after_error(
    state: &mut PsivSessionResource,
    frame_tex: &FrameTexture,
    images: &mut Assets<Image>,
    err: &str,
) {
    let _ = clear_rgba8_image(
        images,
        &frame_tex.image,
        frame_tex.width,
        frame_tex.height,
        [0, 0, 0, 255],
    );
    state.frame_dirty = true;
    state.last_rendered_frame = None;
    state.last_render_error = Some(err.to_owned());
}

fn sync_frame_into_assets(
    state: &mut PsivSessionResource,
    frame_tex: &FrameTexture,
    images: &mut Assets<Image>,
) -> Result<(), String> {
    if let Some(err) = state.latched_step_error().map(str::to_owned) {
        state.invalidate_caches_only();
        clear_texture_after_error(state, frame_tex, images, &err);
        return Err(err);
    }
    let frame = match state.compose_warm_frame() {
        Ok(frame) => frame,
        Err(err) => {
            clear_texture_after_error(state, frame_tex, images, &err);
            return Err(err);
        }
    };
    if let Err(upload_err) = upload_rgb24_to_rgba8_image(
        images,
        &frame_tex.image,
        frame_tex.width,
        frame_tex.height,
        frame.rgb(),
    ) {
        let err = upload_err.to_string();
        state.invalidate_caches_only();
        clear_texture_after_error(state, frame_tex, images, &err);
        return Err(err);
    }
    state.frame_dirty = false;
    state.last_rendered_frame = Some(frame);
    state.last_render_error = None;
    state.render_uploads = state.render_uploads.saturating_add(1);
    Ok(())
}

fn sync_frame_texture_system(
    mut state: ResMut<PsivSessionResource>,
    frame_tex: Res<FrameTexture>,
    mut images: ResMut<Assets<Image>>,
) {
    if state.defer_upload || !state.needs_sync() {
        return;
    }
    let _ = sync_frame_into_assets(&mut state, &frame_tex, &mut images);
}

pub(crate) fn read_sim_clock(world: &World) -> SimClock {
    world.resource::<PsivSessionResource>().clock()
}

fn frame_texture_ready(app: &App) -> Result<bool, String> {
    let handle = &app.world().resource::<FrameTexture>().image;
    Ok(gpu_image_ready(app, handle))
}

fn ready_gate(display_path: DisplayPath) -> fn(&App) -> Result<bool, String> {
    match display_path {
        DisplayPath::StrictCompose => frame_texture_ready,
        DisplayPath::LivePlanes => live_plane_textures_ready,
    }
}

/// Validate the session and load display assets before any plugin can
/// create a window, select an adapter, or start a render thread.
pub(crate) fn build_display_app(
    resource: PsivSessionResource,
    display_path: DisplayPath,
    configure: impl FnOnce(&mut App, NonZeroU32, NonZeroU32) -> Result<(), String>,
) -> Result<App, String> {
    if let Some(err) = resource.latched_step_error() {
        return Err(err.to_owned());
    }
    let width = NonZeroU32::new(WIDTH as u32).ok_or("invalid display width")?;
    let height = NonZeroU32::new(HEIGHT as u32).ok_or("invalid display height")?;
    let live = match display_path {
        DisplayPath::StrictCompose => None,
        DisplayPath::LivePlanes => Some(LivePlanesResource::load(
            resource.session().runtime().dialogue_pack(),
            resource.pack(),
        )?),
    };
    let mut app = App::new();
    configure(&mut app, width, height)?;
    if let Some(live) = live {
        install_live_planes_display(&mut app, width, height).map_err(|e| e.to_string())?;
        app.insert_resource(live);
    } else {
        install_sprite_display(&mut app, width, height).map_err(|e| e.to_string())?;
    }
    app.insert_resource(resource);
    Ok(app)
}

/// Register the shared 60 Hz `FixedUpdate` stepping system and `Update`
/// display-sync system inside [`HostUpdateSet::SyncDisplay`].
pub(crate) fn install_session_schedules(app: &mut App, display_path: DisplayPath) {
    app.configure_sets(
        Update,
        HostUpdateSet::SyncDisplay.before(HostUpdateSet::Present),
    );
    app.add_systems(FixedUpdate, step_session_system);
    match display_path {
        DisplayPath::StrictCompose => {
            app.add_systems(
                Update,
                sync_frame_texture_system.in_set(HostUpdateSet::SyncDisplay),
            );
        }
        DisplayPath::LivePlanes => {
            app.add_systems(
                Update,
                sync_live_planes_system.in_set(HostUpdateSet::SyncDisplay),
            );
        }
    }
}

/// Install the same cameras, sprites, and textures for keyboard and scheduled
/// input. The caller owns clock advancement and the timing of uploads.
pub(crate) fn display_app(
    resource: PsivSessionResource,
    display_path: DisplayPath,
) -> Result<App, String> {
    display_app_with_adapter(
        resource,
        display_path,
        kit_bevy_host::AdapterPolicy::SoftwareVulkan,
    )
}

fn display_app_with_adapter(
    resource: PsivSessionResource,
    display_path: DisplayPath,
    adapter: kit_bevy_host::AdapterPolicy,
) -> Result<App, String> {
    build_display_app(resource, display_path, |app, width, height| {
        let config = HeadlessConfig {
            adapter,
            ..HeadlessConfig::software_vulkan(width, height)
        };
        configure_headless_app(app, config).map_err(|e| e.to_string())
    })
}
