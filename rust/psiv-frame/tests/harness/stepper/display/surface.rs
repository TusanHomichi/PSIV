//! Field-canvas `InitVramAndCram` visibility and battle-time transition-plane suppression.
use super::*;

impl CoverRun {
    fn check_field(&self, hidden: bool, canvas: bool) {
        let p = &self.presenter;
        let s = &self.session;
        let state = || {
            (
                p.display(),
                p.tick(),
                p.visuals().vram_blanked(),
                p.is_synced_with(s),
            )
        };
        let before = state();
        for _ in 0..2 {
            assert_eq!(
                p.hides_field_plane(s),
                hidden,
                "hidden at tick {}",
                p.tick()
            );
            assert_eq!(
                p.shows_field_canvas(s),
                canvas,
                "field canvas at tick {}",
                p.tick()
            );
            assert_eq!(state(), before);
        }
    }
}

fn start_real_battle(run: &mut CoverRun) {
    let battle = run.session.debug_battle(0);
    let entered = run
        .presenter
        .observe_battle_frame(&run.assets, &run.session, battle);
    assert!(entered.errors.is_empty(), "{:?}", entered.errors);
    assert!(entered.battle.error.is_none() && !entered.battle.abort_battle);
    assert!(run.session.battle_active() && run.presenter.battle_active());
}

#[test]
fn shows_field_canvas_hides_after_init_vram_while_keeping_picture_plane_eligible() {
    let mod_scenes = compile_scenes(&["scene 0x7F31\nwait 2\ninit_vram\nwait 4\nend\n"]);
    let selectors = selectors_from(&[("PSIV_DEBUG_EVENT", "0x7F31")], &[]);
    let (assets, session, presenter) = sandbox_host(&selectors, Some(&mod_scenes));
    let mut run = CoverRun {
        assets,
        session,
        presenter,
        stepper: HarnessStepper::new(selectors, ShotSchedule::Unset),
    };
    assert!(run.presenter.is_synced_with(&run.session));
    assert!(!run.presenter.visuals().vram_blanked());
    run.check_field(false, true);

    for tick in 1..=30 {
        run.field_tick();
        assert_eq!(run.presenter.tick(), tick);
    }
    assert!(run.session.runtime().scene_active());
    assert!(!run.presenter.visuals().vram_blanked());
    run.check_field(false, true);

    for _ in 0..40 {
        run.field_tick();
        if run.presenter.visuals().vram_blanked() {
            break;
        }
    }
    for _ in 0..2 {
        assert!(run.session.runtime().scene_active() && run.presenter.visuals().vram_blanked());
        assert!(run.presenter.is_synced_with(&run.session));
        run.check_field(false, false);
        run.field_tick();
    }
    for _ in 0..20 {
        if !run.session.runtime().scene_active() {
            break;
        }
        run.field_tick();
    }
    assert!(!run.session.runtime().scene_active() && !run.presenter.visuals().vram_blanked());
    assert!(run.presenter.is_synced_with(&run.session));
    run.check_field(false, true);
    run.session.start_title();
    assert!(run.session.title().is_some());
    run.check_field(true, false);
}

#[test]
fn visible_transition_suppresses_field_cover_in_battle_while_keeping_scene_cover() {
    let mut run = enter_partial_doorway();
    start_real_battle(&mut run);
    run.check_field(true, false);
    assert_eq!(run.raw(TransitionKind::Doorway), Some(full_black(1)));
    run.check(None);

    for expected in [full_black(1), full_black(2)] {
        assert_eq!(
            run.step(Pad::NEUTRAL),
            StepDriver::Battle(BattleDriver::Session)
        );
        assert!(run.presenter.is_synced_with(&run.session));
        assert!(run.session.battle_active() && run.presenter.battle_active());
        assert_eq!(run.raw(TransitionKind::Doorway), Some(expected));
        run.check(None);
    }

    // Exiting back to the field while Doorway is still active re-exposes the Field cover.
    run.session.abort_battle();
    assert_eq!(
        run.step(Pad::NEUTRAL),
        StepDriver::Battle(BattleDriver::Field)
    );
    assert!(run.presenter.is_synced_with(&run.session));
    assert!(!run.session.battle_active() && !run.presenter.battle_active());
    run.check_field(false, true);
    assert_eq!(run.raw(TransitionKind::Doorway), Some(full_black(2)));
    run.check(Some((CoverPlane::Field, full_black(2))));

    // Static battle fixture also suppresses the Field cover while retaining its clock.
    let (setup, view) = command_idle_battle_fixture(&run.session);
    let _ = run
        .presenter
        .begin_battle_fixture(&run.assets, Some(&run.session), &setup, view)
        .expect("static fixture installs over active Doorway");
    assert!(!run.session.battle_active() && run.presenter.battle_active());
    assert!(run.presenter.is_synced_with(&run.session));
    run.check_field(true, false);
    assert_eq!(run.raw(TransitionKind::Doorway), Some(full_black(2)));
    run.check(None);

    assert_eq!(
        run.step(Pad::NEUTRAL),
        StepDriver::Battle(BattleDriver::Fixture)
    );
    assert!(run.presenter.is_synced_with(&run.session));
    assert_eq!(run.raw(TransitionKind::Doorway), Some(full_black(3)));
    run.check(None);

    // A scene wipe is above the battle layer.
    let mut run = CoverRun::field();
    let solid = full_black(PALETTE_LEVELS);
    assert_eq!(run.raw(TransitionKind::GameStart), Some(solid));
    run.check(Some((CoverPlane::Scene, solid)));

    start_real_battle(&mut run);
    assert_eq!(run.raw(TransitionKind::GameStart), Some(solid));
    run.check(Some((CoverPlane::Scene, solid)));

    assert_eq!(
        run.step(Pad::NEUTRAL),
        StepDriver::Battle(BattleDriver::Session)
    );
    assert!(run.presenter.is_synced_with(&run.session));
    let wipe = run
        .raw(TransitionKind::GameStart)
        .expect("game-start wipe remains active in battle");
    assert_eq!(wipe.color, TransitionColor::Black);
    assert_eq!(wipe.level, PALETTE_LEVELS);
    assert!(matches!(wipe.geometry, TransitionGeometry::Wipe(_)));
    run.check(Some((CoverPlane::Scene, wipe)));

    run.restore_title(TransitionKind::GameStart, wipe);
}
