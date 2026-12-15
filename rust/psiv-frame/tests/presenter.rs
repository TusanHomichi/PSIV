//! Portable zero-private-input Rust caller and discriminating invariant suite
//! for [`psiv_frame::presenter::PresentationState`] against the committed MIT
//! sandbox pack (`packs/sandbox/`, no ROM or private inputs).

use std::cell::RefCell;
use std::collections::BTreeMap;

use psiv_core::{Direction, Input, PresentationOp, SceneOp};
use psiv_data::color::IndexLayout;
use psiv_data::{BattleFiles, GameData, PackOverlay, parse_scene_script};
use psiv_frame::battle::art::Pictures;
use psiv_frame::battle::setup::BattleSetup;
use psiv_frame::battle::stage::{BattleDriver, BattleEntered, Stage};
use psiv_frame::field::{FieldCanvas, FieldObject, FieldViewport};
use psiv_frame::presenter::{
    CameraTarget, HostAudio, PresentationState, SABOTAGE_ALARM_RED_FRAMES, ZIO_EYES_RED_FRAMES,
};
use psiv_frame::scene::planes::{OpeningPlane, ScenePanels, ScenePictureLayer};
use psiv_frame::software::Renderer;
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::{HEIGHT, Rect, WIDTH};
use psiv_pack::png;
use psiv_runtime::{
    BattleView, Button, DialogueAction, DialogueSignal, Frame, Pad, RuntimeEvent, Session,
};
use serde_json::{Value, json};

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

/// Interactive-style battle asset source over `packs/sandbox/` matching
/// `psiv-godot`'s `PackAssets` leniency for non-CRAM sandbox art.
struct SandboxPictures {
    overlay: PackOverlay,
    diagnostics: RefCell<Vec<String>>,
}

impl SandboxPictures {
    fn new(overlay: PackOverlay) -> Self {
        Self {
            overlay,
            diagnostics: RefCell::new(Vec::new()),
        }
    }
}

impl Pictures for SandboxPictures {
    fn sheet(&self, path: &str) -> Result<Sheet, String> {
        self.overlay.sheet(path)
    }

    fn invalid_art(&self, error: String) -> Result<(), String> {
        self.diagnostics.borrow_mut().push(error);
        Ok(())
    }

    fn unknown_colour(&self, path: &str) -> Result<(), String> {
        self.diagnostics
            .borrow_mut()
            .push(format!("unknown_colour:{path}"));
        Ok(())
    }
}

fn sandbox_setup(
    enable_battles: bool,
    mod_scenes: BTreeMap<u16, psiv_data::DataSceneProgram>,
) -> (
    PackOverlay,
    SandboxPictures,
    Session,
    Renderer,
    PresentationState,
) {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).expect("sandbox game data loads");
    let renderer = Renderer::load(&data, &overlay).expect("sandbox renderer loads");
    let mut start = Session::start(data);
    if !mod_scenes.is_empty() {
        start = start.with_mod_scenes(mod_scenes);
    }
    let mut session = start.field().expect("sandbox field boots");
    let assets = SandboxPictures::new(overlay.clone());
    let mut presenter = PresentationState::default();
    let manifest_errors = presenter.configure_manifest(&overlay);
    assert!(
        manifest_errors.is_empty(),
        "unexpected manifest errors: {manifest_errors:?}"
    );
    if enable_battles {
        let files = BattleFiles::load_overlay(&overlay).expect("sandbox battle files load");
        session
            .enable_battles(&files)
            .expect("sandbox battles enable");
        let command_art =
            psiv_data::CommandUiArt::load_overlay(&overlay).expect("sandbox command art loads");
        let stage = Stage::load_with(
            &overlay,
            &assets,
            session.runtime().dialogue_pack(),
            &command_art,
        )
        .expect("sandbox battle stage loads");
        presenter.set_stage(stage);
    }
    (overlay, assets, session, renderer, presenter)
}

#[test]
fn camp_keeps_the_field_aperture_but_stops_interpolation() {
    let (_, assets, mut session, _, mut state) = sandbox_setup(true, BTreeMap::new());
    let _ = state.enter_field(&session);
    // The entry fade also disables interpolation. Finish it before isolating Camp.
    for _ in 0..240 {
        if state.display().transition().is_none() {
            break;
        }
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }
    assert!(state.display().transition().is_none());
    assert!(state.can_expand_field(&session));
    assert!(state.can_interpolate_camera(&session));
    assert!(session.open_camp_menu());
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(session.camp_view().is_some());
    assert!(state.can_expand_field(&session));
    assert!(!state.can_interpolate_camera(&session));

    let _ = session.start_title();
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(session.title().is_some());
    assert!(!state.can_expand_field(&session));
    assert!(!state.can_interpolate_camera(&session));
}

#[test]
fn rejected_battle_start_exposes_the_recovered_field_in_the_same_tick() {
    let (_, assets, mut session, _, mut state) = sandbox_setup(true, BTreeMap::new());
    state.set_stage(Stage::default());
    let _ = state.enter_field(&session);
    let event = session.debug_encounter_entry(0);
    let _ = state.observe_events(&session, &[event]);
    for _ in 0..240 {
        let effects = state.step(&mut session, Pad::NEUTRAL, &assets);
        if effects.battle.abort_battle {
            assert!(effects.battle.error.is_some());
            assert!(effects.field_sampled);
            assert!(!session.battle_active());
            assert!(state.animated_field(&session).is_some());
            let _ = session.frame(Pad::NEUTRAL);
            assert!(state.animated_field(&session).is_none());
            return;
        }
    }
    panic!("an unconfigured battle stage must reject encounter entry");
}

#[test]
fn delayed_battle_errors_cannot_cancel_another_encounter() {
    let (_, assets, mut session, _, mut state) = sandbox_setup(true, BTreeMap::new());
    state.set_stage(Stage::default());
    let _ = state.enter_field(&session);
    let frame = session.debug_battle(0);
    let mut effects = state.observe_battle_frame(&assets, &session, frame);
    assert!(effects.battle.abort_battle);
    let mut stale = effects.clone();
    state.recover_failed_battle(&mut session, &mut effects);
    assert!(!session.battle_active());
    assert!(effects.field_sampled);
    assert!(!state.is_synced_with(&session));
    let _ = session.debug_battle(0);
    assert!(session.battle_active());
    state.recover_failed_battle(&mut session, &mut stale);
    assert!(session.battle_active());
    assert!(!stale.field_sampled);
}

fn copy_dir(src: &std::path::Path, dst: &std::path::Path) {
    std::fs::create_dir_all(dst).unwrap();
    for entry in std::fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let target = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn indexed_solid_png(width: u32, height: u32, color: [u8; 3]) -> Vec<u8> {
    let mut palette = vec![[0, 0, 0]; 16];
    palette[1] = color;
    let pixels = vec![1u8; (width * height) as usize];
    png::encode_indexed(width, height, &pixels, &palette, &[0]).expect("indexed PNG encodes")
}

/// Second portable zero-private-input Rust caller: drives field ticks, battle
/// loading, battle frames and escape return through `PresentationState::step`,
/// verifying clock-free repeatable draws, skipped-draw equivalence and stale
/// session refusal.
#[test]
fn portable_caller_observes_once_and_renders_clock_free_field_and_battle() {
    let (overlay, assets, mut session_a, renderer, mut state_a) =
        sandbox_setup(true, BTreeMap::new());
    let (_overlay_b, assets_b, mut session_b, _renderer_b, mut state_b) =
        sandbox_setup(true, BTreeMap::new());

    let boot_a = state_a.enter_field(&session_a);
    let _boot_b = state_b.enter_field(&session_b);
    assert!(boot_a.field_sampled);
    assert!(matches!(boot_a.camera_target, CameraTarget::Field(_, _)));

    // Advance past the GameStart wipe; caller A draws every frame, caller B
    // skips intermediate draws. Both must land on identical ticks and pixels.
    let mut canvas_a = FieldCanvas::new();
    let vp = FieldViewport::for_session(&session_a);
    for _ in 0..24 {
        let eff_a = state_a.step(&mut session_a, Pad::NEUTRAL, &assets);
        let eff_b = state_b.step(&mut session_b, Pad::NEUTRAL, &assets_b);
        assert!(eff_a.field_sampled && eff_b.field_sampled);
        let field_a = state_a
            .animated_field(&session_a)
            .expect("observed field borrows cleanly");
        let _ = renderer.render_field(&field_a, &overlay).unwrap();
        let _ = canvas_a
            .present_live(
                &session_a,
                state_a.animation(),
                state_a.visuals(),
                &overlay,
                vp,
                None,
            )
            .unwrap();
    }

    let field_a1 = state_a.animated_field(&session_a).unwrap();
    let frame_a1 = renderer.render_field(&field_a1, &overlay).unwrap();
    let field_a2 = state_a.animated_field(&session_a).unwrap();
    let frame_a2 = renderer.render_field(&field_a2, &overlay).unwrap();
    let field_b = state_b.animated_field(&session_b).unwrap();
    let frame_b = renderer.render_field(&field_b, &overlay).unwrap();
    assert_eq!(state_a.tick(), state_b.tick());
    assert_eq!(
        frame_a1, frame_a2,
        "repeated read-only draw must be bit-identical"
    );
    assert_eq!(
        frame_a1, frame_b,
        "skipped draws must match drawing every tick"
    );

    // Negative control: `begin_tick` clears the observed snapshot until
    // `observe_frame` completes.
    let token = state_a.begin_tick(Some(session_a.activity()));
    assert!(
        state_a.animated_field(&session_a).is_none(),
        "mid-tick before observe_frame must not expose stale AnimatedField"
    );
    let next_frame = session_a.frame(Pad::NEUTRAL);
    let _ = state_a.observe_frame(token, &session_a, next_frame, &assets);
    assert!(state_a.animated_field(&session_a).is_some());

    // Negative control: advancing `session_b` without observing invalidates
    // `animated_field(&session_b)`.
    let _unobserved = session_b.frame(Pad::NEUTRAL);
    assert!(
        state_b.animated_field(&session_b).is_none(),
        "stale PresentationState must refuse an unobserved session advance"
    );

    // Drive encounter entry -> loading -> active battle -> RUN escape on
    // `state_a` through the single `PresentationState` boundary.
    let event = session_a.debug_encounter_entry(0x0000);
    let entry_effects = state_a.observe_events(&session_a, &[event]);
    assert!(
        entry_effects
            .audio
            .iter()
            .any(|cue| matches!(cue, HostAudio::Play(_))),
        "encounter roll emits battle music cue"
    );

    let mut saw_loading = false;
    let mut saw_active_battle = false;
    for _ in 0..240 {
        let _ = state_a.step(&mut session_a, Pad::NEUTRAL, &assets);
        if state_a.stage().loading() {
            saw_loading = true;
            let obs = state_a
                .observed_battle(&session_a)
                .expect("observed loading battle");
            let load_1 = renderer.render_battle(&obs, state_a.display()).unwrap();
            let load_2 = renderer.render_battle(&obs, state_a.display()).unwrap();
            assert_eq!(load_1, load_2);
            load_1.covered(FULL).unwrap();
        }
        if session_a.battle_active() && state_a.battle_active() && !state_a.stage().loading() {
            saw_active_battle = true;
            assert_eq!(state_a.driver(Some(&session_a)), BattleDriver::Session);
            let obs = state_a
                .observed_battle(&session_a)
                .expect("observed active battle");
            let battle_1 = renderer.render_battle(&obs, state_a.display()).unwrap();
            let battle_2 = renderer.render_battle(&obs, state_a.display()).unwrap();
            assert_eq!(battle_1, battle_2);
            battle_1.covered(FULL).unwrap();
            break;
        }
    }
    assert!(saw_loading, "encounter must enter loading stage");
    assert!(saw_active_battle, "loading must hand off to active battle");
    assert!(state_a.animated_field(&session_a).is_none());

    // Escape the sandbox battle via RUN (top menu cursor 2) and verify single
    // clean return to field + RestorePostBattleMusic.
    let mut closed = false;
    let mut restored_music = false;
    let mut press_toggle = false;
    for _ in 0..600 {
        let pad = if let Some(view) = state_a.stage().view() {
            press_toggle = !press_toggle;
            if view.ready && view.cursor != 2 {
                if press_toggle {
                    Pad::new(Button::Up)
                } else {
                    Pad::NEUTRAL
                }
            } else if press_toggle {
                Pad::new(Button::Speak)
            } else {
                Pad::NEUTRAL
            }
        } else {
            Pad::NEUTRAL
        };
        let eff = state_a.step(&mut session_a, pad, &assets);
        if eff.battle.closed {
            closed = true;
            assert!(
                eff.field_sampled,
                "closing battle samples returned field once"
            );
            restored_music = eff.audio.contains(&HostAudio::RestorePostBattleMusic);
            break;
        }
    }
    assert!(closed, "sandbox RUN must close battle presentation");
    assert!(
        restored_music,
        "closing a non-defeat battle emits RestorePostBattleMusic"
    );
    assert!(!state_a.battle_active());
    assert!(
        state_a.animated_field(&session_a).is_some(),
        "field borrows cleanly immediately after battle close"
    );
}

/// Temporary-node equal-feet-Y tie order is observed inside `observe_frame`,
/// never during `FieldCanvas::present_live`.
#[test]
fn temporary_slot_tie_order_is_observed_before_read_only_field_draws() {
    let scratch = psiv_testkit::scratch_dir("presenter-temp-slot");
    copy_dir(&psiv_testkit::sandbox_pack(), scratch.path());

    let sheet_rel = "presentation/temp_tie.png";
    std::fs::create_dir_all(scratch.join("presentation")).unwrap();
    std::fs::write(
        scratch.join(sheet_rel),
        indexed_solid_png(16, 16, [238, 0, 238]),
    )
    .unwrap();
    let panels_path = scratch.join("presentation/panels.json");
    let mut manifest: Value = if panels_path.exists() {
        serde_json::from_slice(&std::fs::read(&panels_path).unwrap()).unwrap()
    } else {
        json!({
            "panels": [],
            "scene_pictures": [],
            "portraits": [],
            "temporary_objects": []
        })
    };
    manifest["temporary_objects"] = json!([{
        "object_id": 0x035C,
        "art_tile": 0x03BA,
        "png": sheet_rel,
        "frame_width": 16,
        "frame_height": 16,
        "origin_x": 8,
        "origin_y": 16,
        "sequences": {
            "idle_down": {"frames": [{"index": 0, "duration_ticks": 8}]}
        }
    }]);
    std::fs::write(&panels_path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();

    let overlay = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).unwrap();
    let session = Session::start(data).field().unwrap();
    let assets = SandboxPictures::new(overlay.clone());

    let mut state = PresentationState::default();
    assert!(state.configure_manifest(&overlay).is_empty());
    let _ = state.enter_field(&session);

    let mut canvas = FieldCanvas::new();
    let vp = FieldViewport::for_session(&session);
    let initial = state.animated_field(&session).unwrap();
    canvas
        .render_presentation(&initial, state.visuals(), &overlay, vp)
        .unwrap();
    let leader_rect = canvas
        .sprites()
        .iter()
        .find(|s| s.object == FieldObject::Leader)
        .unwrap()
        .rect;
    let leader_anchor = (leader_rect.x + 8, leader_rect.y + leader_rect.height);

    let before_order = state.animation().sprite_order().clone();
    let token = state.begin_tick(Some(session.activity()));
    let mut frame = Frame::default();
    frame.events = vec![RuntimeEvent::ScenePresentation {
        op: SceneOp::CreateFieldObject {
            slot: 9,
            object_id: 0x035C,
            art_tile: 0x03BA,
            x: leader_anchor.0,
            y: leader_anchor.1,
        },
        panel_dialogue_mode: false,
    }];
    let effects = state.observe_synthetic_frame(token, &session, frame, &assets);
    assert!(effects.field_sampled);
    assert_ne!(
        state.animation().sprite_order(),
        &before_order,
        "observe_frame must record temporary slot 9 before any draw runs"
    );

    // Repeated read-only draws take `&PresentationState` and immediately prove
    // coverage on the equal-feet-Y tie without mutating order.
    let order_after_observe = state.animation().sprite_order().clone();
    let mut live_canvas = FieldCanvas::new();
    let first = live_canvas
        .present_live(
            &session,
            state.animation(),
            state.visuals(),
            &overlay,
            vp,
            None,
        )
        .unwrap();
    assert!(first.redrawn);
    let second = live_canvas
        .present_live(
            &session,
            state.animation(),
            state.visuals(),
            &overlay,
            vp,
            None,
        )
        .unwrap();
    assert!(!second.redrawn);
    assert_eq!(state.animation().sprite_order(), &order_after_observe);

    let observed = state.animated_field(&session).unwrap();
    canvas
        .render_presentation(&observed, state.visuals(), &overlay, vp)
        .unwrap();
    canvas
        .covered(leader_rect)
        .expect("pre-draw temporary slot observation resolves equal-feet-Y tie");
    assert_eq!(live_canvas.rgba(), canvas.rgba());
}

/// Regression negative check: when a battle entry load closes
/// inside a `FrameMode::Field` frame, `observe_frame` closes the stage and
/// samples the field **exactly once** with `frame.field_input`.
#[test]
fn battle_load_closing_in_field_frame_samples_field_exactly_once() {
    let (_overlay, assets, mut session, _renderer, mut state) =
        sandbox_setup(true, BTreeMap::new());
    let _ = state.enter_field(&session);

    // Enter a real battle loading sweep through `PresentationState`.
    let event = session.debug_encounter_entry(0x0000);
    let _ = state.observe_events(&session, &[event]);
    let mut entered_load = false;
    for _ in 0..80 {
        let eff = state.step(&mut session, Pad::NEUTRAL, &assets);
        if eff.battle.entered == Some(BattleEntered::Loading) {
            entered_load = true;
            break;
        }
    }
    assert!(entered_load && state.stage().loading());

    // A new entry starts its field sweep before the first load finished.
    // The previous load is gone without skipping any observation.
    let event = session.debug_encounter_entry(0x0000);
    let _ = state.observe_events(&session, &[event]);
    assert!(!session.battle_active());
    assert!(session.runtime().battle_load_view().is_none());
    assert!(state.stage().loading());
    let before_tick = state.tick();
    let token = state.begin_tick(Some(session.activity()));
    let mut frame = Frame::default();
    frame.field_input = Some(Input::Direction(Direction::Down));
    let effects = state.observe_synthetic_frame(token, &session, frame, &assets);

    assert_eq!(state.tick(), before_tick + 1);
    assert!(effects.battle.closed, "abandoned load closes cleanly");
    assert!(!state.battle_active());
    assert!(effects.field_sampled, "field sampled once after load close");
    assert!(
        effects.audio.contains(&HostAudio::RestorePostBattleMusic),
        "closed battle load restores post-battle music"
    );
    assert!(!state.letterbox());
    assert!(
        state.animated_field(&session).is_some(),
        "single post-close sample exposes valid AnimatedField"
    );
    // Negative check: `Stage::draw` on a closed stage fails and clears surface.
    let mut surface = Surface::default();
    assert!(state.stage().draw(&mut surface).is_err());
}

/// Negative check: `DmaPlanes` blanks the field map (`map_blanked = true`)
/// ONLY when a staged plane-A picture actually became visible; missing
/// `LoadArt` or an unstaged picture leaves `map_visible() == true`.
#[test]
fn dma_planes_blanks_field_map_only_when_picture_is_visible() {
    let (_overlay, assets, session, _renderer, mut state) = sandbox_setup(false, BTreeMap::new());
    let _ = state.enter_field(&session);

    const PIC_SOURCE: u32 = 0x0012_3400;
    const PIC_ART: u32 = 0x0012_0000;
    const PIC_TILE: u16 = 0x0100;
    state.register_picture(PIC_SOURCE, (PIC_ART, PIC_TILE));

    let send_ops = |state: &mut PresentationState, ops: Vec<SceneOp>| {
        let token = state.begin_tick(Some(session.activity()));
        let mut frame = Frame::default();
        frame.events = ops
            .into_iter()
            .map(|op| RuntimeEvent::ScenePresentation {
                op,
                panel_dialogue_mode: false,
            })
            .collect();
        state.observe_synthetic_frame(token, &session, frame, &assets)
    };

    // 1. DmaPlanes without any staged picture must NOT blank the map.
    let _ = send_ops(&mut state, vec![SceneOp::DmaPlanes]);
    assert_eq!(state.picture().visible(), None);
    assert!(!state.visuals().map_blanked());
    assert!(state.visuals().map_visible());

    // 2. LoadSceneAsset before LoadArt fails staging; DmaPlanes leaves map visible.
    let missing = send_ops(
        &mut state,
        vec![
            SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr: PIC_SOURCE,
                destination_ram: 0xFFFF_8000,
            }),
            SceneOp::DmaPlanes,
        ],
    );
    assert!(!missing.errors.is_empty());
    assert_eq!(state.picture().visible(), None);
    assert!(state.visuals().map_visible());

    // 3. LoadArt + LoadSceneAsset + DmaPlanes shows picture and blanks field map.
    let shown = send_ops(
        &mut state,
        vec![
            SceneOp::LoadArt {
                rom_addr: PIC_ART,
                tile: PIC_TILE,
            },
            SceneOp::Presentation(PresentationOp::LoadSceneAsset {
                source_rom_addr: PIC_SOURCE,
                destination_ram: 0xFFFF_8000,
            }),
            SceneOp::DmaPlanes,
        ],
    );
    assert!(shown.errors.is_empty());
    assert_eq!(state.picture().visible(), Some(PIC_SOURCE));
    assert!(state.visuals().map_blanked());
    assert!(!state.visuals().map_visible());

    // Reconcile a `ScenePictureLayer` cache with `&PresentationState` and verify
    // `ReloadMapChunks` clears both the picture and resident cache immediately.
    let scratch = psiv_testkit::scratch_dir("presenter-pic-residency");
    std::fs::write(
        scratch.join("pic.png"),
        indexed_solid_png(16, 16, [0, 238, 0]),
    )
    .unwrap();
    let pic_overlay = PackOverlay::base(scratch.path());
    let mut pic_cache = ScenePictureLayer::default();
    pic_cache.register(PIC_SOURCE, (PIC_ART, PIC_TILE), (0, 0), "pic.png".into());
    assert!(pic_cache.reconcile_visible(state.picture().visible()));
    let _ = pic_cache.sync(Some(state.cram()), &pic_overlay).unwrap();
    assert_eq!(pic_cache.residency().images, 1);

    let _ = send_ops(
        &mut state,
        vec![SceneOp::Presentation(PresentationOp::ReloadMapChunks)],
    );
    assert_eq!(state.picture().visible(), None);
    assert!(state.visuals().map_visible());
    assert!(pic_cache.reconcile_visible(state.picture().visible()));
    assert_eq!(pic_cache.residency().images, 0);
    assert_eq!(pic_cache.residency().surface_bytes, 0);
}

/// Negative check: `DialogueSignal::Closed` clears panels ONLY for
/// `DialogueWindow::Standard`, preserving panels for `Retained` and `Cutscene5`.
#[test]
fn dialogue_closed_clears_panels_only_for_standard_window() {
    let run_window_case = |window_name: &str| -> Vec<u16> {
        let script = format!(
            "scene 0x9001\nset_dialogue_tree tree:1\npanel_create 0x0001\ndma_planes\ndialogue 0 {window_name}\nwait 10\nend\n"
        );
        let program = parse_scene_script(&script).expect("test scene script parses");
        let mut mod_scenes = BTreeMap::new();
        mod_scenes.insert(0x9001, program);

        let (_overlay, assets, mut session, _renderer, mut state) =
            sandbox_setup(false, mod_scenes);
        state.register_panel(0x0001);
        let _ = state.enter_field(&session);

        assert!(session.debug_start_event(0x9001));
        let mut saw_panel_visible = false;
        let mut press_toggle = false;
        for _ in 0..200 {
            let open = session.runtime().dialogue_open();
            let pad = if open {
                press_toggle = !press_toggle;
                if press_toggle {
                    Pad::new(Button::Speak)
                } else {
                    Pad::NEUTRAL
                }
            } else {
                Pad::NEUTRAL
            };
            let token = state.begin_tick(Some(session.activity()));
            let frame = session.frame(pad);
            let closed_now = frame
                .signals
                .iter()
                .chain(frame.window_signals.iter())
                .any(|sig| matches!(sig, DialogueSignal::Closed { .. }));
            let _ = state.observe_frame(token, &session, frame, &assets);
            if state.panels().visible() == [0x0001] {
                saw_panel_visible = true;
            }
            if closed_now {
                assert!(saw_panel_visible, "panel must be visible before close");
                return state.panels().visible().to_vec();
            }
        }
        panic!("window `{window_name}` did not close (saw_panel_visible={saw_panel_visible})");
    };

    assert_eq!(
        run_window_case("standard"),
        Vec::<u16>::new(),
        "DialogueWindow::Standard must destroy panels on close"
    );
    assert_eq!(
        run_window_case("retained"),
        vec![0x0001],
        "DialogueWindow::Retained must preserve panels on close"
    );
    assert_eq!(
        run_window_case("cutscene5"),
        vec![0x0001],
        "DialogueWindow::Cutscene5 must preserve panels on close"
    );
}

/// Negative check: `ZioEyesRed` (6 ticks), `SabotageAlarmRedPalette` (18 ticks),
/// and paused / blocking-modal ticks that skip `begin_tick` never advance
/// presentation clocks.
#[test]
fn dialogue_red_flash_durations_and_paused_tick_invariance() {
    let (_overlay, assets, session, _renderer, mut state) = sandbox_setup(false, BTreeMap::new());
    let _ = state.enter_field(&session);

    let fire_action = |state: &mut PresentationState, action: DialogueAction| {
        let token = state.begin_tick(Some(session.activity()));
        let mut frame = Frame::default();
        frame.signals = vec![DialogueSignal::Action(action)];
        state.observe_synthetic_frame(token, &session, frame, &assets)
    };

    // ZioEyesRed: active for exactly 6 ticks.
    let _ = fire_action(&mut state, DialogueAction::ZioEyesRed);
    assert!(state.red_flash().active());
    for i in 1..ZIO_EYES_RED_FRAMES {
        let token = state.begin_tick(Some(session.activity()));
        assert!(token.red_flash_ticked());
        let _ = state.observe_synthetic_frame(token, &session, Frame::default(), &assets);
        assert!(
            state.red_flash().active(),
            "ZioEyesRed must stay active after {i} tick(s)"
        );
    }
    let last_zio = state.begin_tick(Some(session.activity()));
    assert!(last_zio.red_flash_ticked());
    let _ = state.observe_synthetic_frame(last_zio, &session, Frame::default(), &assets);
    assert!(
        !state.red_flash().active(),
        "ZioEyesRed must clear on tick {ZIO_EYES_RED_FRAMES}"
    );

    // SabotageAlarmRedPalette: active for exactly 18 ticks.
    let _ = fire_action(&mut state, DialogueAction::SabotageAlarmRedPalette);
    assert!(state.red_flash().active());
    let paused_tick = state.tick();
    // Paused / title-mods modal: skipping `begin_tick` preserves every clock.
    for _ in 0..5 {
        assert_eq!(state.tick(), paused_tick);
        assert!(state.red_flash().active());
    }
    for i in 1..SABOTAGE_ALARM_RED_FRAMES {
        let token = state.begin_tick(Some(session.activity()));
        let _ = state.observe_synthetic_frame(token, &session, Frame::default(), &assets);
        assert!(
            state.red_flash().active(),
            "SabotageAlarmRedPalette must stay active after {i} tick(s)"
        );
    }
    let last_alarm = state.begin_tick(Some(session.activity()));
    assert!(last_alarm.red_flash_ticked());
    let _ = state.observe_synthetic_frame(last_alarm, &session, Frame::default(), &assets);
    assert!(
        !state.red_flash().active(),
        "SabotageAlarmRedPalette must clear on tick {SABOTAGE_ALARM_RED_FRAMES}"
    );
}

/// Negative check: `reload_pack` preserves `tick()`, omits `GameStart` wipe,
/// clears stale cutscene/window/flash/letterbox state and drops reconciled
/// plane residency immediately.
#[test]
fn reload_pack_preserves_tick_omits_game_start_wipe_and_clears_stale_state() {
    let (overlay, assets, mut session, _renderer, mut state) = sandbox_setup(true, BTreeMap::new());
    state.register_panel(0x0007);
    let _ = state.enter_field(&session);

    for _ in 0..15 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }
    let token = state.begin_tick(Some(session.activity()));
    let mut dirty_frame = Frame::default();
    dirty_frame.signals = vec![
        DialogueSignal::Action(DialogueAction::LoadPanel(0x0007)),
        DialogueSignal::Action(DialogueAction::ZioEyesRed),
    ];
    dirty_frame.events = vec![
        RuntimeEvent::SceneStarted { trigger: 1 },
        RuntimeEvent::ScenePresentation {
            op: SceneOp::LoadTitleImage {
                art: 0,
                mapping: 0,
                width: 40,
                height: 16,
                vram: 0,
            },
            panel_dialogue_mode: false,
        },
        RuntimeEvent::ScenePresentation {
            op: SceneOp::Presentation(PresentationOp::WindowCreate { render_mode: 1 }),
            panel_dialogue_mode: false,
        },
    ];
    let _ = state.observe_synthetic_frame(token, &session, dirty_frame, &assets);
    assert_eq!(state.panels().visible(), &[0x0007]);
    assert!(state.opening_visible());
    assert!(state.scene_window().visible());
    assert!(state.red_flash().active());
    assert!(state.letterbox());

    // Populate lazy plane caches and verify residency drops on reload_pack.
    let scratch = psiv_testkit::scratch_dir("presenter-reload-residency");
    std::fs::write(
        scratch.join("panel7.png"),
        indexed_solid_png(16, 16, [238, 238, 0]),
    )
    .unwrap();
    std::fs::write(
        scratch.join("opening.png"),
        indexed_solid_png(16, 16, [0, 238, 238]),
    )
    .unwrap();
    let cache_overlay = PackOverlay::base(scratch.path());
    let mut panel_cache = ScenePanels::default();
    panel_cache.register(
        0x0007,
        "panel7.png".into(),
        IndexLayout::Panel { a: 0, b: 1 },
    );
    assert!(panel_cache.reconcile_visible(state.panels().visible()));
    let _ = panel_cache
        .sync(Some(state.cram()), &cache_overlay)
        .unwrap();
    assert_eq!(panel_cache.residency().images, 1);

    let mut opening_cache = OpeningPlane::default();
    opening_cache.load_background("opening.png".into());
    assert!(opening_cache.reconcile_visible(state.opening_visible()));
    let _ = opening_cache
        .sync(Some(state.cram()), &cache_overlay)
        .unwrap();
    assert_eq!(opening_cache.residency().images, 1);

    let tick_before_reload = state.tick();
    assert!(tick_before_reload > 0);
    let reload_effects = state.reload_pack(&session, false, &overlay, Stage::default());
    assert!(reload_effects.errors.is_empty());
    assert_eq!(
        state.tick(),
        tick_before_reload,
        "reload_pack must preserve presentation tick"
    );
    assert_eq!(
        state.display().transition(),
        None,
        "reload_pack must not replay the GameStart wipe"
    );
    assert!(state.panels().visible().is_empty());
    assert!(!state.opening_visible());
    assert!(!state.scene_window().visible());
    assert!(!state.red_flash().active());
    assert!(!state.letterbox());
    assert!(state.animated_field(&session).is_some());

    assert!(panel_cache.reconcile_visible(state.panels().visible()));
    assert_eq!(panel_cache.residency().images, 0);
    assert_eq!(panel_cache.residency().surface_bytes, 0);
    assert!(opening_cache.reconcile_visible(state.opening_visible()));
    assert_eq!(opening_cache.residency().images, 0);
    assert_eq!(opening_cache.residency().surface_bytes, 0);
}

#[test]
fn reload_pack_clears_scene_window_art() {
    let (overlay, _assets, session, _renderer, mut state) = sandbox_setup(false, BTreeMap::new());
    let portrait = Sheet::from_rgba(8, 8, vec![255; 8 * 8 * 4]).expect("solid portrait sheet");
    state.scene_window_mut().load_portrait(Some(portrait));
    state.scene_window_mut().create();
    assert!(state.scene_window().has_portrait());
    assert!(state.scene_window().visible());

    let reload = state.reload_pack(&session, false, &overlay, Stage::default());
    assert!(reload.errors.is_empty());
    assert!(!state.scene_window().visible());
    assert!(!state.scene_window().has_portrait());
}

#[test]
fn begin_battle_fixture_resets_stage_when_observe_fails() {
    let (_overlay, assets, mut session, _renderer, mut state) =
        sandbox_setup(true, BTreeMap::new());
    let bad_setup = BattleSetup {
        map_id: 0,
        background: None,
        vehicle_index: Some(0x9999),
        enemy_animation_phase_ticks: 0,
        party: Vec::new(),
        enemies: Vec::new(),
    };
    let err = state
        .begin_battle_fixture(&assets, None, &bad_setup, BattleView::default())
        .expect_err("unknown vehicle chrome must fail Stage::observe");
    assert!(!err.is_empty());
    assert!(
        !state.stage().active(),
        "failed Stage::observe must reset stage instead of wedging field presentation"
    );

    let field_fx = state.step(&mut session, Pad::default(), &assets);
    assert!(field_fx.field_sampled);
    assert!(state.animated_field(&session).is_some());
}

#[test]
fn scene_music_retention_resets_after_scene_end_and_field_reload_does_not_double_restore() {
    let (_overlay, _assets, session, _renderer, mut state) = sandbox_setup(false, BTreeMap::new());

    let retained = state.observe_events(
        &session,
        &[RuntimeEvent::SceneMusicRetained, RuntimeEvent::SceneEnded],
    );
    assert_eq!(retained.audio, vec![HostAudio::SceneMusicRetained]);

    let next_unretained = state.observe_events(&session, &[RuntimeEvent::SceneEnded]);
    assert_eq!(next_unretained.audio, vec![HostAudio::RestoreSceneMusic]);

    let reload_retained = state.observe_events(
        &session,
        &[
            RuntimeEvent::SceneMusicRetained,
            RuntimeEvent::ScenePresentation {
                op: SceneOp::Presentation(PresentationOp::FieldReload { setup: 0, fade: 0 }),
                panel_dialogue_mode: false,
            },
            RuntimeEvent::SceneEnded,
        ],
    );
    assert_eq!(reload_retained.audio, vec![HostAudio::SceneMusicRetained]);

    let reload_unretained = state.observe_events(
        &session,
        &[
            RuntimeEvent::ScenePresentation {
                op: SceneOp::Presentation(PresentationOp::FieldReload { setup: 0, fade: 0 }),
                panel_dialogue_mode: false,
            },
            RuntimeEvent::SceneEnded,
        ],
    );
    assert_eq!(reload_unretained.audio, vec![HostAudio::RestoreSceneMusic]);
}

#[test]
fn step_and_observe_frame_propagate_red_flash_and_text_plane_tick_flags() {
    let (_overlay, assets, mut session, _renderer, mut state) =
        sandbox_setup(false, BTreeMap::new());

    let token = state.begin_tick(Some(session.activity()));
    let mut flash_frame = Frame::default();
    flash_frame.signals = vec![DialogueSignal::Action(DialogueAction::ZioEyesRed)];
    let _ = state.observe_synthetic_frame(token, &session, flash_frame, &assets);

    let step_flash = state.step(&mut session, Pad::default(), &assets);
    assert!(step_flash.cutscene_changed);
    for _ in 1..(ZIO_EYES_RED_FRAMES - 1) {
        let tok = state.begin_tick(Some(session.activity()));
        let fx = state.observe_synthetic_frame(tok, &session, Frame::default(), &assets);
        assert!(fx.cutscene_changed);
    }
    let last_flash_tok = state.begin_tick(Some(session.activity()));
    let last_flash =
        state.observe_synthetic_frame(last_flash_tok, &session, Frame::default(), &assets);
    assert!(last_flash.cutscene_changed);
    assert!(!state.red_flash().active());

    let _ = state.observe_events(
        &session,
        &[RuntimeEvent::ScenePresentation {
            op: SceneOp::IntroTextFadeUp,
            panel_dialogue_mode: false,
        }],
    );
    for tick in 1..=4 {
        let tok = state.begin_tick(Some(session.activity()));
        let fx = state.observe_synthetic_frame(tok, &session, Frame::default(), &assets);
        assert_eq!(fx.text_changed, tick == 4);
    }
    for tick in 1..=4 {
        let fx = state.step(&mut session, Pad::default(), &assets);
        assert_eq!(fx.text_changed, tick == 4);
    }
}

#[test]
#[should_panic(expected = "TickToken must belong to this PresentationState")]
fn tick_token_from_another_presenter_panics() {
    let (_overlay, assets, session, _renderer, mut presenter_a) =
        sandbox_setup(false, BTreeMap::new());
    let mut presenter_b = PresentationState::default();
    let foreign_token = presenter_b.begin_tick(Some(session.activity()));
    let _ = presenter_a.observe_synthetic_frame(foreign_token, &session, Frame::default(), &assets);
}
