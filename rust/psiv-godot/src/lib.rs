//! The Godot presentation layer: a thin gdext bridge over `psiv-runtime`.
//!
//! This crate owns pixels and input, zero game rules. Floats are legal here —
//! they exist only between the engine's integer state and the screen.

#![expect(unsafe_code, reason = "gdext FFI bindings and global heap counter")]

use std::cell::RefCell;
use std::rc::Rc;

use godot::classes::{Camera2D, ColorRect, INode2D, Node2D, notify::CanvasItemNotification};
use godot::prelude::*;

mod audio;
mod audio_router;
mod audio_shutdown;
mod battle;
mod boot;
mod cutscene;
#[path = "debug.rs"]
mod debug;
mod debug_config;
mod display;
mod field_canvas;
mod field_overlay;
mod field_palette_probe;
mod field_status;
mod field_visuals;
mod hot_reload;
mod input;
mod input_remap;
mod install;
mod mod_boot;
mod mod_ui;
mod named_caches;
mod options_model;
mod options_ui;
mod pack_assets;
mod pack_setup;
mod pause_ui;
mod pillarbox;
mod plane;
mod post_process;
mod resident_memory;
mod retail_surface;
mod runtime_events;
mod rust_heap;
mod save_dir;
mod self_check;
mod settings_store;
mod shell_hud;
mod shell_ui;
mod smooth_camera;
#[path = "sound_hooks.rs"]
mod sound_hooks;
mod stage_plane;
mod tape_feed;
#[cfg(test)]
pub(crate) mod test_support;
mod title_bridge;
mod transitions;
mod viewport;
mod window_plane;
use cutscene::DebugMusicCue;
use save_dir::session_store;

use psiv_core::StepFrames;
use psiv_data::GameData;
use psiv_frame::harness::{BootOptions, BootOutcome, BootSource, HarnessStepper, SlotBootIssue};
use psiv_frame::presenter::PresentationState;
use psiv_runtime::{Pad, Session};
use psiv_sound::SAMPLE_RATE;

/// Single shared [`PresentationState`] owned by [`Field`] and borrowed
/// read-only across `FieldPlane`, `StagePlane`, `WindowPlane` and probes.
pub(crate) type SharedPresentation = Rc<RefCell<PresentationState>>;

struct PsivExtension;

#[gdextension]
unsafe impl ExtensionLibrary for PsivExtension {}

/// The cinema letterbox: four bars, made the first time a scene needs them.
pub(crate) const LETTERBOX_BARS: usize = 4;

/// Runs the shared launch/fixture boot precedence (`psiv_frame::harness::boot_session`)
/// and emits Godot diagnostics for slot fallbacks, mounted vehicles, and fatal boot errors.
fn boot_field_session(data: GameData, options: &BootOptions<'_>) -> Option<Session> {
    match psiv_frame::harness::boot_session(data, debug_config::selectors(), options) {
        Ok(BootOutcome {
            session,
            source,
            slot_issue,
            mounted_vehicle,
        }) => {
            if let Some(issue) = slot_issue {
                match issue {
                    SlotBootIssue::InvalidSelector(_) => {
                        godot_error!("PSIV_LOAD_SLOT must be a visible slot number 1, 2, or 3");
                    }
                    SlotBootIssue::NoSaveDirectory { slot } => {
                        godot_error!("save boot for slot {} refused: no save directory", slot + 1);
                    }
                    SlotBootIssue::LoadFailed { slot, error } => {
                        godot_error!(
                            "save boot for slot {} failed: {error}; starting new game",
                            slot + 1
                        );
                    }
                }
            }
            if let BootSource::LoadedSlot(slot) = source {
                godot_print!("save boot: loaded slot {}", slot + 1);
            }
            if let Some(index) = mounted_vehicle {
                let name = psiv_core::profile(index).map_or("UNKNOWN", |profile| profile.name);
                godot_print!("debug: {name} mounted (Vehicle_Index={index})");
            }
            Some(session)
        }
        Err(error) => {
            godot_error!("{error}");
            None
        }
    }
}

/// The field scene: map picture, the party sprite, NPC sprites.
#[derive(GodotClass)]
#[class(base=Node2D)]
struct Field {
    base: Base<Node2D>,
    /// The game frame: the runtime, the dialogue window, the field's own input
    /// rules, the battle loop, the title and a defeat's fade. The shell sends
    /// it one pad per frame and presents what comes back (`Session::frame`);
    /// nothing here can reach the runtime's mutators — the session's read-only
    /// view is the whole surface a shell gets.
    session: Option<Session>,
    pack_assets: pack_assets::PackAssets,
    /// Read-only native tape boundary: title frames are excluded.
    tape_frames: u64,
    tape_last_pad: Option<u8>,
    tape_save_writes: [u64; 3],
    /// Single reusable nearest-filter field canvas driven by
    /// `psiv_frame::field::FieldCanvas::present_live`.
    field_plane: field_canvas::FieldPlane,
    /// Single engine-free presentation observer owning field animation,
    /// scene visuals, cutscene planes, text plane, CRAM, letterbox and battle
    /// stage (`psiv_frame::presenter::PresentationState`).
    presenter: SharedPresentation,
    /// Runtime-less debug fixture music cue fallback.
    debug_music: DebugMusicCue,
    /// Single reusable nearest-filter `z = 1000` window plane driven by
    /// `psiv_frame::window_plane::WindowPlane`.
    window_plane: window_plane::WindowPlaneHost,
    /// Single reusable nearest-filter `z = 550` stage plane (Title, Battle,
    /// Cutscene+Text) and lazy `z = 1` plane-A picture plane driven by
    /// `psiv_frame::stage_plane::StagePlane`.
    stage_plane: stage_plane::StagePlaneHost,
    /// Defers intermediate GPU uploads on `StagePlane` during multi-step turbo
    /// loops until the final step (unless a step-0 capture is armed).
    defer_stage_upload: bool,
    camera: Option<Gd<Camera2D>>,
    status_presentation: field_status::StatusPresentation,
    mod_title_state: Option<mod_ui::ModTitleState>,
    title_mods: Option<Gd<mod_ui::TitleModsOverlay>>,
    mod_error_screen: Option<Gd<mod_ui::ModErrorScreen>>,
    title_slot_details: Option<title_bridge::TitleSlotDetailPanel>,
    smooth_camera: smooth_camera::SmoothCamera,
    /// Cinema-mode bars, shown while a scene or battle owns the authentic
    /// 320x224 frame. Four bars are needed in the wide field viewport: the
    /// extra horizontal margins are just as real as the top and bottom ones.
    letterbox: Vec<Gd<godot::classes::ColorRect>>,
    /// ColorRect pieces used by the active transition cover.
    transition_nodes: Vec<Gd<ColorRect>>,
    fade: transitions::FadeMaterial,
    /// The rect drawn while the display bit is off (`display.rs`).
    display_off: Option<Gd<ColorRect>>,
    /// Shared post-boot capture clock, fixture hooks and retail-pace stepper.
    harness: HarnessStepper,
    retail_pace_logged: bool,
    /// Last frame's pad, for the `PSIV_DEBUG_INPUT` page trace, which logs the
    /// pages a Speak press dismissed and so has to read the view before the
    /// frame spends the press. The session's own presses are the runtime's.
    dialogue_pad: Pad,
    audio: Option<audio::AudioOutput>,
    settings_store: settings_store::SettingsStore,
    viewport_mask: Vec<Gd<ColorRect>>,
    pillarbox: Option<Gd<pillarbox::PillarboxLayer>>,
    post_process: Option<Gd<post_process::PostProcessLayer>>,
    options_ui: Option<Gd<options_ui::OptionsOverlay>>,
    options_key_down: bool,
    pause_ui: Option<Gd<pause_ui::PauseDrawer>>,
    shell_hud: Option<Gd<shell_hud::ShellHud>>,
    shell_state: shell_hud::ShellRuntimeState,
    toast_layer: Option<Gd<shell_ui::ToastLayer>>,
    hot_reload: hot_reload::DevHotReload,
}

#[godot_api]
impl Field {
    #[func]
    fn debug_play_state(&self) -> GString {
        self.play_probe()
    }

    #[func]
    fn debug_session_activity(&self) -> GString {
        self.activity_probe()
    }

    #[func]
    fn debug_return_to_title(&mut self) -> bool {
        self.return_to_title_probe()
    }

    #[func]
    fn debug_named_caches(&self) -> GString {
        self.named_caches_probe()
    }

    /// Current process RSS (working set on Windows), in KiB. A failed query
    /// returns -1 so verification refuses missing measurements.
    #[func]
    fn resident_memory_kb(&self) -> i64 {
        resident_memory::resident_memory_kb()
    }

    #[func]
    fn debug_rust_heap(&self) -> PackedInt64Array {
        self.rust_heap_probe()
    }

    #[func]
    fn debug_walk_map(&self) -> GString {
        self.walk_probe()
    }

    #[func]
    fn debug_tape_boundary(&self) -> PackedInt64Array {
        self.tape_boundary_probe()
    }

    #[func]
    fn debug_tape_save_acks(&self) -> PackedInt64Array {
        self.tape_save_ack_probe()
    }

    #[func]
    fn debug_slot_bytes(&self, slot: i32) -> PackedByteArray {
        self.slot_bytes_probe(slot)
    }

    #[func]
    fn debug_field_canvas(&self) -> GString {
        self.field_canvas_probe()
    }

    #[func]
    fn debug_field_upload_matches(&self) -> bool {
        self.field_upload_matches_probe()
    }

    #[func]
    fn debug_field_canvas_rgba(&self) -> PackedByteArray {
        self.field_canvas_rgba_probe()
    }
}

#[godot_api]
impl INode2D for Field {
    fn init(base: Base<Node2D>) -> Self {
        Field {
            base,
            session: None,
            pack_assets: pack_assets::PackAssets::default(),
            tape_frames: 0,
            tape_last_pad: None,
            tape_save_writes: [0; 3],
            field_plane: field_canvas::FieldPlane::default(),
            presenter: Rc::new(RefCell::new(PresentationState::default())),
            debug_music: DebugMusicCue::default(),
            window_plane: window_plane::WindowPlaneHost::default(),
            stage_plane: stage_plane::StagePlaneHost::default(),
            defer_stage_upload: false,
            camera: None,
            status_presentation: field_status::StatusPresentation::default(),
            mod_title_state: None,
            title_mods: None,
            mod_error_screen: None,
            title_slot_details: None,
            smooth_camera: smooth_camera::SmoothCamera::default(),
            harness: HarnessStepper::default(),
            retail_pace_logged: false,
            dialogue_pad: Pad::NEUTRAL,
            letterbox: Vec::new(),
            transition_nodes: Vec::new(),
            fade: Default::default(),
            display_off: None,
            audio: None,
            settings_store: settings_store::SettingsStore::default(),
            viewport_mask: Vec::new(),
            pillarbox: None,
            post_process: None,
            options_ui: None,
            options_key_down: false,
            pause_ui: None,
            shell_hud: None,
            shell_state: shell_hud::ShellRuntimeState::default(),
            toast_layer: None,
            hot_reload: hot_reload::DevHotReload::default(),
        }
    }

    fn on_notification(&mut self, what: CanvasItemNotification) {
        self.handle_window_notification(what);
        if what == CanvasItemNotification::EXIT_TREE {
            self.dispose_title_slot_details();
            if let Some(post_process) = self.post_process.as_mut() {
                post_process.bind_mut().shutdown();
            }
            self.post_process = None;
            if let Some(pillarbox) = self.pillarbox.as_mut() {
                pillarbox.bind_mut().shutdown();
            }
            self.pillarbox = None;
            if let Some(audio) = self.audio.as_mut() {
                audio.shutdown();
            }
            self.audio = None;
        }
    }

    fn ready(&mut self) {
        if self_check::is_requested_from_os() {
            let code = self_check::run_and_report();
            self.base().get_tree().quit_ex().exit_code(code).done();
            return;
        }
        self.harness = HarnessStepper::new(
            debug_config::selectors().clone(),
            debug_config::shot_schedule_state().clone(),
        );
        // One pack selects every loader below, including battle art: an
        // installed game's in its user data folder, a checkout's own, or the
        // one PSIV_RUNTIME_PACK names (`install.rs`).
        let install = install::Install::current();
        let (selected, overridden) = install::pack_directory(&install);
        let paths = install::PackPaths::of(selected);
        let base_pack = paths.read;
        if overridden {
            godot_print!("runtime pack override: {}", base_pack.display());
        }
        let source = install::current_mod_source(&install);
        let folder = mod_boot::folder_catalog(&install, &base_pack);
        let scan = mod_boot::migration_scan(&folder);
        self.settings_store = settings_store::SettingsStore::load(&install, &scan);
        input_remap::sync_input_map(
            &self.settings_store.settings().input,
            self.settings_store.is_verification_neutral(),
        );
        let Some(mut mod_boot) = self.apply_mods_or_show_error(source, folder, &base_pack) else {
            return;
        };
        // Everything the run needs from its pack loads here, before the
        // title: a pack an older release built goes to setup, not to a
        // failure at the first battle (`install::StartupPack`).
        let validated = mod_boot.validated.take();
        let install::StartupPack {
            data,
            battle: validated_battle,
            command_art,
        } = match install::StartupPack::load(self.pack_assets.overlay(), validated) {
            Ok(pack) => pack,
            Err(e) => {
                let problem = install::pack_load_problem(&base_pack, &e);
                if let Some(problem) = &problem {
                    godot_error!(
                        "runtime pack failed to load from {}: {problem}",
                        self.pack_assets.display_root()
                    );
                }
                let setup =
                    pack_setup::PackSetup::create(install, paths.rebuild, overridden, problem);
                self.base_mut().add_child(&setup);
                return;
            }
        };

        // Where the pack's own first control is — Chaz alone in
        // PiataAcademy_F1, facing down (game_start.json), the cell the
        // cartridge hands over on — is the runtime's own business now:
        // `Session::start(...).power_on()`/`field()` derive it, with the
        // runtime's fallback for a pack that predates game-start extraction.
        // The run's directory policy, resolved once: every session below gets
        // the store the policy answered with.
        let resolved_save = session_store(&mod_boot.overlay);
        let store = resolved_save.store;
        self.mod_title_state = Some(
            mod_ui::ModTitleState::from_store(
                mod_boot.source.clone(),
                &base_pack,
                &mod_boot.overlay,
                &self.settings_store,
            )
            .with_saves(
                store.as_ref().map(|s| s.directory().to_path_buf()),
                resolved_save.notice,
            ),
        );
        let battle_rng = self.core_battle_rng();
        let boot_options = BootOptions {
            store: store.as_ref(),
            mod_scenes: Some(mod_boot.overlay.mod_scenes()),
            entry_override: mod_boot.overlay.entry_override(),
            battle_rng,
            step_frames: StepFrames::default(),
        };
        let Some(mut session) = boot_field_session(data, &boot_options) else {
            return;
        };
        self.configure_battles(&mut session, validated_battle, command_art);
        for error in self
            .presenter
            .borrow_mut()
            .configure_manifest(self.pack_assets.overlay())
        {
            godot_error!("{error}");
        }

        let field_sprite = self.field_plane.alloc_sprite();
        self.base_mut().add_child(&field_sprite);

        let mut camera = Camera2D::new_alloc();
        camera.set_zoom(Vector2::new(3.0, 3.0));
        self.base_mut().add_child(&camera);
        camera.make_current();
        self.camera = Some(camera);

        let set = session.runtime().dialogue_pack().clone();

        let window_sprite = self.window_plane.alloc_sprite();
        self.base_mut().add_child(&window_sprite);
        self.window_plane.configure(&self.pack_assets, &set);

        let stage_sprite = self.stage_plane.alloc_stage_sprite();
        self.base_mut().add_child(&stage_sprite);
        self.stage_plane.configure(&set, self.pack_assets.overlay());

        let ready_map = session.runtime().map_id().0;
        let ready_cell = session.runtime().state().cell();
        let sound_bank = match audio::sound_bank_from_data(session.runtime().data().sound()) {
            Ok(bank) => bank,
            Err(error) => {
                godot_error!("sound records failed to resolve: {error}");
                psiv_sound::SoundBank::default()
            }
        };
        let mut audio = audio::AudioOutput::new(
            sound_bank,
            self.pack_assets.clone(),
            session.runtime().data().sound(),
        );
        audio.apply_settings(&self.settings_store.settings().audio);
        let debug_audio = audio.has_debug_override();
        audio.attach_to(&mut self.base_mut());
        if debug_audio {
            audio.start();
        }
        self.audio = Some(audio);
        let _ = self.presenter.borrow_mut().enter_field(&session);
        self.session = Some(session);

        let pb = pillarbox::PillarboxLayer::create();
        self.base_mut().add_child(&pb);
        self.pillarbox = Some(pb);

        let pp = post_process::PostProcessLayer::create();
        self.base_mut().add_child(&pp);
        self.post_process = Some(pp);

        let hud = shell_hud::ShellHud::create();
        self.base_mut().add_child(&hud);
        self.shell_hud = Some(hud);

        let pause = pause_ui::PauseDrawer::create(self.settings_store.settings().clone());
        self.base_mut().add_child(&pause);
        self.pause_ui = Some(pause);

        let opts = options_ui::OptionsOverlay::create(self.settings_store.settings().clone());
        self.base_mut().add_child(&opts);
        self.options_ui = Some(opts);

        let mut toast = shell_ui::ToastLayer::create();
        toast
            .bind_mut()
            .set_suppressed(self.settings_store.is_verification_neutral());
        self.base_mut().add_child(&toast);
        self.toast_layer = Some(toast);
        self.announce_settings_status();

        if debug_audio {
            godot_print!("debug: audio override started at {SAMPLE_RATE} Hz");
        }
        let apply_window = !self.settings_store.is_verification_neutral();
        self.apply_live_settings(apply_window, apply_window);
        self.sync_qol_settings();
        self.prepare_field_map();
        self.play_map_music();
        self.sync_visuals();
        self.snap_smooth_camera();
        self.sync_viewport();
        self.sync_transition();
        self.init_dev_hot_reload();
        godot_print!(
            "PSIV field ready: map {:#05x}, party at ({}, {})",
            ready_map,
            ready_cell.x,
            ready_cell.y
        );
    }

    fn process(&mut self, _delta: f64) {
        self.apply_smooth_camera_presentation();
    }

    fn physics_process(&mut self, _delta: f64) {
        if let Some(audio) = self.audio.as_mut() {
            audio.fill();
        }
        let options_open = self.poll_options_and_apply();
        self.sync_qol_settings();
        let shell_paused = self.poll_pause_and_shell();
        self.poll_dev_hot_reload(options_open || shell_paused);
        if options_open || shell_paused {
            self.sync_viewport();
            return;
        }
        if self
            .session
            .as_ref()
            .is_some_and(|session| session.title().is_some())
        {
            if self.title_mods_modal_open() {
                self.sync_display(false);
                self.sync_viewport();
                return;
            }
            self.capture_pending_before_tick();
            let _ = self.step_harness_tick();
            self.sync_display(false);
            self.sync_viewport();
            return;
        }
        if self.session.is_none() {
            self.sync_viewport();
            return;
        }
        let steps = self.turbo_steps();
        let step0_shot_armed = self.harness.has_shot_selector();
        for step in 0..steps {
            self.defer_stage_upload =
                steps > 1 && step + 1 < steps && !(step == 0 && step0_shot_armed);
            if step == 0 {
                self.capture_pending_before_tick();
            }
            let Some(driver) = self.step_harness_tick() else {
                break;
            };
            self.sync_display(driver.uses_field_display());
        }
        self.defer_stage_upload = false;
        self.record_smooth_camera_tick();
        self.sync_viewport();
    }
}

impl Field {
    /// Displays a non-blocking top-right notification toast when not verification-neutral.
    pub(crate) fn show_toast(&mut self, tone: shell_ui::ToastTone, title: &str, detail: &str) {
        if self.settings_store.is_verification_neutral() {
            return;
        }
        if let Some(toast) = self.toast_layer.as_mut() {
            toast.bind_mut().push(tone, title, detail);
        }
    }

    /// The runtime behind the session, for what the shell reads.
    pub(crate) fn runtime(&self) -> Option<&psiv_runtime::Runtime> {
        self.session.as_ref().map(Session::runtime)
    }
}
