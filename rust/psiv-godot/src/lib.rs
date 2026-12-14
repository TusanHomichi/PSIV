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
mod camp;
mod cram_art;
mod cutscene;
#[path = "debug.rs"]
mod debug;
mod debug_config;
mod destination;
mod dialogue;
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
mod job_board;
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
mod shop;
mod smooth_camera;
#[path = "sound_hooks.rs"]
mod sound_hooks;
mod tape_feed;
#[cfg(test)]
pub(crate) mod test_support;
mod title;
mod title_bridge;
mod transitions;
mod viewport;
mod window_layer;
mod window_palette;
mod world_map;
use battle::BattleScreen;
use boot::title_bypassed;
use camp::CampMenu;
use cutscene::{CutsceneLayer, DebugMusicCue};
use debug_config::DebugVar;
use destination::DestinationScreen;
use dialogue::DialogueWindow;
use input::requested_save_slot;
use job_board::JobBoardScreen;
use save_dir::session_store;
use shop::ShopWindow;
use world_map::WorldMapScreen;

use psiv_core::StepFrames;
use psiv_data::GameData;
use psiv_frame::battle::stage::BattleDriver;
use psiv_frame::presenter::{PresentationState, TickToken};
use psiv_runtime::{Pad, SaveStore, Session};
use psiv_sound::SAMPLE_RATE;

/// Single shared [`PresentationState`] owned by [`Field`] and borrowed
/// read-only by [`BattleScreen`], [`CutsceneLayer`] and `TextPlaneLayer`.
pub(crate) type SharedPresentation = Rc<RefCell<PresentationState>>;

struct PsivExtension;

#[gdextension]
unsafe impl ExtensionLibrary for PsivExtension {}

/// The cinema letterbox: four bars, made the first time a scene needs them.
pub(crate) const LETTERBOX_BARS: usize = 4;

/// The shell's configuration of a session it did not build itself — a runtime
/// fixture (`psiv_runtime::camp_fixture`, `scene_fixture`): the run's store and
/// the harness switches.
///
/// A session the shell builds through `psiv_runtime::Session::start` gets the
/// same configuration from the constructor
/// (`with_saves`, `with_title_autostart`, `with_scene_dialogue_autoclose`),
/// because the title reads its switch and its slot rows as it installs.
pub(crate) fn configure_session(mut session: Session, store: Option<SaveStore>) -> Session {
    if let Some(store) = store {
        session.set_save_store(store);
    }
    session.set_scene_dialogue_autoclose(scene_dialogue_autoclose());
    session.set_title_autostart(title_autostart());
    session
}

fn configure_fixture(session: Session, config: &boot::BootSessionConfig<'_>) -> Session {
    let mut session = configure_session(session, config.store.cloned());
    session.set_battle_rng(config.battle_rng);
    session
}

/// The fixtures are the runtime's (`psiv_runtime::camp_fixture`,
/// `scene_fixture`): they build their own session from the retail initializer,
/// so no shell ever needs a mutable runtime for one. The slot load stays the
/// fallback behind them, and it stays lazy: a debug run must not touch a save
/// directory it never asked for.
fn boot_session(
    data: GameData,
    boot_config: &boot::BootSessionConfig<'_>,
    starts_at_title: bool,
) -> Option<Session> {
    if crate::boot::debug_camp_fixture() {
        let fixture = if crate::boot::debug_camp_telepipe() {
            psiv_runtime::camp_travel_fixture
        } else {
            psiv_runtime::camp_fixture
        };
        return match fixture(data, StepFrames::default()) {
            Ok(session) => Some(configure_fixture(session, boot_config)),
            Err(error) => {
                godot_error!("debug scene runtime failed: {error}");
                None
            }
        };
    }
    if debug_config::present(DebugVar::EncounterEntry) {
        return match psiv_runtime::encounter_entry_fixture(data, StepFrames::default()) {
            Ok(session) => Some(configure_fixture(session, boot_config)),
            Err(error) => {
                godot_error!("debug encounter fixture failed: {error}");
                None
            }
        };
    }
    if let Some(Ok(session)) = debug_config::hex_u16(DebugVar::Event)
        .and_then(|event| psiv_runtime::scene_fixture(data.clone(), event, StepFrames::default()))
    {
        return Some(configure_fixture(session, boot_config));
    }
    if let Some(session) =
        requested_save_slot().and_then(|slot| load_requested_slot(&data, slot, boot_config))
    {
        return Some(session);
    }
    // The shell's own boot, through the runtime's constructors: retail powers
    // on into the title (`MainGameProgram`, ps4.asm:349; `GameMode_Title`,
    // ps4.asm:86206), and a selector that must reach its surface now takes the
    // same boot with no front door. The run's configuration rides on the
    // constructor, because the title reads its slot rows and its autostart
    // switch as it installs.
    let start = boot::configured_start(data, boot_config);
    let built = if starts_at_title {
        start.power_on()
    } else {
        start.field()
    };
    match built {
        Ok(session) => Some(session),
        Err(error) => {
            godot_error!("runtime failed to start: {error}");
            None
        }
    }
}

/// `PSIV_DEBUG_TITLE_AUTOSTART=1`: the title walks its own phases to START, so
/// the new-game handoff is testable without an input device.
fn title_autostart() -> bool {
    debug_config::is_one(DebugVar::TitleAutostart)
}

pub(crate) fn retail_pace_enabled() -> bool {
    debug_config::is_one(DebugVar::AutocloseScene) && debug_config::is_one(DebugVar::RetailPace)
}

/// `PSIV_DEBUG_AUTOCLOSE_SCENE=1` without the retail pace: scene dialogue
/// lines are acknowledged unseen, for deterministic headless scene runs. Every
/// session the shell builds gets it once, at construction
/// ([`configure_session`], or the constructor's own setter).
fn scene_dialogue_autoclose() -> bool {
    debug_config::is_one(DebugVar::AutocloseScene) && !retail_pace_enabled()
}

/// Opens the slot named by `PSIV_LOAD_SLOT` for the field boot path.
///
/// The load is the session's own CONTINUE over the same [`SaveStore`]
/// (`Session::start(...).continue_slot`): a scripted run without
/// `PSIV_SAVE_DIR` is refused before any filesystem access, and the caller
/// starts a new game instead of reading a directory the run did not name.
fn load_requested_slot(
    data: &GameData,
    slot: usize,
    config: &boot::BootSessionConfig<'_>,
) -> Option<Session> {
    if config.store.is_none() {
        godot_error!("save boot for slot {} refused: no save directory", slot + 1);
        return None;
    }
    match boot::continue_requested_slot(data, slot, config) {
        Ok(session) => {
            godot_print!("save boot: loaded slot {}", slot + 1);
            Some(session)
        }
        Err(error) => {
            godot_error!(
                "save boot for slot {} failed: {error}; starting new game",
                slot + 1
            );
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
    /// The native windows' line-2 material and its debug override.
    window_line: field_visuals::WindowLineState,
    camera: Option<Gd<Camera2D>>,
    dialogue: Option<Gd<DialogueWindow>>,
    status_presentation: field_status::StatusPresentation,
    shop: Option<Gd<ShopWindow>>,
    destination: Option<Gd<DestinationScreen>>,
    world_map: Option<Gd<WorldMapScreen>>,
    job_board: Option<Gd<JobBoardScreen>>,
    camp_menu: Option<Gd<CampMenu>>,
    title: Option<title::TitleScreen>,
    /// The title's art failed to build once; a pack does not change while the
    /// game runs, so it is not rebuilt every title frame.
    title_build_failed: bool,
    mod_title_state: Option<mod_ui::ModTitleState>,
    title_mods: Option<Gd<mod_ui::TitleModsOverlay>>,
    mod_error_screen: Option<Gd<mod_ui::ModErrorScreen>>,
    title_slot_details: Option<title_bridge::TitleSlotDetailPanel>,
    smooth_camera: smooth_camera::SmoothCamera,
    battle_screen: Option<Gd<BattleScreen>>,
    battle_field_visibility: Option<battle::FieldVisibility>,
    /// Staged scene planes and the opening cinematic surface.
    cutscene_layer: Option<Gd<CutsceneLayer>>,
    /// Cinema-mode bars, shown while a scene or battle owns the authentic
    /// 320x224 frame. Four bars are needed in the wide field viewport: the
    /// extra horizontal margins are just as real as the top and bottom ones.
    letterbox: Vec<Gd<godot::classes::ColorRect>>,
    /// ColorRect pieces used by the active transition cover.
    transition_nodes: Vec<Gd<ColorRect>>,
    fade: transitions::FadeMaterial,
    /// The rect drawn while the display bit is off (`display.rs`).
    display_off: Option<Gd<ColorRect>>,
    /// The character id whose sheet the leader sprite currently uses.
    leader_char: u8,
    /// The retail pace's dismiss hold: used only when the debug autoclose
    /// harness is explicitly put back on retail cadence.
    retail_pace: psiv_runtime::RetailPace,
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
            window_line: field_visuals::WindowLineState::default(),
            camera: None,
            dialogue: None,
            status_presentation: field_status::StatusPresentation::default(),
            shop: None,
            destination: None,
            world_map: None,
            job_board: None,
            camp_menu: None,
            title: None,
            title_build_failed: false,
            mod_title_state: None,
            title_mods: None,
            mod_error_screen: None,
            title_slot_details: None,
            smooth_camera: smooth_camera::SmoothCamera::default(),
            battle_screen: None,
            battle_field_visibility: None,
            cutscene_layer: None,
            retail_pace: psiv_runtime::RetailPace::default(),
            retail_pace_logged: false,
            dialogue_pad: Pad::NEUTRAL,
            letterbox: Vec::new(),
            transition_nodes: Vec::new(),
            fade: Default::default(),
            display_off: None,
            leader_char: 0,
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
        let starts_at_title = !title_bypassed();
        let boot_config = boot::BootSessionConfig {
            store: store.as_ref(),
            mod_scenes: mod_boot.overlay.mod_scenes(),
            entry_override: mod_boot.overlay.entry_override(),
            battle_rng,
            title_autostart: title_autostart(),
            scene_dialogue_autoclose: scene_dialogue_autoclose(),
        };
        let Some(mut session) = boot_session(data, &boot_config, starts_at_title) else {
            return;
        };
        let debug_vehicle = debug_config::value(DebugVar::VehicleIndex)
            .or_else(|| debug_config::value(DebugVar::Vehicle))
            .and_then(|value| value.parse::<u16>().ok())
            .filter(|index| (1..=3).contains(index))
            .or_else(|| debug_config::present(DebugVar::VehicleBattle).then_some(1));
        if let Some(index) = debug_vehicle {
            if let Err(error) = session.debug_mount_vehicle(index) {
                godot_error!("debug vehicle selector {index} failed: {error}");
                return;
            }
            let name = psiv_core::profile(index).map_or("UNKNOWN", |profile| profile.name);
            godot_print!("debug: {name} mounted (Vehicle_Index={index})");
        }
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

        // The title is additive presentation over the existing runtime, and
        // the session owns its flow (`Session::power_on` put it at the front
        // door above); this builds the nodes. All explicit save/debug
        // selectors keep their fast paths and never pay the front-door delay.
        let set = session.runtime().dialogue_pack().clone();
        if starts_at_title {
            self.title = title::TitleScreen::load(&self.pack_assets, session.runtime())
                .and_then(|art| title::TitleScreen::build(art, self.base_mut()));
            self.title_build_failed = self.title.is_none();
        }

        let mut window = DialogueWindow::new_alloc();
        window.bind_mut().configure(&self.pack_assets, &set);
        window.set_z_index(30);
        self.base_mut().add_child(&window);
        self.dialogue = Some(window);

        // One copy of the menu windows' art for the five screens that draw
        // them.
        let menu_chrome = crate::camp::load_chrome(&self.pack_assets, &set).map(Rc::new);
        let mut shop = ShopWindow::new_alloc();
        shop.bind_mut()
            .configure(&self.pack_assets, menu_chrome.clone());
        self.base_mut().add_child(&shop);
        self.shop = Some(shop);

        let mut destination = DestinationScreen::new_alloc();
        destination.bind_mut().configure(
            &self.pack_assets,
            menu_chrome.clone(),
            session.runtime().data().ship_menu().cloned(),
        );
        self.base_mut().add_child(&destination);
        self.destination = Some(destination);

        let mut world_map = WorldMapScreen::new_alloc();
        world_map
            .bind_mut()
            .configure(&self.pack_assets, menu_chrome.clone());
        self.base_mut().add_child(&world_map);
        self.world_map = Some(world_map);

        let mut job_board = JobBoardScreen::new_alloc();
        job_board.bind_mut().configure(
            menu_chrome.clone(),
            session.runtime().data().guild().cloned(),
        );
        self.base_mut().add_child(&job_board);
        self.job_board = Some(job_board);

        let mut camp = CampMenu::new_alloc();
        camp.bind_mut().configure(&self.pack_assets, menu_chrome);
        self.base_mut().add_child(&camp);
        self.camp_menu = Some(camp);

        // Scene presentation has its own plane stack. It is intentionally
        // separate from DialogueWindow: Panel_Create writes the VDP planes
        // directly and only exposes a new stack on DmaPlanes.
        let mut cutscene_layer = CutsceneLayer::new_alloc();
        {
            let mut state = self.presenter.borrow_mut();
            cutscene_layer
                .bind_mut()
                .configure(&self.pack_assets, &set, state.scene_window_mut());
        }
        if let Some(assets) = session.runtime().data().ending_credits() {
            cutscene_layer
                .bind_mut()
                .configure_credits(assets, &self.pack_assets, &set.font);
        }
        cutscene_layer
            .bind_mut()
            .set_presenter(Rc::clone(&self.presenter));
        self.base_mut().add_child(&cutscene_layer);
        self.cutscene_layer = Some(cutscene_layer);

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
        let boot_effects = self.presenter.borrow_mut().enter_field(&session);
        self.session = Some(session);
        self.attach_window_line();
        self.sync_cram_gpu(boot_effects.cram_changed);
        self.sync_cutscene_layer(
            boot_effects.cram_changed,
            boot_effects.text_changed,
            false,
            boot_effects.cutscene_changed,
        );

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
            let token = self.begin_presentation_tick();
            let pad = self.frame_pad();
            let _ = self.drive_observed_frame(token, pad, false);
            self.sync_display(false);
            self.sync_viewport();
            return;
        }
        let steps = self.turbo_steps();
        for step in 0..steps {
            let token = self.begin_presentation_tick();
            if step == 0 {
                self.debug_hooks_tick();
            }

            match self.battle_driver() {
                BattleDriver::Fixture => {
                    let effects = self
                        .presenter
                        .borrow_mut()
                        .advance_battle_fixture(token, &self.pack_assets);
                    self.apply_host_effects(effects);
                    if step == 0 {
                        self.capture_debug_shot();
                    }
                    self.sync_display(false);
                }
                BattleDriver::Loading => {
                    let window_open = self
                        .session
                        .as_ref()
                        .is_some_and(|session| session.runtime().dialogue_open());
                    let pad = self.frame_pad();
                    if !window_open {
                        self.retail_pace.window_closed();
                    }
                    let _ = self.drive_observed_frame(token, pad, true);
                    if step == 0 {
                        self.capture_debug_shot();
                    }
                    self.sync_display(false);
                }
                BattleDriver::Session => {
                    let pad = self.frame_pad();
                    let _ = self.drive_observed_frame(token, pad, true);
                    if step == 0 {
                        self.capture_debug_shot();
                    }
                    self.sync_display(false);
                }
                BattleDriver::Field | BattleDriver::GameOverHold => {
                    let window_open = self
                        .session
                        .as_ref()
                        .is_some_and(|session| session.runtime().dialogue_open());
                    let pad = self.frame_pad();
                    if !window_open {
                        self.retail_pace.window_closed();
                    }
                    let _ = self.drive_observed_frame(token, pad, true);
                    self.sync_display(true);
                }
            }
        }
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

    /// One unpaused step, before debug hooks, session input or display.
    fn begin_presentation_tick(&mut self) -> TickToken {
        let activity = self.session.as_ref().map(Session::activity);
        let token = self.presenter.borrow_mut().begin_tick(activity);
        self.clear_poison_flash();
        self.sync_transition();
        self.sync_cutscene_layer(
            false,
            token.text_plane_ticked(),
            false,
            token.red_flash_ticked(),
        );
        if let Some(layer) = self.cutscene_layer.as_mut() {
            layer.bind_mut().place();
        }
        token
    }

    /// One observation point around every real session invocation. The title
    /// dispatch excludes its bootstrap frames; field and battle dispatches
    /// both count through this same adapter after the call returned.
    pub(crate) fn session_frame(
        &mut self,
        pad: Pad,
        gameplay: bool,
    ) -> Option<psiv_runtime::Frame> {
        let frame = self.session.as_mut()?.frame(pad);
        if gameplay {
            self.tape_frames = self.tape_frames.saturating_add(1);
            self.tape_last_pad = Some(pad.bits());
            if let Some(slot) = frame.camp_save_written
                && let Some(count) = self.tape_save_writes.get_mut(slot)
            {
                *count = count.saturating_add(1);
            }
        }
        Some(frame)
    }

    /// The runtime behind the session, for what the shell reads.
    pub(crate) fn runtime(&self) -> Option<&psiv_runtime::Runtime> {
        self.session.as_ref().map(Session::runtime)
    }

    /// Tracks the party leader's character id on party/roster changes and map
    /// loads for diagnostics (`debug_play_state`, `capture_debug_state`).
    pub(crate) fn sync_leader_char(&mut self) {
        let leader = self
            .runtime()
            .and_then(|runtime| runtime.game().party_slot(0))
            .map(|c| c.0)
            .unwrap_or(0);
        if leader != self.leader_char {
            self.leader_char = leader;
            godot_print!("party leader is now sheet {leader}");
        }
    }
}
