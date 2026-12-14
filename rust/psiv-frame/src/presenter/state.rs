//! Owned observed presentation state, linear tick token and typed host effects.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_PRESENTER_ID: AtomicU64 = AtomicU64::new(1);

use psiv_core::Input;
use psiv_data::panel_manifest::PanelManifest;
use psiv_data::{PRESENTATION_FILE, PackOverlay};
use psiv_runtime::{
    CampSaveFailure, FieldNoticeOpened, FrameMode, GameOverFrame, Routed, Session, TitleEntry,
    TitleFrame,
};

use crate::animation::{AnimatedField, FieldAnimation};
use crate::battle::stage::{BattleDriver, BattleStep, ObservedBattle, Stage};
use crate::display::FieldDisplay;
use crate::field::actors::TemporarySheets;
use crate::palette::CramState;
use crate::scene::SceneVisuals;
use crate::scene::planes::{PanelStack, PicturePlane, RedFlash, parse_hex};
use crate::scene::window::SceneWindow;
use crate::text_plane::TextPlane;

/// Retail dialogue red-flash duration for `DialogueAction::ZioEyesRed` (ticks).
pub const ZIO_EYES_RED_FRAMES: u8 = 6;

/// Retail dialogue red-flash duration for
/// `DialogueAction::SabotageAlarmRedPalette` (ticks).
pub const SABOTAGE_ALARM_RED_FRAMES: u8 = 18;

/// Linear proof that [`PresentationState::begin_tick`] ran once for the
/// current unpaused presentation tick.
///
/// Consumed by value by [`PresentationState::observe_frame`] or
/// [`PresentationState::advance_battle_fixture`], preventing double-consumption
/// or skipped tick boundaries at compile time.
#[must_use = "consume TickToken via observe_frame, advance_battle_fixture, or finish_without_frame"]
#[derive(Debug)]
pub struct TickToken {
    pub(super) presenter_id: u64,
    pub(super) tick: u64,
    pub(super) red_flash_ticked: bool,
    pub(super) text_plane_ticked: bool,
}

impl TickToken {
    /// Presentation tick counter produced by this `begin_tick`.
    #[must_use]
    pub const fn tick(&self) -> u64 {
        self.tick
    }

    /// True if [`RedFlash::tick`] ticked an active flash (including its final
    /// clearing tick), so a host should refresh its flash layer.
    #[must_use]
    pub const fn red_flash_ticked(&self) -> bool {
        self.red_flash_ticked
    }

    /// True if [`TextPlane::tick`] stepped an opening crawl fade, so a host
    /// should refresh its text layer.
    #[must_use]
    pub const fn text_plane_ticked(&self) -> bool {
        self.text_plane_ticked
    }

    /// Explicitly retire a token on a sessionless tick that has no frame to
    /// observe.
    pub fn finish_without_frame(self) {}
}

/// Logical retail camera target produced by observing a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraTarget {
    /// Field camera top-left in map pixels (retail 320×224 viewport origin).
    Field(i32, i32),
    /// Battle stage origin (320×224 plane centered at `(160, 112)`).
    BattleOrigin,
    /// Title screen owns the viewport.
    Title,
}

/// Ordered audio and music cues decided by one observed step.
///
/// Hosts execute these in order so sound requests, pause/resume edges and
/// scene/battle music restores keep exact cartridge timing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostAudio {
    /// Ordinary retail `Sound_Index` write (events, dialogue actions, title
    /// restore `0xFB`, map music change).
    Play(u8),
    /// Title `sound_request` (starts audio output before playing in Godot).
    TitleSound(u8),
    /// Frame UI SFX (`Frame::sound` in field/battle mode).
    UiSfx(u8),
    /// Frame camp/menu SFX (`Frame::sound` in menu mode).
    CampSfx(u8),
    /// Scene `PlaySound(id)`.
    SceneSound(u8),
    /// Battle view SFX (`BattleStep::sounds`).
    BattleSfx(u8),
    /// `DialogueAction::PauseMusic`.
    PauseMusic,
    /// `DialogueAction::ResumeMusic`.
    ResumeMusic,
    /// `SceneOp::SetSavedMusic(id)` (runtime-less fixture fallback).
    SaveSceneMusic(u8),
    /// Scene ended / `FieldReload` with `SceneMusicRetained`: discard fixture
    /// cue and keep current music.
    SceneMusicRetained,
    /// Scene ended / `FieldReload` without retention: restore saved music or
    /// fall back to map music.
    RestoreSceneMusic,
    /// Dismounting a vehicle (`VehicleChanged { index: 0, scene_sets_music: false }`).
    PlayMapMusic,
    /// Battle presentation closed without game over: restore saved music or
    /// fall back to map music.
    RestorePostBattleMusic,
}

/// Typed host-side actions and diagnostics returned by [`PresentationState`]
/// observation methods.
#[derive(Clone, Debug)]
pub struct HostEffects {
    pub mode: FrameMode,
    pub field_input: Option<Input>,
    pub routed: Vec<Routed>,
    pub notice: Option<FieldNoticeOpened>,
    pub camp_save_error: Option<CampSaveFailure>,
    pub camp_save_written: Option<usize>,
    pub title: Option<TitleFrame>,
    pub title_entered: Option<TitleEntry>,
    pub title_restored: bool,
    pub battle: BattleStep,
    pub audio: Vec<HostAudio>,
    pub camera_target: CameraTarget,
    pub letterbox: bool,
    pub field_map_prepared: bool,
    pub field_sampled: bool,
    pub cram_changed: bool,
    pub transition_changed: bool,
    pub poison_flashed: bool,
    pub cutscene_changed: bool,
    pub text_changed: bool,
    pub palette_refresh: bool,
    pub leader_changed: bool,
    pub logs: Vec<String>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

impl HostEffects {
    #[must_use]
    pub(super) fn new(mode: FrameMode, letterbox: bool, camera_target: CameraTarget) -> Self {
        Self {
            mode,
            field_input: None,
            routed: Vec::new(),
            notice: None,
            camp_save_error: None,
            camp_save_written: None,
            title: None,
            title_entered: None,
            title_restored: false,
            battle: BattleStep::default(),
            audio: Vec::new(),
            camera_target,
            letterbox,
            field_map_prepared: false,
            field_sampled: false,
            cram_changed: false,
            transition_changed: false,
            poison_flashed: false,
            cutscene_changed: false,
            text_changed: false,
            palette_refresh: false,
            leader_changed: false,
            logs: Vec::new(),
            warnings: Vec::new(),
            errors: Vec::new(),
        }
    }
}

/// Snapshot guard recorded on every completed observation so read-only render
/// borrows (`animated_field`, `observed_battle`) refuse stale or skipped
/// sessions.
#[derive(Clone, Debug)]
pub(super) struct ObservedSnapshot {
    pub(super) main_frame_count: u16,
    pub(super) tick: u64,
    pub(super) mode: FrameMode,
    pub(super) field_sampled: bool,
    pub(super) battle_step: BattleStep,
    pub(super) game_over: Option<GameOverFrame>,
    pub(super) was_holding_game_over: bool,
}

/// Single authoritative owner of engine-independent presentation state for one
/// live run.
///
/// Mutated exclusively through `enter_field`, `begin_tick`, `observe_frame`,
/// `step`, `advance_battle_fixture`, `reload_pack`, `take_down_for_title` and
/// explicit debug-hook entry points. All render and probe reads borrow `&self`.
pub struct PresentationState {
    pub(super) presenter_id: u64,
    pub(super) pending_tick: Option<u64>,
    pub(super) animation: FieldAnimation,
    pub(super) visuals: SceneVisuals,
    pub(super) cram: CramState,
    pub(super) panels: PanelStack,
    pub(super) picture: PicturePlane,
    pub(super) opening_visible: bool,
    pub(super) scene_window: SceneWindow,
    pub(super) red_flash: RedFlash,
    pub(super) text_plane: TextPlane,
    pub(super) flight_caption: Option<String>,
    pub(super) letterbox: bool,
    pub(super) scene_music_retained: bool,
    pub(super) stage: Stage,
    pub(super) temporary_sheets: TemporarySheets,
    pub(super) registered_panels: BTreeSet<u16>,
    pub(super) picture_art: BTreeMap<u32, (u32, u16)>,
    pub(super) last_observed: Option<ObservedSnapshot>,
}

impl Default for PresentationState {
    fn default() -> Self {
        Self {
            presenter_id: NEXT_PRESENTER_ID.fetch_add(1, Ordering::Relaxed),
            pending_tick: None,
            animation: FieldAnimation::default(),
            visuals: SceneVisuals::default(),
            cram: CramState::default(),
            panels: PanelStack::default(),
            picture: PicturePlane::default(),
            opening_visible: false,
            scene_window: SceneWindow::default(),
            red_flash: RedFlash::default(),
            text_plane: TextPlane::default(),
            flight_caption: None,
            letterbox: false,
            scene_music_retained: false,
            stage: Stage::default(),
            temporary_sheets: TemporarySheets::default(),
            registered_panels: BTreeSet::default(),
            picture_art: BTreeMap::default(),
            last_observed: None,
        }
    }
}

impl PresentationState {
    /// Current unpaused presentation tick counter.
    #[must_use]
    pub fn tick(&self) -> u64 {
        self.animation.tick()
    }

    #[must_use]
    pub fn animation(&self) -> &FieldAnimation {
        &self.animation
    }

    #[must_use]
    pub fn display(&self) -> FieldDisplay {
        self.animation.display
    }

    #[must_use]
    pub fn visuals(&self) -> &SceneVisuals {
        &self.visuals
    }

    #[must_use]
    pub fn cram(&self) -> &CramState {
        &self.cram
    }

    #[must_use]
    pub fn panels(&self) -> &PanelStack {
        &self.panels
    }

    #[must_use]
    pub fn picture(&self) -> &PicturePlane {
        &self.picture
    }

    #[must_use]
    pub fn opening_visible(&self) -> bool {
        self.opening_visible
    }

    #[must_use]
    pub fn scene_window(&self) -> &SceneWindow {
        &self.scene_window
    }

    /// Mutable access to the generic scene window for mounting pack art
    /// (`load_window` / `load_portrait`) on startup or pack reload.
    pub fn scene_window_mut(&mut self) -> &mut SceneWindow {
        &mut self.scene_window
    }

    #[must_use]
    pub fn red_flash(&self) -> &RedFlash {
        &self.red_flash
    }

    #[must_use]
    pub fn text_plane(&self) -> &TextPlane {
        &self.text_plane
    }

    #[must_use]
    pub fn flight_caption(&self) -> Option<&str> {
        self.flight_caption.as_deref()
    }

    #[must_use]
    pub fn letterbox(&self) -> bool {
        self.letterbox
    }

    #[must_use]
    pub fn stage(&self) -> &Stage {
        &self.stage
    }

    #[must_use]
    pub fn battle_active(&self) -> bool {
        self.stage.active()
    }

    #[must_use]
    pub fn driver(&self, session: Option<&Session>) -> BattleDriver {
        self.stage.driver(session)
    }

    #[must_use]
    pub fn temporary_sheets(&self) -> &TemporarySheets {
        &self.temporary_sheets
    }

    /// Last observed `FrameMode`, if any frame or entry has been observed since
    /// the latest `begin_tick`.
    #[must_use]
    pub fn last_observed_mode(&self) -> Option<FrameMode> {
        self.last_observed.as_ref().map(|snap| snap.mode)
    }

    /// Borrows the current observed field bound to `session` for repeatable,
    /// clock-free software rendering ([`crate::software::Renderer::render_field`],
    /// [`crate::field::FieldCanvas::render_presentation`]).
    ///
    /// Returns `None` if `session` advanced since the last observation, if a
    /// tick began without observing a frame, or if a non-field mode (title,
    /// active battle, game over) owns the frame.
    #[must_use]
    pub fn animated_field<'a>(&'a self, session: &'a Session) -> Option<AnimatedField<'a>> {
        let snap = self.last_observed.as_ref()?;
        if !snap.field_sampled
            || snap.main_frame_count != session.main_frame_count()
            || snap.tick != self.animation.tick()
            || self.stage.active()
            || session.title().is_some()
            || session.battle_active()
            || session.game_over_active()
        {
            return None;
        }
        Some(self.animation.animated_field_from_ref(session))
    }

    /// Borrows the current observed battle, entry load or defeat game-over hold
    /// bound to `session` for repeatable, clock-free software rendering
    /// ([`crate::software::Renderer::render_battle`]).
    ///
    /// Returns `None` if `session` advanced since the last observation, if a
    /// tick began without observing a frame, or if the battle stage is not
    /// active.
    #[must_use]
    pub fn observed_battle<'a>(&'a self, session: &'a Session) -> Option<ObservedBattle<'a>> {
        let snap = self.last_observed.as_ref()?;
        if snap.main_frame_count != session.main_frame_count()
            || snap.tick != self.animation.tick()
            || !self.stage.active()
        {
            return None;
        }
        Some(self.stage.observed_battle_snapshot(
            session,
            &snap.battle_step,
            snap.game_over,
            snap.was_holding_game_over,
        ))
    }

    /// Replaces the owned battle [`Stage`] (startup or pack hot-reload).
    pub fn set_stage(&mut self, stage: Stage) {
        self.stage = stage;
    }

    /// Registers one valid panel ID for `PanelCreate` / `LoadPanel` staging.
    pub fn register_panel(&mut self, id: u16) {
        self.registered_panels.insert(id);
    }

    /// Registers one plane-A scene picture's `(art_rom_addr, tile_index)`
    /// prerequisite for `LoadSceneAsset` staging.
    pub fn register_picture(&mut self, source_rom_addr: u32, art: (u32, u16)) {
        self.picture_art.insert(source_rom_addr, art);
    }

    /// Replaces packed temporary-object sheet metadata.
    pub fn set_temporary_sheets(&mut self, sheets: TemporarySheets) {
        self.temporary_sheets = sheets;
    }

    /// Loads compact panel IDs, scene-picture art prerequisites and temporary
    /// sprite sheet metadata from `presentation/panels.json` in `pack` without
    /// decoding any image pixels. Returns any non-fatal manifest diagnostics.
    pub fn configure_manifest(&mut self, pack: &PackOverlay) -> Vec<String> {
        self.registered_panels.clear();
        self.picture_art.clear();
        self.temporary_sheets = TemporarySheets::default();
        let mut errors = Vec::new();
        if !pack.is_file(PRESENTATION_FILE) {
            return errors;
        }
        match pack.read_json_data::<PanelManifest>(PRESENTATION_FILE) {
            Ok(manifest) => {
                for panel in &manifest.panels {
                    if pack.is_file(&panel.png) {
                        self.registered_panels.insert(panel.id);
                    }
                }
                for picture in &manifest.scene_pictures {
                    if let (Some(source), Some(art)) =
                        (parse_hex(&picture.source_rom_addr), parse_hex(&picture.art))
                    {
                        self.picture_art.insert(source, (art, picture.tile_index()));
                    }
                }
                match TemporarySheets::from_records(&manifest.temporary_objects) {
                    Ok(sheets) => self.temporary_sheets = sheets,
                    Err(error) => errors.push(format!(
                        "field temporary sheet metadata failed to load: {error}"
                    )),
                }
            }
            Err(error) => {
                errors.push(format!("scene panel manifest missing or invalid: {error}"));
            }
        }
        errors
    }

    /// Resets transient scene visuals and cutscene planes without disturbing
    /// persistent field objects, the generic scene window or an active red
    /// flash (matches `Field::finish_cutscene_presentation`).
    pub(super) fn reset_scene_state(&mut self) {
        self.visuals.reset_scene();
        self.scene_music_retained = false;
        self.end_opening_and_clear_planes();
    }

    /// Clears opening visibility, text plane, scene picture and panel stack.
    pub(super) fn end_opening_and_clear_planes(&mut self) {
        self.opening_visible = false;
        self.text_plane.clear();
        self.picture.clear();
        self.panels.clear();
    }

    /// Initial field entry at boot (tick zero). Starts the `GameStart` wipe
    /// when `session` boots directly onto the field.
    pub fn enter_field(&mut self, session: &Session) -> HostEffects {
        self.pending_tick = None;
        let on_title = session.title().is_some();
        let mode = if on_title {
            FrameMode::Title
        } else {
            FrameMode::Field
        };
        self.animation
            .enter_field_with_scene(session, &mut self.visuals, &self.temporary_sheets);
        let target = self.logical_camera_target(session, mode, false);
        let mut effects = HostEffects::new(mode, self.letterbox, target);
        self.sync_cram(session, &mut effects);
        self.sync_flight_caption(session, &mut effects);
        effects.field_map_prepared = !on_title;
        effects.field_sampled = !on_title;
        effects.transition_changed = !on_title;
        self.last_observed = Some(ObservedSnapshot {
            main_frame_count: session.main_frame_count(),
            tick: self.animation.tick(),
            mode,
            field_sampled: !on_title,
            battle_step: BattleStep::default(),
            game_over: None,
            was_holding_game_over: false,
        });
        effects
    }

    /// Mod/pack hot-reload: preserves `tick()`, omits the `GameStart` wipe,
    /// reloads manifest metadata and battle stage, and clears stale cutscene,
    /// scene-window, flash and letterbox state.
    pub fn reload_pack(
        &mut self,
        session: &Session,
        on_title: bool,
        pack: &PackOverlay,
        stage: Stage,
    ) -> HostEffects {
        let mode = if on_title {
            FrameMode::Title
        } else {
            FrameMode::Field
        };
        let manifest_errors = self.configure_manifest(pack);
        self.pending_tick = None;
        self.stage = stage;
        self.visuals.reload_field_objects();
        self.reset_scene_state();
        self.scene_window = SceneWindow::default();
        self.red_flash.clear();
        self.flight_caption = None;
        self.letterbox = false;
        self.animation.display.clear();
        if !on_title {
            self.animation.reload_field_with_scene(
                session,
                &mut self.visuals,
                &self.temporary_sheets,
            );
        }
        let target = self.logical_camera_target(session, mode, false);
        let mut effects = HostEffects::new(mode, self.letterbox, target);
        effects.errors.extend(manifest_errors);
        self.sync_cram(session, &mut effects);
        self.sync_flight_caption(session, &mut effects);
        effects.field_map_prepared = !on_title;
        effects.field_sampled = !on_title;
        effects.cutscene_changed = true;
        effects.text_changed = true;
        effects.transition_changed = true;
        self.last_observed = Some(ObservedSnapshot {
            main_frame_count: session.main_frame_count(),
            tick: self.animation.tick(),
            mode,
            field_sampled: !on_title,
            battle_step: BattleStep::default(),
            game_over: None,
            was_holding_game_over: false,
        });
        effects
    }

    /// Canonical teardown when returning to the title screen (defeat restore or
    /// memory-bracket probe).
    pub fn take_down_for_title(&mut self) -> HostEffects {
        let mut effects = HostEffects::new(FrameMode::Title, false, CameraTarget::Title);
        self.take_down_for_title_inner(&mut effects);
        effects
    }

    pub(super) fn take_down_for_title_inner(&mut self, effects: &mut HostEffects) {
        self.pending_tick = None;
        self.stage.reset();
        self.visuals.reload_field_objects();
        self.reset_scene_state();
        self.scene_window.destroy();
        self.red_flash.clear();
        self.flight_caption = None;
        self.animation.display.clear();
        self.letterbox = false;
        self.last_observed = None;
        effects.letterbox = false;
        effects.camera_target = CameraTarget::Title;
        effects.title_restored = true;
        effects.cutscene_changed = true;
        effects.text_changed = true;
        effects.transition_changed = true;
    }

    pub(super) fn sync_cram(&mut self, session: &Session, effects: &mut HostEffects) {
        let view = session.runtime().cram();
        if self.cram.update(view.live, &view.words, view.revision) {
            effects.cram_changed = true;
        }
    }

    pub(super) fn sync_flight_caption(&mut self, session: &Session, effects: &mut HostEffects) {
        let caption = session
            .flight_view()
            .and_then(|view| view.caption.as_deref());
        if self.flight_caption.as_deref() != caption {
            self.flight_caption = caption.map(str::to_owned);
            effects.text_changed = true;
            effects.cutscene_changed = true;
        }
    }

    pub(super) fn logical_camera_target(
        &self,
        session: &Session,
        mode: FrameMode,
        title_restored: bool,
    ) -> CameraTarget {
        if title_restored || (mode == FrameMode::Title && session.title().is_some()) {
            CameraTarget::Title
        } else if self.stage.active() {
            CameraTarget::BattleOrigin
        } else {
            let (x, y) = session.runtime().camera().position();
            CameraTarget::Field(x, y)
        }
    }
}
