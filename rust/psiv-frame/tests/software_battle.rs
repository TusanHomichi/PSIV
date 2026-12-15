//! Session-driven battle presenter contract against the committed MIT sandbox
//! pack (no ROM or private inputs required):
//!
//! - entry sweep loading, repeated loads without rebuild, and load-to-battle
//!   handoff on a real `Session`;
//! - exact repeat draws and skipped-draw equivalence without mutating the
//!   session or advancing clocks;
//! - normal battle close (RUN escape), surface invalidation and clean restart
//!   on the same reused `Stage` (including direct start without a load phase);
//! - missing battle pack and unpresentable start abort paths;
//! - `Renderer::render_battle` composition, bare `Session` refusal, stage
//!   identity enforcement, display-plane layering, and defeat game-over hold
//!   through title restore.

use std::cell::RefCell;
use std::collections::BTreeMap;

use psiv_core::battle::{BattleEvent, FighterId};
use psiv_data::{BattleFiles, GameData, PackOverlay, parse_scene_script};
use psiv_frame::animation::FieldAnimation;
use psiv_frame::battle::art::Pictures;
use psiv_frame::battle::setup::BattleSetup;
use psiv_frame::battle::stage::{BattleDriver, BattleEntered, Stage};
use psiv_frame::display::FieldDisplay;
use psiv_frame::scene::SceneVisuals;
use psiv_frame::software::{Renderer, Unsupported};
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::{Coverage, HEIGHT, Rect, WIDTH};
use psiv_runtime::{BattleFrame, BattleStart, BattleTimeline, Button, Pad, RuntimeEvent, Session};

const FULL: Rect = Rect::new(0, 0, WIDTH as i32, HEIGHT as i32);

/// Interactive-style asset source matching `psiv-godot`'s `PackAssets`
/// policy: decodes indexed PNGs from `packs/sandbox` while recording mod-pack
/// geometry/palette diagnostics (sandbox `00_Meadow.png` is 320x160 and
/// `slime.png` uses non-CRAM RGB values) without aborting the stage.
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

fn sandbox_session(enable_battles: bool) -> (PackOverlay, Session) {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let data = GameData::load(&pack).expect("sandbox game data loads");
    let mut session = Session::start(data).field().expect("sandbox field boots");
    if enable_battles {
        let files = BattleFiles::load_overlay(&overlay).expect("sandbox battle files load");
        session
            .enable_battles(&files)
            .expect("sandbox battles enable");
    }
    (overlay, session)
}

fn session_snapshot(session: &Session) -> (u16, u32, bool, bool) {
    (
        session.main_frame_count(),
        session.runtime().rng_seed(),
        session.battle_active(),
        session.runtime().battle_load_view().is_some(),
    )
}

#[test]
fn sandbox_session_encounter_entry_handoff_repeat_draw_escape_and_restart() {
    let (overlay, mut session) = sandbox_session(true);
    let assets = SandboxPictures::new(overlay.clone());
    let mut stage = Stage::load(&overlay, session.runtime().dialogue_pack())
        .expect("sandbox battle stage loads");

    // Run a parallel session that skips intermediate draws as an equivalence control.
    let (skip_overlay, mut skip_session) = sandbox_session(true);
    let skip_assets = SandboxPictures::new(skip_overlay.clone());
    let mut skip_stage = Stage::load(&skip_overlay, skip_session.runtime().dialogue_pack())
        .expect("second sandbox battle stage loads");

    assert_eq!(stage.driver(Some(&session)), BattleDriver::Field);
    assert!(!stage.active());
    assert!(!stage.drawable());

    session.debug_encounter_entry(0);
    skip_session.debug_encounter_entry(0);

    let mut load_frames = 0usize;
    let mut handed_off = false;
    let mut surface = Surface::default();
    let mut repeat = Surface::default();
    let mut first_load_pixels = Vec::new();
    let mut settled_load_pixels = Vec::new();
    let mut ready_pixels = Vec::new();

    // Advance from encounter entry through load sweep, handoff, and opening until command ready.
    for _ in 0..240 {
        let frame = session.frame(Pad::NEUTRAL);
        let saw_load = session.runtime().battle_load_view().is_some();
        let saw_battle = frame.battle.is_some();
        let step = stage.observe_session(&assets, &session, frame.battle, frame.game_over);
        assert_eq!(step.fault, None);
        assert_eq!(step.error, None);
        assert!(!step.abort_battle);
        assert!(!step.closed);

        // Advance the skipped-draw control identically without calling draw().
        let skip_frame = skip_session.frame(Pad::NEUTRAL);
        let skip_step = skip_stage.observe_session(
            &skip_assets,
            &skip_session,
            skip_frame.battle,
            skip_frame.game_over,
        );
        assert_eq!(skip_step, step);

        if saw_load {
            load_frames += 1;
            assert_eq!(
                step.entered,
                (load_frames == 1).then_some(BattleEntered::Loading)
            );
            assert!(step.updated);
            assert!(stage.loading());
            assert!(stage.drawable());
            assert_eq!(stage.driver(Some(&session)), BattleDriver::Loading);

            let before = session_snapshot(&session);
            stage.draw(&mut surface).expect("load frame draws");
            stage.draw(&mut repeat).expect("repeated load frame draws");
            assert_eq!(surface.rgba(), repeat.rgba());
            assert_eq!(before, session_snapshot(&session));
            surface.layer().covered(FULL).expect("load covers 320x224");

            if load_frames == 1 {
                first_load_pixels = surface.rgba().to_vec();
            }
            settled_load_pixels = surface.rgba().to_vec();
        } else if saw_battle {
            if !handed_off {
                assert_eq!(
                    step.entered, None,
                    "encounter entry must hand off its loaded stage without rebuilding"
                );
                handed_off = true;
            }
            assert!(step.updated);
            assert!(!stage.loading());
            assert!(stage.active());
            assert!(stage.drawable());
            assert_eq!(stage.driver(Some(&session)), BattleDriver::Session);

            let before = session_snapshot(&session);
            stage.draw(&mut surface).expect("battle frame draws");
            stage
                .draw(&mut repeat)
                .expect("repeated battle frame draws");
            assert_eq!(surface.rgba(), repeat.rgba());
            assert_eq!(before, session_snapshot(&session));
            surface
                .layer()
                .covered(FULL)
                .expect("battle covers 320x224");

            if stage.view().is_some_and(|view| view.ready) {
                ready_pixels = surface.rgba().to_vec();
                // Skipped-draw control must produce identical pixels at the exact same tick.
                skip_stage.draw(&mut repeat).expect("skipped control draws");
                assert_eq!(ready_pixels, repeat.rgba());
                break;
            }
        }
    }

    assert!(
        load_frames >= 14,
        "expected full entry load sweep, got {load_frames}"
    );
    assert!(handed_off, "expected load-to-battle handoff");
    assert!(
        !ready_pixels.is_empty(),
        "expected command-ready battle screen"
    );
    // Negative controls: sweep fade progresses and command screen differs from loading.
    assert_ne!(first_load_pixels, settled_load_pixels);
    assert_ne!(settled_load_pixels, ready_pixels);

    // Escape via RUN (top menu cursor 2) until the battle closes cleanly.
    let mut closed = false;
    let mut press_toggle = false;
    for _ in 0..600 {
        let pad = if let Some(view) = stage.view() {
            if view.ready && view.cursor != 2 {
                press_toggle = !press_toggle;
                if press_toggle {
                    Pad::NEUTRAL.with(Button::Up)
                } else {
                    Pad::NEUTRAL
                }
            } else {
                press_toggle = !press_toggle;
                if press_toggle {
                    Pad::NEUTRAL.with(Button::Speak)
                } else {
                    Pad::NEUTRAL
                }
            }
        } else {
            Pad::NEUTRAL
        };
        let frame = session.frame(pad);
        let step = stage.observe_session(&assets, &session, frame.battle, frame.game_over);
        assert_eq!(step.fault, None);
        assert_eq!(step.error, None);
        assert!(!step.abort_battle);
        if step.closed {
            closed = true;
            break;
        }
    }
    assert!(closed, "sandbox battle should close after RUN");
    assert!(!stage.active());
    assert!(!stage.drawable());
    assert_eq!(stage.driver(Some(&session)), BattleDriver::Field);
    assert!(stage.draw(&mut surface).is_err());
    assert!(surface.rgba().iter().all(|&b| b == 0));

    // Restart on the SAME reused Stage via direct start (missing load phase)
    // with formation 1 (two enemies: Azure Jelly + Clock Mite).
    let direct = session.debug_battle(1);
    let step = stage.observe_battle_frame(&assets, &session, direct);
    assert_eq!(step.fault, None);
    assert_eq!(step.error, None);
    assert!(!step.abort_battle);
    assert!(!step.closed);
    assert_eq!(
        step.entered,
        Some(BattleEntered::Start(BattleStart::Encounter(1)))
    );
    assert!(step.updated);
    assert!(stage.active());
    assert!(!stage.loading());
    assert!(stage.drawable());
    assert_eq!(stage.enabled_bodies(), Some(2));
    assert_eq!(stage.driver(Some(&session)), BattleDriver::Session);

    stage
        .draw(&mut surface)
        .expect("restarted formation 1 draws");
    stage.draw(&mut repeat).expect("repeated formation 1 draws");
    assert_eq!(surface.rgba(), repeat.rgba());
    surface
        .layer()
        .covered(FULL)
        .expect("formation 1 covers 320x224");
    // Negative control: restarted two-enemy formation differs from formation 0.
    assert_ne!(surface.rgba(), ready_pixels.as_slice());

    // Explicit reset clears the active encounter while keeping reusable pack art.
    stage.reset();
    assert!(!stage.active());
    assert!(!stage.drawable());
    assert!(stage.draw(&mut surface).is_err());
    assert!(surface.rgba().iter().all(|&b| b == 0));

    // Restarting formation 0 directly after reset matches a fresh Stage byte-for-byte.
    session.abort_battle();
    let restart_frame = session.debug_battle(0);
    let mut fresh_stage = Stage::load(&overlay, session.runtime().dialogue_pack())
        .expect("fresh sandbox battle stage loads");
    let (_, mut fresh_session) = sandbox_session(true);
    let fresh_frame = fresh_session.debug_battle(0);

    let reused_step = stage.observe_battle_frame(&assets, &session, restart_frame);
    let fresh_step = fresh_stage.observe_battle_frame(&assets, &fresh_session, fresh_frame);
    assert_eq!(reused_step, fresh_step);
    stage
        .draw(&mut surface)
        .expect("reused stage draws after reset");
    fresh_stage.draw(&mut repeat).expect("fresh stage draws");
    assert_eq!(surface.rgba(), repeat.rgba());
}

#[test]
fn sandbox_session_missing_pack_and_unpresentable_start_abort_battle() {
    // 1. Session without battle pack: debug_battle returns a fault-only BattleFrame.
    let (assets, mut session) = sandbox_session(false);
    let mut stage = Stage::load(&assets, session.runtime().dialogue_pack())
        .expect("sandbox battle stage loads");
    let frame = session.debug_battle(0);
    let step = stage.observe_battle_frame(&assets, &session, frame);
    assert!(step.fault.is_some());
    assert!(!step.abort_battle);
    assert!(!step.updated);
    assert!(!stage.active());
    assert!(!stage.drawable());

    // 2. Session with battle pack enabled, but presenter has no battle art loaded:
    //    start fails and signals abort_battle so the host stops the unseen fight.
    let (assets, mut session) = sandbox_session(true);
    let mut unconfigured = Stage::default();
    let frame = session.debug_battle(0);
    assert!(session.battle_active());
    let step = unconfigured.observe_battle_frame(&assets, &session, frame);
    assert!(step.abort_battle);
    assert!(step.error.is_some());
    assert!(!step.updated);
    assert!(!unconfigured.active());
    assert!(!unconfigured.drawable());

    session.abort_battle();
    assert!(!session.battle_active());

    // 3. Negative control: strict PackOverlay still refuses sandbox's non-CRAM
    //    slime colour rather than weakening strict software certification.
    let (overlay, mut strict_session) = sandbox_session(true);
    let mut strict_stage = Stage::load(&overlay, strict_session.runtime().dialogue_pack())
        .expect("sandbox stage loads");
    let frame = strict_session.debug_battle(0);
    let step = strict_stage.observe_battle_frame(&overlay, &strict_session, frame);
    assert!(step.abort_battle);
    assert!(
        step.error
            .as_deref()
            .is_some_and(|e| e.contains("outside its declared CRAM palette"))
    );
    assert!(!strict_stage.active());
}

fn sandbox_renderer() -> Renderer {
    let pack = psiv_testkit::sandbox_pack();
    let data = GameData::load(&pack).expect("sandbox game data loads");
    Renderer::load(&data, &PackOverlay::base(&pack)).expect("sandbox renderer loads")
}

struct MissingEnemyPictures {
    overlay: PackOverlay,
}

impl Pictures for MissingEnemyPictures {
    fn sheet(&self, path: &str) -> Result<Sheet, String> {
        if path.contains("slime") {
            return Err(format!("missing enemy sheet {path}"));
        }
        self.overlay.sheet(path)
    }

    fn invalid_art(&self, _error: String) -> Result<(), String> {
        Ok(())
    }

    fn unknown_colour(&self, _path: &str) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn render_battle_enforces_stage_identity_loading_transitions_overlays_and_bare_refusals() {
    let renderer = sandbox_renderer();
    let (overlay, mut session) = sandbox_session(true);
    let assets = SandboxPictures::new(overlay.clone());
    let mut stage = Stage::load(&overlay, session.runtime().dialogue_pack())
        .expect("sandbox battle stage loads");
    let mut animation = FieldAnimation::default();
    let mut scene = SceneVisuals::default();
    animation.enter_field(&session);
    animation.display.clear();

    // Skipped-draw control running the exact same observed session + stage.
    let (skip_overlay, mut skip_session) = sandbox_session(true);
    let skip_assets = SandboxPictures::new(skip_overlay.clone());
    let mut skip_stage = Stage::load(&skip_overlay, skip_session.runtime().dialogue_pack())
        .expect("skip battle stage loads");
    let mut skip_animation = FieldAnimation::default();
    let mut skip_scene = SceneVisuals::default();
    skip_animation.enter_field(&skip_session);
    skip_animation.display.clear();

    // Plain field is refused by render_battle (never falls back to field).
    {
        let (_, field_obs) = stage.observe_battle(&assets, &session, None, None);
        assert_eq!(
            renderer.render_battle(&field_obs, animation.display),
            Err(Unsupported::Mode("field"))
        );
    }

    // Camp mode is refused even on a field session.
    let (_, mut camp_session) = sandbox_session(true);
    assert!(camp_session.open_camp_menu());
    {
        let (_, camp_obs) = stage.observe_battle(&assets, &camp_session, None, None);
        assert_eq!(
            renderer.render_battle(&camp_obs, animation.display),
            Err(Unsupported::Mode("camp"))
        );
    }

    session.debug_encounter_entry(0);
    skip_session.debug_encounter_entry(0);

    let mut saw_pre_load_screen = false;
    let mut load_frames = 0usize;
    let mut checked_unconfigured_load = false;
    let mut checked_missing_load_enemy = false;
    let mut checked_mismatched_battle_during_load = false;
    let mut stale_above_windows_display = FieldDisplay::default();
    let mut surface = Surface::default();
    let mut ready_frame = None;
    let missing_assets = MissingEnemyPictures {
        overlay: overlay.clone(),
    };
    let mut missing_load_stage = Stage::load(&overlay, session.runtime().dialogue_pack()).unwrap();
    let mut unconfigured_load_stage = Stage::default();

    for _ in 0..240 {
        let activity = Some(session.activity());
        animation.begin_tick(&mut scene, activity);
        skip_animation.begin_tick(&mut skip_scene, Some(skip_session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        let skip_frame = skip_session.frame(Pad::NEUTRAL);
        let yielded_field = animation.observe(&session, &frame).is_some();
        let _ = skip_animation.observe(&skip_session, &skip_frame);

        let load_view = session.runtime().battle_load_view();
        if load_view.is_none() && session.runtime().battle_entry_screen().is_some() {
            saw_pre_load_screen = true;
            // Capture an unreconciled AboveWindows screen cover for later negative testing.
            let _ = stale_above_windows_display.battle_entry(session.runtime());
            assert_eq!(
                renderer.render(&session),
                Err(Unsupported::Overlay("a battle's entry screen"))
            );
            let (step, pre_obs) =
                stage.observe_battle(&assets, &session, frame.battle, frame.game_over);
            assert_eq!(
                renderer.render_battle(&pre_obs, animation.display),
                Err(Unsupported::Overlay("a battle's entry screen"))
            );
            let skip_step = skip_stage.observe_session(
                &skip_assets,
                &skip_session,
                skip_frame.battle,
                skip_frame.game_over,
            );
            assert_eq!(step, skip_step);
            continue;
        }

        if load_view.is_some() {
            assert!(!yielded_field);
            // Bare Session snapshot still refuses loading frames.
            assert_eq!(
                renderer.render(&session),
                Err(Unsupported::Overlay("a battle's entry screen"))
            );
            if !checked_unconfigured_load {
                let (_, bad_obs) =
                    unconfigured_load_stage.observe_battle(&assets, &session, None, None);
                assert!(matches!(
                    renderer.render_battle(&bad_obs, animation.display),
                    Err(Unsupported::Stage(_))
                ));
                checked_unconfigured_load = true;
            }
            if !checked_missing_load_enemy {
                let (missing_load_step, missing_load_obs) =
                    missing_load_stage.observe_battle(&missing_assets, &session, None, None);
                assert!(missing_load_step.updated);
                assert!(missing_load_obs.stage().drawable());
                assert!(matches!(
                    renderer.render_battle(&missing_load_obs, animation.display),
                    Err(Unsupported::Stage(_))
                ));
                checked_missing_load_enemy = true;
            }
            if !checked_mismatched_battle_during_load {
                let mut bogus = Stage::load(&overlay, session.runtime().dialogue_pack()).unwrap();
                let (_, bogus_obs) =
                    bogus.observe_battle(&assets, &session, Some(BattleFrame::default()), None);
                assert!(matches!(
                    renderer.render_battle(&bogus_obs, animation.display),
                    Err(Unsupported::Stage(_))
                ));
                checked_mismatched_battle_during_load = true;
            }
        }

        let (step, observed) =
            stage.observe_battle(&assets, &session, frame.battle, frame.game_over);
        let (skip_step, skip_observed) = skip_stage.observe_battle(
            &skip_assets,
            &skip_session,
            skip_frame.battle,
            skip_frame.game_over,
        );
        assert_eq!(step, skip_step);

        if load_view.is_some() {
            load_frames += 1;
            // Unreconciled AboveWindows entry cover must be refused even when stage is loaded.
            assert_eq!(
                renderer.render_battle(&observed, stale_above_windows_display),
                Err(Unsupported::Overlay("a battle entry cover"))
            );
            let before = session_snapshot(&session);
            let clocks = observed.stage().overlay_clocks();
            let drawn = renderer
                .render_battle(&observed, animation.display)
                .expect("observed load frame draws");
            let repeated = renderer
                .render_battle(&observed, animation.display)
                .expect("repeated load frame draws");
            assert_eq!(drawn, repeated);
            assert_eq!(before, session_snapshot(&session));
            assert_eq!(observed.stage().overlay_clocks(), clocks);
            drawn.covered(FULL).expect("load frame covers 320x224");
            assert!(matches!(
                drawn.covered(Rect::new(312, 216, 16, 16)),
                Err(Coverage::Outside(_))
            ));
            observed.stage().draw(&mut surface).unwrap();
            assert_eq!(drawn.rgb(), surface.layer().rgb());
        } else if session.battle_active() {
            assert!(!yielded_field);
            // Bare Session snapshot still refuses active battles.
            assert_eq!(renderer.render(&session), Err(Unsupported::Mode("battle")));
            let before = session_snapshot(&session);
            let clocks = observed.stage().overlay_clocks();
            let drawn = renderer
                .render_battle(&observed, animation.display)
                .expect("observed battle frame draws");
            let repeated = renderer
                .render_battle(&observed, animation.display)
                .expect("repeated battle frame draws");
            assert_eq!(drawn, repeated);
            assert_eq!(before, session_snapshot(&session));
            assert_eq!(observed.stage().overlay_clocks(), clocks);
            drawn.covered(FULL).expect("battle frame covers 320x224");
            observed.stage().draw(&mut surface).unwrap();
            assert_eq!(drawn.rgb(), surface.layer().rgb());

            if observed.stage().view().is_some_and(|view| view.ready) {
                let skipped = renderer
                    .render_battle(&skip_observed, skip_animation.display)
                    .expect("skipped-draw control draws identically");
                assert_eq!(drawn, skipped);

                // Display-plane layering over active battle on the same observed handle:
                // 1. Field-plane cover (SceneStart, solid black at age 0, z 25 < 100) sits behind battle.
                let mut field_cover = FieldDisplay::default();
                field_cover.scene_start(0x8001, false);
                assert_eq!(
                    renderer
                        .render_battle(&observed, field_cover)
                        .expect("field-plane cover stays behind battle"),
                    drawn
                );

                // 2. Scene-plane cover (SceneFadeOut at age 1, z 600 > 100) darkens battle by 6/7.
                let mut scene_cover_anim = FieldAnimation::default();
                let mut cover_scene = SceneVisuals::default();
                scene_cover_anim.event(session.runtime(), &RuntimeEvent::TeleportFadeOut);
                scene_cover_anim.begin_tick(&mut cover_scene, Some(session.activity()));
                let darkened = renderer
                    .render_battle(&observed, scene_cover_anim.display)
                    .expect("scene-plane fade draws over battle");
                let expected_darkened: Vec<u8> = drawn
                    .rgb()
                    .iter()
                    .map(|&v| ((u16::from(v) * 6 + 3) / 7) as u8)
                    .collect();
                assert_eq!(darkened.rgb(), expected_darkened);
                assert_ne!(darkened.rgb(), drawn.rgb());

                // 3. Field poison flash over battle is refused.
                let mut poison_anim = FieldAnimation::default();
                poison_anim.event(session.runtime(), &RuntimeEvent::FieldPoisonFlash);
                assert_eq!(
                    renderer.render_battle(&observed, poison_anim.display),
                    Err(Unsupported::Overlay("a field poison flash over battle"))
                );

                ready_frame = Some(drawn);
                break;
            }
        }
    }

    assert!(saw_pre_load_screen);
    assert!(load_frames >= 14);
    assert!(checked_unconfigured_load);
    assert!(checked_missing_load_enemy);
    assert!(checked_mismatched_battle_during_load);
    let _ready_frame = ready_frame.expect("reached command-ready battle screen");

    // Title mode is refused by render_battle.
    let title_data = GameData::load(&psiv_testkit::sandbox_pack()).unwrap();
    let title_session = Session::start(title_data).power_on().unwrap();
    {
        let mut title_stage = Stage::default();
        let (_, title_obs) = title_stage.observe_battle(&assets, &title_session, None, None);
        assert_eq!(
            renderer.render_battle(&title_obs, FieldDisplay::default()),
            Err(Unsupported::Mode("title"))
        );
    }
    renderer
        .render(&title_session)
        .expect("title mode still renders through Renderer::render")
        .covered(FULL)
        .unwrap();

    // Inactive and active-but-unobserved (non-drawable) stages are refused.
    {
        let mut inactive = Stage::default();
        let (_, obs) = inactive.observe_battle(&assets, &session, None, None);
        assert!(matches!(
            renderer.render_battle(&obs, FieldDisplay::default()),
            Err(Unsupported::Stage(_))
        ));
    }
    let mut unobserved = Stage::load(&overlay, session.runtime().dialogue_pack()).unwrap();
    let setup = BattleSetup::from_start(
        session.battle_files().unwrap(),
        session.runtime(),
        BattleStart::Encounter(0),
    )
    .unwrap();
    unobserved.begin(&assets, &setup).unwrap();
    assert!(unobserved.active() && !unobserved.drawable());
    {
        let (_, obs) = unobserved.observe_battle(&assets, &session, None, None);
        assert!(matches!(
            renderer.render_battle(&obs, FieldDisplay::default()),
            Err(Unsupported::Stage(_))
        ));
    }

    // Rejected battle frame invalidates drawability and is refused by render_battle.
    let mut rejected = Stage::load(&overlay, session.runtime().dialogue_pack()).unwrap();
    rejected.begin(&assets, &setup).unwrap();
    {
        let (rej_step, obs) =
            rejected.observe_battle(&assets, &session, Some(BattleFrame::default()), None);
        assert_eq!(rej_step.error.as_deref(), Some("no battle view"));
        assert!(!obs.stage().drawable());
        assert!(matches!(
            renderer.render_battle(&obs, FieldDisplay::default()),
            Err(Unsupported::Stage(_))
        ));
    }

    // Missing visible enemy art on a lenient stage is refused instead of silently omitted.
    let mut missing_enemy_stage = Stage::load(&overlay, session.runtime().dialogue_pack()).unwrap();
    let (_, mut missing_session) = sandbox_session(true);
    let missing_start = missing_session.debug_battle(0);
    {
        let (missing_step, missing_obs) = missing_enemy_stage.observe_battle(
            &missing_assets,
            &missing_session,
            Some(missing_start),
            None,
        );
        assert!(missing_step.updated);
        assert!(missing_obs.stage().drawable());
        assert!(matches!(
            renderer.render_battle(&missing_obs, FieldDisplay::default()),
            Err(Unsupported::Stage(_))
        ));
    }

    // Mismatched formation stage (formation 0 stage vs formation 1 session) is refused.
    let (_, mut formation1_session) = sandbox_session(true);
    let _ = formation1_session.debug_battle(1);
    let formation1_frame = formation1_session.frame(Pad::NEUTRAL);
    assert!(formation1_session.battle_active());
    {
        let (_, mismatch_obs) = stage.observe_battle(
            &assets,
            &formation1_session,
            formation1_frame.battle,
            formation1_frame.game_over,
        );
        assert!(matches!(
            renderer.render_battle(&mismatch_obs, FieldDisplay::default()),
            Err(Unsupported::Stage(_))
        ));
    }

    // After aborting back to field, render_battle refuses field mode.
    session.abort_battle();
    assert!(!session.battle_active());
    {
        let (_, field_obs) = stage.observe_battle(&assets, &session, None, None);
        assert_eq!(
            renderer.render_battle(&field_obs, FieldDisplay::default()),
            Err(Unsupported::Mode("field"))
        );
    }
    let restored_field = animation.sample(&session, None);
    renderer
        .render_field(&restored_field, &overlay)
        .expect("field mode still renders through Renderer::render_field");
}

#[test]
fn render_battle_holds_defeat_page_through_game_over_fade_until_title_restore() {
    // Editable scratch copy of the committed MIT sandbox pack with a lethal enemy
    // so a single round deterministically reaches retail battle defeat and game over.
    let scratch = psiv_testkit::scratch_dir("software-battle-defeat");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let enemies_path = scratch.join("battle/enemies.json");
    let mut enemies: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&enemies_path).unwrap()).unwrap();
    let slime = &mut enemies["enemies"][0];
    slime["hp"] = serde_json::json!(999);
    slime["stats"]["strength"] = serde_json::json!(200);
    slime["stats"]["agility"] = serde_json::json!(255);
    slime["stats"]["dexterity"] = serde_json::json!(255);
    slime["stats"]["attack"] = serde_json::json!(500);
    slime["stats"]["defense"] = serde_json::json!(500);
    std::fs::write(&enemies_path, serde_json::to_vec_pretty(&enemies).unwrap()).unwrap();

    let overlay = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).expect("scratch sandbox loads");
    let renderer = Renderer::load(&data, &overlay).expect("scratch renderer loads");
    let files = BattleFiles::load_overlay(&overlay).expect("scratch battle files load");

    let build_run = || {
        let mut session = Session::start(data.clone())
            .field()
            .expect("scratch field boots");
        session.enable_battles(&files).expect("battles enable");
        let assets = SandboxPictures::new(overlay.clone());
        let mut stage =
            Stage::load(&overlay, session.runtime().dialogue_pack()).expect("scratch stage loads");
        let mut animation = FieldAnimation::default();
        let scene = SceneVisuals::default();
        animation.enter_field(&session);
        animation.display.clear();
        let start = session.debug_battle(0);
        let step = stage.observe_battle_frame(&assets, &session, start);
        assert!(step.updated);
        (session, assets, stage, animation, scene)
    };

    let (mut session, assets, mut stage, mut animation, mut scene) = build_run();
    let (mut skip_session, skip_assets, mut skip_stage, mut skip_animation, mut skip_scene) =
        build_run();

    // Also keep an active non-holding stage to prove game-over requires holding_game_over().
    let (_, _, mut non_holding_stage, _, _) = build_run();

    // Drive COMD -> Attack until Robin is defeated and game-over hold starts.
    let mut press_toggle = false;
    let mut held = None;
    let mut clocks_at_defeat = Vec::new();
    for _ in 0..800 {
        let pad = if stage.view().is_some_and(|view| view.ready) {
            press_toggle = !press_toggle;
            if press_toggle {
                Pad::NEUTRAL.with(Button::Speak)
            } else {
                Pad::NEUTRAL
            }
        } else {
            Pad::NEUTRAL
        };
        animation.begin_tick(&mut scene, Some(session.activity()));
        skip_animation.begin_tick(&mut skip_scene, Some(skip_session.activity()));
        let frame = session.frame(pad);
        let skip_frame = skip_session.frame(pad);
        let yielded_field = animation.observe(&session, &frame).is_some();
        let _ = skip_animation.observe(&skip_session, &skip_frame);
        let (step, observed) =
            stage.observe_battle(&assets, &session, frame.battle, frame.game_over);
        let (skip_step, skip_observed) = skip_stage.observe_battle(
            &skip_assets,
            &skip_session,
            skip_frame.battle,
            skip_frame.game_over,
        );
        assert_eq!(step, skip_step);
        assert!(!yielded_field);

        if session.game_over_active() {
            assert!(!step.closed);
            assert!(step.updated);
            assert!(observed.stage().holding_game_over());
            assert_eq!(
                observed.stage().driver(Some(&session)),
                BattleDriver::GameOverHold
            );

            // Frame 0 of game over draws the un-darkened held defeat page.
            clocks_at_defeat = observed.stage().overlay_clocks();
            let frame0 = renderer
                .render_battle(&observed, animation.display)
                .expect("defeat hold draws at fade frame 0");
            frame0.covered(FULL).unwrap();
            let mut raw_surface = Surface::default();
            observed.stage().draw(&mut raw_surface).unwrap();
            assert_eq!(frame0.rgb(), raw_surface.layer().rgb());
            assert!(
                frame0.rgb().iter().any(|&b| b != 0),
                "held defeat page has non-black pixels"
            );
            assert_eq!(
                renderer
                    .render_battle(&observed, animation.display)
                    .unwrap(),
                frame0
            );
            assert_eq!(
                renderer
                    .render_battle(&skip_observed, skip_animation.display)
                    .unwrap(),
                frame0
            );
            assert_eq!(observed.stage().overlay_clocks(), clocks_at_defeat);
            held = Some(frame0);
            break;
        }
    }
    let held = held.expect("lethal enemy must defeat the party");

    // Bare snapshot and inactive/non-holding stages are refused during game over.
    assert_eq!(
        renderer.render(&session),
        Err(Unsupported::Mode("game over"))
    );
    {
        let mut inactive = Stage::default();
        let (_, obs) = inactive.observe_battle(&assets, &session, None, None);
        assert_eq!(
            renderer.render_battle(&obs, animation.display),
            Err(Unsupported::Mode("game over"))
        );
    }
    {
        let (_, obs) = non_holding_stage.observe_battle(&assets, &session, None, None);
        assert_eq!(
            renderer.render_battle(&obs, animation.display),
            Err(Unsupported::Mode("game over"))
        );
    }

    // Frames 1..=13 step the 7-level retail SceneFadeOut without advancing stage clocks.
    for fade_tick in 1..=13u16 {
        animation.begin_tick(&mut scene, Some(session.activity()));
        skip_animation.begin_tick(&mut skip_scene, Some(skip_session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        let skip_frame = skip_session.frame(Pad::NEUTRAL);
        assert!(animation.observe(&session, &frame).is_none());
        assert!(skip_animation.observe(&skip_session, &skip_frame).is_none());
        let (step, observed) =
            stage.observe_battle(&assets, &session, frame.battle, frame.game_over);
        let (skip_step, skip_observed) = skip_stage.observe_battle(
            &skip_assets,
            &skip_session,
            skip_frame.battle,
            skip_frame.game_over,
        );
        assert_eq!(step, skip_step);
        assert!(!step.closed && !step.updated);
        assert!(observed.stage().holding_game_over());
        assert_eq!(observed.stage().overlay_clocks(), clocks_at_defeat);

        let faded = renderer
            .render_battle(&observed, animation.display)
            .expect("mid-fade defeat hold draws");
        faded.covered(FULL).unwrap();
        let level = fade_tick.div_ceil(2).min(7);
        let expected: Vec<u8> = held
            .rgb()
            .iter()
            .map(|&byte| ((u16::from(byte) * (7 - level) + 3) / 7) as u8)
            .collect();
        assert_eq!(faded.rgb(), expected, "game-over fade tick {fade_tick}");
        assert_eq!(
            renderer
                .render_battle(&observed, animation.display)
                .unwrap(),
            faded
        );
        assert_eq!(observed.stage().overlay_clocks(), clocks_at_defeat);
        if matches!(fade_tick, 7 | 13) {
            assert_eq!(
                renderer
                    .render_battle(&skip_observed, skip_animation.display)
                    .unwrap(),
                faded
            );
        }
        if fade_tick == 13 {
            assert!(faded.rgb().iter().all(|&b| b == 0));
            assert_ne!(faded.rgb(), held.rgb());
        }
    }

    // Frame 14 restores the title: stage closes on observe_battle, render_battle
    // refuses title, and Renderer::render draws the restored title.
    animation.begin_tick(&mut scene, Some(session.activity()));
    let final_frame = session.frame(Pad::NEUTRAL);
    assert!(
        final_frame
            .game_over
            .is_some_and(|fade| fade.title_restored)
    );
    assert!(session.title().is_some());
    assert!(animation.observe(&session, &final_frame).is_none());
    let (close_step, title_obs) =
        stage.observe_battle(&assets, &session, final_frame.battle, final_frame.game_over);
    assert!(close_step.closed);
    assert!(!title_obs.stage().active());
    assert!(!title_obs.stage().holding_game_over());
    assert_eq!(
        renderer.render_battle(&title_obs, animation.display),
        Err(Unsupported::Mode("title"))
    );
    renderer
        .render(&session)
        .expect("restored title draws through Renderer::render")
        .covered(FULL)
        .unwrap();
}

#[path = "software_battle/defeat_display_style.rs"]
mod defeat_display_style;

#[path = "software_battle/identity.rs"]
mod identity;
