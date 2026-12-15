//! Zero-ROM synthetic positive and negative controls for battle fixture
//! composition against the committed MIT sandbox pack (`packs/sandbox/`).

use std::cell::RefCell;

use psiv_data::{BattleFiles, CommandUiArt, GameData, PackOverlay};
use psiv_frame::battle::art::Pictures;
use psiv_frame::battle::setup::BattleSetup;
use psiv_frame::battle::stage::{BattleDriver, Stage};
use psiv_frame::presenter::PresentationState;
use psiv_frame::software::{RenderCaches, Renderer, Unsupported};
use psiv_frame::surface::{Sheet, Surface};
use psiv_runtime::{BattleFrame, BattleStart, Pad, Session};

use super::{FULL, compose};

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

fn sandbox_host() -> (
    PackOverlay,
    SandboxPictures,
    BattleFiles,
    Session,
    Renderer,
    RenderCaches,
    PresentationState,
) {
    let pack = psiv_testkit::sandbox_pack();
    let overlay = PackOverlay::base(&pack);
    let assets = SandboxPictures::new(overlay.clone());
    let data = GameData::load(&pack).expect("sandbox data loads");
    let files = BattleFiles::load_overlay(&overlay).expect("sandbox battle files load");
    let mut session = Session::start(data.clone()).field().expect("sandbox boots");
    session
        .enable_battles(&files)
        .expect("sandbox battles enable");
    let renderer = Renderer::load(&data, &overlay).expect("sandbox renderer loads");
    let caches = RenderCaches::load(&data, &overlay).expect("sandbox caches load");
    let stage = Stage::load_with(
        &overlay,
        &assets,
        session.runtime().dialogue_pack(),
        &CommandUiArt::load_overlay(&overlay).expect("sandbox command art loads"),
    )
    .expect("sandbox stage loads");
    let mut state = PresentationState::default();
    state.set_stage(stage);
    assert!(state.configure_manifest(&overlay).is_empty());
    let _ = state.enter_field(&session);
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }
    (overlay, assets, files, session, renderer, caches, state)
}

fn clone_battle_frame(frame: &BattleFrame) -> BattleFrame {
    BattleFrame {
        view: frame.view.clone(),
        started: frame.started,
        fault: frame.fault.clone(),
        advance_enemy_overlays: frame.advance_enemy_overlays,
    }
}

#[test]
fn static_battle_fixture_binds_tick_stage_and_rejects_stale_or_tampered_observations() {
    let (overlay, assets, files, mut session, renderer, mut caches, mut state) = sandbox_host();
    let (_, skip_assets, _, mut skip_session, _, mut skip_caches, mut skip_state) = sandbox_host();

    // Negative: advancing with no active fixture leaves compose_frame refused.
    let token = state.begin_tick(Some(session.activity()));
    assert!(
        !state
            .advance_battle_fixture(token, Some(&session), &assets)
            .battle
            .updated
    );
    assert!(matches!(
        compose(&renderer, &state, &mut caches, &session, &overlay),
        Err(Unsupported::Stage(_))
    ));
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    let _ = skip_state.step(&mut skip_session, Pad::NEUTRAL, &skip_assets);

    let mut setup =
        BattleSetup::from_start(&files, session.runtime(), BattleStart::Encounter(0)).unwrap();
    setup.map_id = session.runtime().map_id().0.wrapping_add(1);
    let view = setup.command_idle_view();

    // Negative: sessionless install (session = None) cannot compose against a session.
    state
        .begin_battle_fixture(&assets, None, &setup, view.clone())
        .expect("sessionless static install succeeds for non-compose callers");
    assert!(matches!(
        compose(&renderer, &state, &mut caches, &session, &overlay),
        Err(Unsupported::Stage(_))
    ));

    // Negative: malformed setup (party-side fighter id on enemy) fails cleanly.
    let mut bad_setup =
        BattleSetup::from_start(&files, session.runtime(), BattleStart::Encounter(0)).unwrap();
    bad_setup.enemies[0].fighter_id = 1;
    assert!(
        state
            .begin_battle_fixture(&assets, Some(&session), &bad_setup, view.clone())
            .is_err()
    );
    assert!(!state.battle_active());
    assert!(matches!(
        compose(&renderer, &state, &mut caches, &session, &overlay),
        Err(Unsupported::Stage(_))
    ));

    // Positive: install bound static fixture on primary and skip hosts.
    state
        .begin_battle_fixture(&assets, Some(&session), &setup, view.clone())
        .expect("bound static fixture installs");
    skip_state
        .begin_battle_fixture(&skip_assets, Some(&skip_session), &setup, view)
        .expect("skip static fixture installs");
    assert_eq!(state.driver(Some(&session)), BattleDriver::Fixture);

    let tick0 = compose(&renderer, &state, &mut caches, &session, &overlay)
        .expect("tick-0 static fixture composes");
    tick0.covered(FULL).unwrap();

    for _ in 0..6 {
        let token = state.begin_tick(Some(session.activity()));
        // Negative: mid-tick before advance_battle_fixture is refused.
        assert!(matches!(
            compose(&renderer, &state, &mut caches, &session, &overlay),
            Err(Unsupported::Stage(_))
        ));
        assert!(
            state
                .advance_battle_fixture(token, Some(&session), &assets)
                .battle
                .updated
        );
        let _ = compose(&renderer, &state, &mut caches, &session, &overlay)
            .expect("advanced static fixture composes");

        let skip_token = skip_state.begin_tick(Some(skip_session.activity()));
        assert!(
            skip_state
                .advance_battle_fixture(skip_token, Some(&skip_session), &skip_assets)
                .battle
                .updated
        );
    }

    let clocks_before = state.stage().overlay_clocks();
    let drawn = compose(&renderer, &state, &mut caches, &session, &overlay)
        .expect("final static fixture composes");
    let repeat = compose(&renderer, &state, &mut caches, &session, &overlay).unwrap();
    let skipped = compose(
        &renderer,
        &skip_state,
        &mut skip_caches,
        &skip_session,
        &overlay,
    )
    .unwrap();
    assert_eq!(state.stage().overlay_clocks(), clocks_before);
    assert_eq!(repeat, drawn);
    assert_eq!(skipped, drawn);

    let mut surface = Surface::default();
    state.stage().draw(&mut surface).unwrap();
    assert_eq!(drawn.rgb(), surface.layer().rgb());

    // Negative: unobserved live battle start behind static fixture is refused.
    let (_, _, _, mut battle_session, _, _, _) = sandbox_host();
    let _ = battle_session.frame(Pad::NEUTRAL);
    let _ = battle_session.debug_battle(0);
    assert!(matches!(
        compose(&renderer, &state, &mut caches, &battle_session, &overlay),
        Err(Unsupported::Stage(_))
    ));

    // Negative: unobserved title switch behind static fixture is refused.
    let (_, _, _, mut title_session, _, _, _) = sandbox_host();
    let _ = title_session.frame(Pad::NEUTRAL);
    title_session.start_title();
    assert!(matches!(
        compose(&renderer, &state, &mut caches, &title_session, &overlay),
        Err(Unsupported::Stage(_))
    ));

    // Negative: unobserved session.frame behind static fixture is refused.
    let _ = session.frame(Pad::NEUTRAL);
    assert!(matches!(
        compose(&renderer, &state, &mut caches, &session, &overlay),
        Err(Unsupported::Stage(_))
    ));

    // Negative: replacing the owned Stage invalidates the bound static observation.
    let fresh_stage = Stage::load_with(
        &overlay,
        &assets,
        skip_session.runtime().dialogue_pack(),
        &CommandUiArt::load_overlay(&overlay).unwrap(),
    )
    .unwrap();
    skip_state.set_stage(fresh_stage);
    assert!(matches!(
        compose(
            &renderer,
            &skip_state,
            &mut skip_caches,
            &skip_session,
            &overlay
        ),
        Err(Unsupported::Stage(_))
    ));
}

#[test]
fn transferred_stage_cannot_carry_another_sessions_override_into_an_identical_battle() {
    let (overlay, assets, files, mut source, _, _, _) = sandbox_host();
    let (_, _, _, mut target, renderer, mut caches, mut state) = sandbox_host();
    let mut setup =
        BattleSetup::from_start(&files, source.runtime(), BattleStart::Encounter(0)).unwrap();
    setup.map_id = source.runtime().map_id().0.wrapping_add(7);
    let start = source.debug_battle(0);
    assert_eq!(target.debug_battle(0).fault, None);
    assert_eq!(source.battle_identity(), target.battle_identity());
    let mut stage = Stage::load_with(
        &overlay,
        &assets,
        source.runtime().dialogue_pack(),
        &CommandUiArt::load_overlay(&overlay).unwrap(),
    )
    .unwrap();
    stage
        .begin_session_fixture(&assets, &source, &setup, start)
        .unwrap();
    assert!(!stage.advance_fixture(&assets).updated);
    let rejected = stage.observe_session(&assets, &target, None, None);
    assert!(rejected.error.is_some());
    assert!(!rejected.abort_battle);
    let before = target.state_stamp();
    state.set_stage(stage);
    let effects = state.step(&mut target, Pad::NEUTRAL, &assets);
    assert!(matches!(
        compose(&renderer, &state, &mut caches, &target, &overlay),
        Err(Unsupported::Stage(_))
    ));
    assert!(!effects.errors.is_empty());
    assert_eq!(before, target.state_stamp());
    assert!(
        target.battle_active(),
        "a foreign stage cannot abort the target"
    );
}

#[test]
fn session_battle_fixture_binds_identity_setup_override_and_rejects_spoofed_observations() {
    let (overlay, assets, files, mut session, renderer, mut caches, mut state) = sandbox_host();
    let (_, skip_assets, _, mut skip_session, _, mut skip_caches, mut skip_state) = sandbox_host();

    let mut override_setup =
        BattleSetup::from_start(&files, session.runtime(), BattleStart::Encounter(0)).unwrap();
    override_setup.map_id = session.runtime().map_id().0.wrapping_add(7);

    // Negative: cannot bind a session fixture before any session battle is active.
    assert!(
        state
            .begin_session_battle_fixture(
                &assets,
                &session,
                &override_setup,
                BattleFrame::default(),
            )
            .is_err()
    );

    let start = session.debug_battle(0);
    assert_eq!(start.fault, None);
    let skip_start = skip_session.debug_battle(0);
    assert_eq!(skip_start.fault, None);

    // Negative: faulted frame, missing started, wrong BattleStart, mutated view,
    // and mismatched vehicle_index are all rejected at install time.
    let mut faulted = clone_battle_frame(&start);
    faulted.fault = Some("injected fault".into());
    assert!(
        state
            .begin_session_battle_fixture(&assets, &session, &override_setup, faulted)
            .is_err()
    );
    let mut no_start = clone_battle_frame(&start);
    no_start.started = None;
    assert!(
        state
            .begin_session_battle_fixture(&assets, &session, &override_setup, no_start)
            .is_err()
    );
    let mut wrong_start = clone_battle_frame(&start);
    wrong_start.started = Some(BattleStart::Encounter(1));
    assert!(
        state
            .begin_session_battle_fixture(&assets, &session, &override_setup, wrong_start)
            .is_err()
    );
    let mut wrong_view = clone_battle_frame(&start);
    wrong_view.view.as_mut().unwrap().party[0].hp ^= 1;
    assert!(
        state
            .begin_session_battle_fixture(&assets, &session, &override_setup, wrong_view)
            .is_err()
    );
    let mut wrong_vehicle =
        BattleSetup::from_start(&files, session.runtime(), BattleStart::Encounter(0)).unwrap();
    wrong_vehicle.vehicle_index = Some(1);
    assert!(
        state
            .begin_session_battle_fixture(
                &assets,
                &session,
                &wrong_vehicle,
                clone_battle_frame(&start),
            )
            .is_err()
    );

    // Positive: valid session fixture installs with overridden map_id and composes at tick 0.
    state
        .begin_session_battle_fixture(
            &assets,
            &session,
            &override_setup,
            clone_battle_frame(&start),
        )
        .expect("session battle fixture installs");
    skip_state
        .begin_session_battle_fixture(&skip_assets, &skip_session, &override_setup, skip_start)
        .expect("skip session battle fixture installs");
    assert_eq!(state.driver(Some(&session)), BattleDriver::Session);

    let tick0 = compose(&renderer, &state, &mut caches, &session, &overlay)
        .expect("tick-0 session battle fixture composes");
    tick0.covered(FULL).unwrap();

    for _ in 0..8 {
        let token = state.begin_tick(Some(session.activity()));
        // Negative: mid-tick compose is refused.
        assert!(matches!(
            compose(&renderer, &state, &mut caches, &session, &overlay),
            Err(Unsupported::Stage(_))
        ));
        let frame = session.frame(Pad::NEUTRAL);
        assert!(
            state
                .observe_frame(token, &session, frame, &assets)
                .battle
                .updated
        );
        let _ = compose(&renderer, &state, &mut caches, &session, &overlay)
            .expect("observed session battle fixture tick composes");

        let skip_token = skip_state.begin_tick(Some(skip_session.activity()));
        let skip_frame = skip_session.frame(Pad::NEUTRAL);
        let _ = skip_state.observe_frame(skip_token, &skip_session, skip_frame, &skip_assets);
    }

    let clocks_before = state.stage().overlay_clocks();
    let drawn = compose(&renderer, &state, &mut caches, &session, &overlay)
        .expect("final session battle fixture composes");
    let repeat = compose(&renderer, &state, &mut caches, &session, &overlay).unwrap();
    let skipped = compose(
        &renderer,
        &skip_state,
        &mut skip_caches,
        &skip_session,
        &overlay,
    )
    .unwrap();
    assert_eq!(state.stage().overlay_clocks(), clocks_before);
    assert_eq!(repeat, drawn);
    assert_eq!(skipped, drawn);

    let mut surface = Surface::default();
    state.stage().draw(&mut surface).unwrap();
    assert_eq!(drawn.rgb(), surface.layer().rgb());

    // Negative: swapped session at same formation (different battle sequence / tick) is refused.
    let (_, _, _, mut other_session, _, _, _) = sandbox_host();
    let _ = other_session.debug_battle(0);
    for _ in 0..9 {
        let _ = other_session.frame(Pad::NEUTRAL);
    }
    assert!(matches!(
        compose(&renderer, &state, &mut caches, &other_session, &overlay),
        Err(Unsupported::Stage(_))
    ));

    // Negative: binding a post-tick session (ticks > 0) is rejected.
    assert!(
        state
            .begin_session_battle_fixture(&assets, &session, &override_setup, start)
            .is_err()
    );

    // Negative: advance_battle_fixture must not step a SessionFixture and refuses compose_frame.
    let clocks_before_wrong_driver = skip_state.stage().overlay_clocks();
    let wrong_token = skip_state.begin_tick(Some(skip_session.activity()));
    assert!(
        !skip_state
            .advance_battle_fixture(wrong_token, Some(&skip_session), &skip_assets)
            .battle
            .updated
    );
    assert_eq!(
        skip_state.stage().overlay_clocks(),
        clocks_before_wrong_driver
    );
    assert!(matches!(
        compose(
            &renderer,
            &skip_state,
            &mut skip_caches,
            &skip_session,
            &overlay
        ),
        Err(Unsupported::Stage(_))
    ));

    // Re-sync skip_state on one battle tick, then test unobserved advance, abort, and rematch.
    let sync_token = skip_state.begin_tick(Some(skip_session.activity()));
    let sync_frame = skip_session.frame(Pad::NEUTRAL);
    assert!(
        skip_state
            .observe_frame(sync_token, &skip_session, sync_frame, &skip_assets)
            .battle
            .updated
    );
    compose(
        &renderer,
        &skip_state,
        &mut skip_caches,
        &skip_session,
        &overlay,
    )
    .expect("resynced session fixture composes");

    let _ = skip_session.frame(Pad::NEUTRAL);
    assert!(matches!(
        compose(
            &renderer,
            &skip_state,
            &mut skip_caches,
            &skip_session,
            &overlay
        ),
        Err(Unsupported::Stage(_))
    ));

    // Aborting behind PresentationState's back refuses compose_frame and never
    // falls back to BattleDriver::Fixture.
    skip_session.abort_battle();
    assert_ne!(
        skip_state.driver(Some(&skip_session)),
        BattleDriver::Fixture
    );
    assert!(
        compose(
            &renderer,
            &skip_state,
            &mut skip_caches,
            &skip_session,
            &overlay
        )
        .is_err()
    );

    // Starting a rematch behind PresentationState's back (new sequence) is refused.
    let rematch = skip_session.debug_battle(0);
    assert_eq!(rematch.fault, None);
    assert!(matches!(
        compose(
            &renderer,
            &skip_state,
            &mut skip_caches,
            &skip_session,
            &overlay
        ),
        Err(Unsupported::Stage(_))
    ));

    // A rematch alone cannot restore the missed session frame. Restart the
    // presenter before installing the new runtime battle without its override.
    assert!(
        !skip_state
            .observe_battle_frame(&skip_assets, &skip_session, clone_battle_frame(&rematch))
            .errors
            .is_empty()
    );
    let _ = skip_state.enter_field(&skip_session);
    let _ = skip_state.observe_battle_frame(&skip_assets, &skip_session, rematch);
    let token = skip_state.begin_tick(Some(skip_session.activity()));
    let next = skip_session.frame(Pad::NEUTRAL);
    assert!(
        skip_state
            .observe_frame(token, &skip_session, next, &skip_assets)
            .battle
            .updated
    );
    compose(
        &renderer,
        &skip_state,
        &mut skip_caches,
        &skip_session,
        &overlay,
    )
    .expect("ordinary battle after session fixture composes with Runtime binding");
}
