use std::path::Path;

use psiv_core::SceneOp;
use psiv_data::color::IndexLayout;
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_frame::battle::stage::{BattleDriver, Stage};
use psiv_frame::display::PresentationStyle;
use psiv_frame::presenter::{CameraTarget, PresentationState};
use psiv_frame::scene::planes::{PlaneStatus, SceneArt, SceneArtSource, stage_colour};
use psiv_frame::software::{ArtError, RenderCaches, RenderOptions, RenderResidency, Renderer};
use psiv_frame::stage_plane::{HostArtSource, StagePlane};
use psiv_frame::surface::{Sheet, Surface};
use psiv_frame::text_plane::{TextFont, TextFontSource};
use psiv_frame::{HEIGHT, WIDTH};
use psiv_runtime::{Button, FrameMode, Pad, RuntimeEvent, Session, TitlePhase};
use serde_json::{Value, json};

use crate::{SandboxPictures, pixel, sandbox_copy};

struct FailingTitleArtSource {
    sheet_calls: usize,
}

impl SceneArtSource for FailingTitleArtSource {
    fn load_scene_art(
        &mut self,
        _path: &str,
        _layout: IndexLayout,
        _prefer_live: bool,
    ) -> Result<Option<SceneArt>, ArtError> {
        Ok(None)
    }
}

impl TextFontSource for FailingTitleArtSource {
    fn load_text_font(&mut self, _path: &str) -> Result<Option<TextFont>, ArtError> {
        Ok(None)
    }
}

impl HostArtSource for FailingTitleArtSource {
    fn load_sheet(&mut self, path: &str) -> Result<Sheet, ArtError> {
        self.sheet_calls += 1;
        Err(ArtError(format!("missing sheet {path}")))
    }
}

fn make_lethal_slime(pack: &Path) {
    let enemies_path = pack.join("battle/enemies.json");
    let mut enemies: Value =
        serde_json::from_slice(&std::fs::read(&enemies_path).expect("enemies json")).expect("json");
    let slime = &mut enemies["enemies"][0];
    slime["hp"] = json!(999);
    slime["stats"]["strength"] = json!(200);
    slime["stats"]["agility"] = json!(255);
    slime["stats"]["dexterity"] = json!(255);
    slime["stats"]["attack"] = json!(500);
    slime["stats"]["defense"] = json!(500);
    std::fs::write(
        &enemies_path,
        serde_json::to_vec_pretty(&enemies).expect("encode"),
    )
    .expect("write enemies");
}

#[test]
fn title_lazy_loads_matches_software_fade_drops_on_entry_and_latches_load_error() {
    let (_dir, overlay) = sandbox_copy("stage-plane-title");
    let data = GameData::load_overlay(&overlay).expect("sandbox data");
    let assets = SandboxPictures::new(overlay.clone());
    let renderer = Renderer::load(&data, &overlay).expect("renderer loads");

    let mut session = Session::start(data).power_on().expect("title boots");
    let mut state = PresentationState::default();
    let _ = state.enter_field(&session);

    let mut plane = StagePlane::new();
    plane
        .configure(session.runtime().dialogue_pack(), &overlay)
        .expect("stage plane configures");
    assert!(
        !plane.title_art_loaded(),
        "configure must not eagerly decode TitleArt"
    );
    assert_eq!(plane.residency(), RenderResidency::default());
    assert!(!plane.has_stage_surface());
    assert!(plane.rgba().is_empty());

    // Negative control: failing title sheet decode latches `title_load_failed`
    // without retry spam until `invalidate()` clears the latch.
    let mut failing = FailingTitleArtSource { sheet_calls: 0 };
    let first_err = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut failing,
    );
    assert!(matches!(first_err.status, PlaneStatus::Hidden));
    assert!(!first_err.diagnostics.errors.is_empty());
    assert!(!plane.title_art_loaded());
    assert_eq!(failing.sheet_calls, 1);

    let repeat_err = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut failing,
    );
    assert!(matches!(repeat_err.status, PlaneStatus::Hidden));
    assert!(repeat_err.diagnostics.errors.is_empty());
    assert_eq!(failing.sheet_calls, 1);

    plane.invalidate();

    let mut source = &overlay;
    let mut checked_sega_ticks = 0usize;
    let mut saw_peak_blue = false;
    let mut entered_field = false;
    let mut press_toggle = false;

    for step_idx in 0..300 {
        let entered_now = if step_idx == 0 {
            false
        } else {
            let pad = if checked_sega_ticks < 5 {
                Pad::NEUTRAL
            } else {
                press_toggle = !press_toggle;
                if press_toggle {
                    Pad::new(Button::Start)
                } else {
                    Pad::NEUTRAL
                }
            };
            state
                .step(&mut session, pad, &assets)
                .title_entered
                .is_some()
        };

        if let Some(view) = session.title() {
            let tick_before = state.tick();
            let first = plane.sync_stage(
                &state,
                &session,
                PresentationStyle::Retail,
                &overlay,
                &mut source,
            );
            assert!(first.diagnostics.errors.is_empty());
            assert!(!first.text_visible);
            assert_eq!(
                state.tick(),
                tick_before,
                "sync_stage must never advance tick"
            );
            let backdrop_rgb = first.backdrop_rgb;
            let rgba_first = match first.status {
                PlaneStatus::Ready { surface, .. } => surface.rgba().to_vec(),
                PlaneStatus::Hidden => panic!("title must draw"),
            };
            assert!(plane.title_art_loaded());
            assert!(!plane.text_visible());
            if view.phase == TitlePhase::Sega && view.ticks <= 75 {
                if view.ticks == 50 {
                    saw_peak_blue = backdrop_rgb[2] > 160;
                }
                if matches!(view.ticks, 0 | 25 | 50 | 60 | 75) {
                    checked_sega_ticks += 1;
                    let expected = renderer.render(&session).expect("software title renders");
                    for y in (0..HEIGHT).step_by(7) {
                        for x in (0..WIDTH).step_by(9) {
                            let got = pixel(&rgba_first, x, y);
                            assert_eq!(got[3], 255, "title surface is opaque");
                            assert_eq!(
                                Some([got[0], got[1], got[2]]),
                                expected.pixel(x, y),
                                "title fade drift at ({x},{y}) tick={}",
                                view.ticks
                            );
                        }
                    }
                    assert_eq!(pixel(&rgba_first, 0, 0), [0, 0, backdrop_rgb[2], 255]);
                }
            }

            let second = plane.sync_stage(
                &state,
                &session,
                PresentationStyle::Retail,
                &overlay,
                &mut source,
            );
            match second.status {
                PlaneStatus::Ready { surface, changed } => {
                    assert!(!changed, "stationary title repeat must not repaint");
                    assert_eq!(surface.rgba(), rgba_first.as_slice());
                }
                PlaneStatus::Hidden => panic!("title repeat hid plane"),
            }
        } else if entered_now {
            let after = plane.sync_stage(
                &state,
                &session,
                PresentationStyle::Retail,
                &overlay,
                &mut source,
            );
            let after_backdrop = after.backdrop_rgb;
            assert!(
                !plane.title_art_loaded(),
                "TitleArt must drop immediately on TitleEntry"
            );
            assert_eq!(
                after_backdrop,
                stage_colour(Some(state.cram())),
                "backdrop must reset from title blue to CRAM stage_colour"
            );
            entered_field = true;
            break;
        }
    }

    assert_eq!(checked_sega_ticks, 5, "checked all 5 Sega fade ticks");
    assert!(saw_peak_blue, "Sega blue ramp peaked at tick 50");
    assert!(entered_field, "title input entered field");
}

#[test]
fn battle_sync_reuses_stationary_and_defeat_hold_and_debug_hooks_keep_snapshot_synced() {
    let (_dir, overlay) = sandbox_copy("stage-plane-battle");
    let data = GameData::load_overlay(&overlay).expect("sandbox data");
    let files = BattleFiles::load_overlay(&overlay).expect("battle files");
    let assets = SandboxPictures::new(overlay.clone());
    let renderer = Renderer::load(&data, &overlay).expect("renderer loads");
    let mut caches = RenderCaches::load(&data, &overlay).expect("caches load");

    let mut session = Session::start(data).field().expect("field boots");
    session.enable_battles(&files).expect("battles enable");
    let stage = Stage::load(&overlay, session.runtime().dialogue_pack()).expect("stage loads");

    let mut state = PresentationState::default();
    state.set_stage(stage);
    let _ = state.enter_field(&session);
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }

    let mut plane = StagePlane::new();
    plane
        .configure(session.runtime().dialogue_pack(), &overlay)
        .expect("stage plane configures");
    let mut source = &overlay;

    // 1. Empty `observe_events` preserves sync; non-empty clears it until next step.
    let _ = state.observe_events(&session, &[]);
    assert!(state.is_synced_with(&session));
    let ev = RuntimeEvent::ScenePresentation {
        op: SceneOp::DmaPlanes,
        panel_dialogue_mode: false,
    };
    let _ = state.observe_events(&session, &[ev]);
    assert!(
        !state.is_synced_with(&session),
        "non-empty observe_events must clear ObservedSnapshot until observed step"
    );
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(state.is_synced_with(&session));

    // 2. Standalone `start_debug_scene` clears ObservedSnapshot until observed step.
    let _ = state.start_debug_scene(&session, 0x9001);
    assert!(
        !state.is_synced_with(&session),
        "start_debug_scene must clear ObservedSnapshot until observed step"
    );
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(state.is_synced_with(&session));

    // 3. Standalone `observe_battle_frame` clears ObservedSnapshot until observed
    // step, while StagePlane draws battle immediately matching Stage::draw.
    let start = session.debug_battle(0);
    let start_effects = state.observe_battle_frame(&assets, &session, start);
    assert!(start_effects.battle.updated);
    assert!(
        !state.is_synced_with(&session),
        "standalone observe_battle_frame must stay unsynced until observed step"
    );

    let first = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    let expected = draw_battle(&state);
    match first.status {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed);
            assert_eq!(surface.rgba(), expected.rgba());
        }
        PlaneStatus::Hidden => panic!("active battle must draw"),
    }
    assert_eq!(plane.rgba(), expected.rgba());

    // Stationary repeat skips redraw.
    let repeat = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert!(matches!(
        repeat.status,
        PlaneStatus::Ready { changed: false, .. }
    ));

    // Advancing battle frame bumps `draw_revision` and triggers a redraw.
    let rev_before = state.stage().draw_revision();
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(state.is_synced_with(&session));
    assert_ne!(state.stage().draw_revision(), rev_before);
    let after_step = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert!(matches!(
        after_step.status,
        PlaneStatus::Ready { changed: true, .. }
    ));

    renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("compose_frame accepts after observed battle step");

    // Replacing Stage via `set_stage` bumps `stage_epoch` and forces redraw even
    // when the new stage starts at the same local `draw_revision`.
    let revision = state.stage().draw_revision();
    session.abort_battle();
    let fresh_stage =
        Stage::load(&overlay, session.runtime().dialogue_pack()).expect("fresh stage");
    let epoch_before = state.stage_epoch();
    state.set_stage(fresh_stage);
    assert_ne!(state.stage_epoch(), epoch_before);
    start_and_step_battle(&mut session, &mut state, &assets, 1);
    assert_eq!(state.stage().draw_revision(), revision);
    let after_swap = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert!(
        matches!(after_swap.status, PlaneStatus::Ready { changed: true, .. }),
        "stage_epoch bump must invalidate cached battle surface"
    );
}

fn active_battle(
    overlay: &PackOverlay,
    assets: &SandboxPictures,
    formation: u16,
) -> (Session, PresentationState) {
    let data = GameData::load_overlay(overlay).expect("sandbox data");
    let files = BattleFiles::load_overlay(overlay).expect("battle files");
    let mut session = Session::start(data).field().expect("field boots");
    session.enable_battles(&files).expect("battles enable");
    let mut state = PresentationState::default();
    state.set_stage(Stage::load(overlay, session.runtime().dialogue_pack()).expect("stage loads"));
    let _ = state.enter_field(&session);
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, assets);
    }
    start_and_step_battle(&mut session, &mut state, assets, formation);
    (session, state)
}

fn start_and_step_battle(
    session: &mut Session,
    state: &mut PresentationState,
    assets: &SandboxPictures,
    formation: u16,
) {
    let start = session.debug_battle(formation);
    assert_eq!(start.fault, None);
    let entered = state.observe_battle_frame(assets, session, start);
    assert!(entered.battle.updated);
    let next = state.step(session, Pad::NEUTRAL, assets);
    assert!(next.battle.updated);
    assert!(state.is_synced_with(session));
    assert_eq!(state.driver(Some(session)), BattleDriver::Session);
}

fn draw_battle(state: &PresentationState) -> Surface {
    let mut surface = Surface::default();
    state.stage().draw(&mut surface).expect("battle draws");
    surface
}

#[test]
fn shared_plane_redraws_when_presenters_have_identical_local_battle_counters() {
    let (_dir, overlay) = sandbox_copy("stage-plane-battle-owners");
    let assets = SandboxPictures::new(overlay.clone());
    let (first_session, first) = active_battle(&overlay, &assets, 0);
    let (second_session, second) = active_battle(&overlay, &assets, 1);
    assert_eq!(first.stage_epoch(), second.stage_epoch());
    assert_eq!(
        first.stage().draw_revision(),
        second.stage().draw_revision()
    );

    // Direct draws bypass StagePlane's cache. The sandbox formations show
    // one and two enemies respectively at the same battle tick.
    let one = draw_battle(&first);
    let two = draw_battle(&second);
    assert!(
        one.rgba() != two.rgba(),
        "fixtures must be visibly distinct"
    );

    let mut plane = StagePlane::new();
    plane
        .configure(first_session.runtime().dialogue_pack(), &overlay)
        .expect("configure");
    let mut source = &overlay;
    for (state, session, expected) in [
        (&first, &first_session, &one),
        (&second, &second_session, &two),
    ] {
        let sync = plane.sync_stage(
            state,
            session,
            PresentationStyle::Retail,
            &overlay,
            &mut source,
        );
        assert!(sync.diagnostics.errors.is_empty());
        let PlaneStatus::Ready { surface, changed } = sync.status else {
            panic!("active battle must draw");
        };
        assert!(
            surface.rgba() == expected.rgba(),
            "plane returned pixels from another battle"
        );
        assert!(changed, "new battle pixels must be uploaded");
    }
}

fn assert_title_rejected(state: &mut PresentationState, attempted: &Session) {
    let revision = state.stage().draw_revision();
    let before = draw_battle(state);
    let effects = state.take_down_for_title_for_session(attempted);
    assert!(!effects.errors.is_empty());
    assert!(!effects.title_restored);
    assert!(!state.is_synced_with(attempted));
    assert!(state.battle_active());
    assert_eq!(state.stage().draw_revision(), revision);
    assert!(
        draw_battle(state).rgba() == before.rgba(),
        "rejection changed the old battle"
    );
}

#[test]
fn title_teardown_rejects_foreign_sessions_but_accepts_the_original_owner() {
    let (_dir, overlay) = sandbox_copy("stage-plane-title-owner");
    let assets = SandboxPictures::new(overlay.clone());
    let (mut owner, mut state) = active_battle(&overlay, &assets, 0);
    let mut foreign = Session::start(GameData::load_overlay(&overlay).expect("field data"))
        .field()
        .expect("field");
    // Match the emission count so only the session identity differs.
    for _ in 0..state.tick() {
        let _ = foreign.frame(Pad::NEUTRAL);
    }
    assert!(foreign.title().is_none());
    assert_title_rejected(&mut state, &foreign);
    foreign.start_title();
    assert!(foreign.title().is_some());
    assert_title_rejected(&mut state, &foreign);

    owner.start_title();
    let effects = state.take_down_for_title_for_session(&owner);
    assert!(effects.errors.is_empty());
    assert!(effects.title_restored);
    assert!(state.is_synced_with(&owner));
    assert_eq!(state.last_observed_mode(), Some(FrameMode::Title));
    assert!(!state.battle_active());
    assert!(state.hides_window_plane(&owner));
}

#[test]
fn title_teardown_cannot_certify_a_skipped_emission() {
    let (_dir, overlay) = sandbox_copy("stage-plane-title-skipped");
    let assets = SandboxPictures::new(overlay.clone());
    let (mut session, mut state) = active_battle(&overlay, &assets, 0);
    let skipped = session.frame(Pad::NEUTRAL);
    assert_eq!(skipped.mode, FrameMode::Battle);
    session.start_title();
    assert!(session.title().is_some());
    assert_title_rejected(&mut state, &session);
}

#[test]
fn camp_on_first_frame_after_external_abort_releases_the_battle_plane() {
    let (_dir, overlay) = sandbox_copy("stage-plane-abort-camp");
    let assets = SandboxPictures::new(overlay.clone());
    let (mut session, mut state) = active_battle(&overlay, &assets, 0);
    let mut plane = StagePlane::new();
    plane
        .configure(session.runtime().dialogue_pack(), &overlay)
        .expect("configure");
    let mut source = &overlay;
    assert!(state.hides_window_plane(&session));
    let before = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert!(matches!(
        before.status,
        PlaneStatus::Ready { changed: true, .. }
    ));

    session.abort_battle();
    assert_eq!(state.driver(Some(&session)), BattleDriver::Field);
    let effects = state.step(&mut session, Pad::new(Button::Camp), &assets);
    assert!(effects.errors.is_empty());
    assert!(effects.battle.closed && effects.field_sampled);
    assert!(!effects.title_restored && session.title().is_none());
    assert!(matches!(effects.camera_target, CameraTarget::Field(..)));
    assert!(session.camp_view().is_some());
    assert_eq!(state.last_observed_mode(), Some(FrameMode::Camp));
    assert!(state.is_synced_with(&session));
    assert!(!state.battle_active());
    assert!(!state.hides_window_plane(&session));
    assert!(!state.hides_field_plane(&session));

    let after = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    assert!(after.diagnostics.errors.is_empty());
    assert!(matches!(after.status, PlaneStatus::Hidden));
    assert!(!plane.has_stage_surface());
}

#[test]
fn battle_defeat_hold_reuses_stationary_surface_across_game_over_ticks() {
    let (dir, overlay) = sandbox_copy("stage-plane-defeat-hold");
    make_lethal_slime(dir.path());
    let data = GameData::load_overlay(&overlay).expect("lethal data");
    let files = BattleFiles::load_overlay(&overlay).expect("battle files");
    let assets = SandboxPictures::new(overlay.clone());

    let mut session = Session::start(data).field().expect("field boots");
    session.enable_battles(&files).expect("battles enable");
    let stage = Stage::load(&overlay, session.runtime().dialogue_pack()).expect("stage loads");

    let mut state = PresentationState::default();
    state.set_stage(stage);
    let _ = state.enter_field(&session);
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);

    let start = session.debug_battle(0);
    let _ = state.observe_battle_frame(&assets, &session, start);

    let mut plane = StagePlane::new();
    plane
        .configure(session.runtime().dialogue_pack(), &overlay)
        .expect("configure");
    let mut source = &overlay;

    let mut press_toggle = false;
    let mut reached_defeat = false;
    for _ in 0..800 {
        let pad = if state.stage().view().is_some_and(|v| v.ready) {
            press_toggle = !press_toggle;
            if press_toggle {
                Pad::new(Button::Speak)
            } else {
                Pad::NEUTRAL
            }
        } else {
            Pad::NEUTRAL
        };
        let _ = state.step(&mut session, pad, &assets);
        if session.game_over_active() && state.stage().holding_game_over() {
            reached_defeat = true;
            break;
        }
    }
    assert!(reached_defeat, "lethal slime must trigger defeat hold");

    let held_first = plane.sync_stage(
        &state,
        &session,
        PresentationStyle::Retail,
        &overlay,
        &mut source,
    );
    let held_rgba = match held_first.status {
        PlaneStatus::Ready { surface, changed } => {
            assert!(changed);
            surface.rgba().to_vec()
        }
        PlaneStatus::Hidden => panic!("defeat hold must draw"),
    };
    let held_rev = state.stage().draw_revision();

    // Subsequent game-over fade ticks hold the final battle view stationary,
    // so StagePlane skips repainting without advancing clocks.
    for _ in 1..=3 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
        assert!(state.stage().holding_game_over());
        assert_eq!(state.stage().draw_revision(), held_rev);
        let tick_before = state.tick();
        let next = plane.sync_stage(
            &state,
            &session,
            PresentationStyle::Retail,
            &overlay,
            &mut source,
        );
        assert_eq!(state.tick(), tick_before);
        match next.status {
            PlaneStatus::Ready { surface, changed } => {
                assert!(!changed, "defeat-hold ticks must reuse battle surface");
                assert_eq!(surface.rgba(), held_rgba.as_slice());
            }
            PlaneStatus::Hidden => panic!("defeat hold hid plane"),
        }
    }
}
