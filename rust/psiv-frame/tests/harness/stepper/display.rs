//! Suppress live field fills on title/battle and cover transitions on title or level zero.
use super::*;
use psiv_frame::display::CoverPlane;
use psiv_frame::transitions::{
    PALETTE_LEVELS, TransitionColor, TransitionGeometry, TransitionKind, TransitionVisual,
};
use psiv_runtime::RuntimeEvent;

mod surface;

struct LitDarkField {
    _scratch: psiv_testkit::TempDir,
    assets: SandboxPictures,
    session: Session,
    presenter: PresentationState,
    stepper: HarnessStepper,
    expected_off: [u8; 3],
}

fn boot_lit_display_off_field(label: &str) -> LitDarkField {
    let scratch = psiv_testkit::scratch_dir(label);
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let map_path = scratch.join(TOWN_JSON);
    let mut record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&map_path).unwrap()).unwrap();
    record["map_update_palette"] = serde_json::json!(vec![0x0222u16; 64]);
    std::fs::write(&map_path, serde_json::to_vec_pretty(&record).unwrap()).unwrap();

    let mod_scenes = compile_scenes(&["scene 0x7F30\nfade_out\nwait 60\nend\n"]);
    let selectors = selectors_from(&[("PSIV_DEBUG_EVENT", "0x7F30")], &[]);
    let (assets, mut session, mut presenter) =
        sandbox_host_at(scratch.path(), &selectors, Some(&mod_scenes));
    let mut stepper = HarnessStepper::new(selectors, ShotSchedule::Unset);

    assert!(session.runtime().cram().live && session.runtime().cram().display);
    assert_overlays_suppressed(&presenter, &session, "lit field startup before fade_out");

    for _ in 1..=45 {
        let out = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert_eq!(out.driver, StepDriver::Battle(BattleDriver::Field));
        assert!(out.hooks.errors.is_empty(), "{:?}", out.hooks.errors);
        if let Some(expected_off) = display_off_colour(session.runtime().cram()) {
            return LitDarkField {
                _scratch: scratch,
                assets,
                session,
                presenter,
                stepper,
                expected_off,
            };
        }
    }
    panic!("fade_out on lit sandbox town must disable live CRAM display");
}

fn assert_suppressed_over_live_off(
    presenter: &PresentationState,
    session: &Session,
    expected_off: [u8; 3],
    expect_poison_flag: bool,
    label: &str,
) {
    assert_eq!(
        display_off_colour(session.runtime().cram()),
        Some(expected_off)
    );
    assert_eq!(presenter.display().poison_flash(), expect_poison_flag);
    assert_overlays_suppressed(presenter, session, label);
}

#[test]
fn display_overlays_suppress_live_display_off_and_poison_on_title_and_battle() {
    // 1. Live CRAM display_off + FieldPoisonFlash on field -> suppressed on title.
    let mut run = boot_lit_display_off_field("stepper-display-off-title");
    assert!(!run.presenter.battle_active() && run.session.title().is_none());
    assert_display_overlays(
        &run.presenter,
        &run.session,
        false,
        Some(run.expected_off),
        "lit dark field",
    );
    trigger_poison_flash(&mut run.presenter, &run.session);
    assert_display_overlays(
        &run.presenter,
        &run.session,
        true,
        Some(run.expected_off),
        "lit dark field with poison flash",
    );

    let _ = run.session.start_title();
    assert!(run.session.title().is_some() && !run.presenter.battle_active());
    assert_suppressed_over_live_off(
        &run.presenter,
        &run.session,
        run.expected_off,
        true,
        "title",
    );

    let title_step = run.stepper.step(
        &mut run.session,
        &mut run.presenter,
        &run.assets,
        Pad::NEUTRAL,
    );
    assert_eq!(title_step.driver, StepDriver::Title);
    assert!(
        title_step.effects.errors.is_empty(),
        "{:?}",
        title_step.effects.errors
    );
    assert_suppressed_over_live_off(
        &run.presenter,
        &run.session,
        run.expected_off,
        false,
        "stepped title",
    );

    // 2. Live CRAM display_off + FieldPoisonFlash on field -> suppressed on BattleDriver::Fixture.
    let mut run = boot_lit_display_off_field("stepper-display-off-fixture");
    trigger_poison_flash(&mut run.presenter, &run.session);
    assert_display_overlays(
        &run.presenter,
        &run.session,
        true,
        Some(run.expected_off),
        "lit field before battle fixture",
    );

    let (setup, view) = command_idle_battle_fixture(&run.session);
    let _ = run
        .presenter
        .begin_battle_fixture(&run.assets, Some(&run.session), &setup, view)
        .expect("static fixture installs over lit dark field");
    assert!(run.session.title().is_none() && run.presenter.battle_active());
    assert_suppressed_over_live_off(
        &run.presenter,
        &run.session,
        run.expected_off,
        true,
        "battle fixture",
    );

    let fixture_step = run.stepper.step(
        &mut run.session,
        &mut run.presenter,
        &run.assets,
        Pad::NEUTRAL,
    );
    assert_eq!(
        fixture_step.driver,
        StepDriver::Battle(BattleDriver::Fixture)
    );
    assert!(
        fixture_step.effects.errors.is_empty(),
        "{:?}",
        fixture_step.effects.errors
    );
    assert_suppressed_over_live_off(
        &run.presenter,
        &run.session,
        run.expected_off,
        false,
        "stepped fixture",
    );
}

const fn full_black(level: u8) -> TransitionVisual {
    TransitionVisual {
        color: TransitionColor::Black,
        level,
        geometry: TransitionGeometry::Full,
    }
}

struct CoverRun {
    assets: SandboxPictures,
    session: Session,
    presenter: PresentationState,
    stepper: HarnessStepper,
}

impl CoverRun {
    fn field() -> Self {
        let selectors = selectors_from(&[("PSIV_DEBUG_SHOT", "/v/unused.png")], &[]);
        let (assets, session, presenter) = sandbox_host(&selectors, None);
        let stepper = HarnessStepper::new(selectors, ShotSchedule::Unset);
        assert!(session.title().is_none());
        Self {
            assets,
            session,
            presenter,
            stepper,
        }
    }

    fn step(&mut self, pad: Pad) -> StepDriver {
        let out = self
            .stepper
            .step(&mut self.session, &mut self.presenter, &self.assets, pad);
        assert!(out.hooks.errors.is_empty(), "{:?}", out.hooks.errors);
        assert!(out.effects.errors.is_empty(), "{:?}", out.effects.errors);
        out.driver
    }

    fn field_tick(&mut self) {
        assert_eq!(
            self.step(Pad::NEUTRAL),
            StepDriver::Battle(BattleDriver::Field)
        );
    }

    fn raw(&self, kind: TransitionKind) -> Option<TransitionVisual> {
        let cover = self
            .presenter
            .display()
            .transition()
            .expect("active cover clock");
        assert_eq!(cover.kind(), kind);
        cover.visual()
    }

    fn check(&self, expected: Option<(CoverPlane, TransitionVisual)>) {
        assert_cover(&self.presenter, &self.session, expected);
    }

    fn restore_title(&mut self, kind: TransitionKind, retained: TransitionVisual) {
        self.session.start_title();
        assert!(self.session.title().is_some());
        assert_eq!(self.raw(kind), Some(retained));
        self.check(None);
    }
}

fn assert_cover(
    presenter: &PresentationState,
    session: &Session,
    expected: Option<(CoverPlane, TransitionVisual)>,
) {
    let state = || {
        (
            presenter.display(),
            presenter.tick(),
            presenter.is_synced_with(session),
        )
    };
    let before = state();
    for _ in 0..2 {
        assert_eq!(
            presenter.visible_transition(session),
            expected,
            "tick {}",
            presenter.tick()
        );
        assert_eq!(state(), before);
    }
}

#[test]
fn visible_transition_tracks_field_game_start_and_suppresses_retained_cover_on_title() {
    let (_assets, title, presenter) = sandbox_host(&selectors_from(&[], &[]), None);
    assert!(title.title().is_some());
    assert_eq!(presenter.display().transition(), None);
    assert_cover(&presenter, &title, None);

    let mut run = CoverRun::field();
    let solid = full_black(PALETTE_LEVELS);
    let kind = TransitionKind::GameStart;
    let wipe = |run: &CoverRun| {
        let visual = run.raw(kind).expect("wipe");
        assert_eq!(visual.color, TransitionColor::Black);
        assert_eq!(visual.level, PALETTE_LEVELS);
        assert!(matches!(visual.geometry, TransitionGeometry::Wipe(_)));
        visual
    };
    assert_eq!(run.raw(kind), Some(solid));
    run.check(Some((CoverPlane::Scene, solid)));
    for _ in 1..=7 {
        run.field_tick();
        run.check(Some((CoverPlane::Scene, wipe(&run))));
    }
    for _ in 8..18 {
        run.field_tick();
        assert_eq!(run.raw(kind), None);
        run.check(None);
    }
    run.field_tick();
    assert_eq!(run.presenter.display().transition(), None);
    run.check(None);

    let mut run = CoverRun::field();
    run.check(Some((CoverPlane::Scene, solid)));
    run.restore_title(kind, solid);
    assert_eq!(run.step(Pad::NEUTRAL), StepDriver::Title);
    wipe(&run);
    run.check(None);
}

#[test]
fn visible_transition_hides_transparent_level_zero_on_fade_out_and_fade_in() {
    let mut run = CoverRun::field();
    for (event, kind, levels) in [
        (
            RuntimeEvent::TeleportFadeOut,
            TransitionKind::SceneFadeOut,
            &[0, 1][..],
        ),
        (
            RuntimeEvent::Teleported { reload_frames: 14 },
            TransitionKind::SceneFadeIn,
            &[7, 6, 6, 5, 5, 4, 4, 3, 3, 2, 2, 1, 1, 0][..],
        ),
    ] {
        let effects = run.presenter.observe_events(&run.session, &[event]);
        assert!(effects.errors.is_empty(), "{:?}", effects.errors);
        for (age, &level) in levels.iter().enumerate() {
            if age > 0 {
                run.field_tick();
            }
            let visual = full_black(level);
            assert_eq!(run.raw(kind), Some(visual), "age {age}");
            run.check((level > 0).then_some((CoverPlane::Scene, visual)));
        }
    }
    run.field_tick();
    assert_eq!(run.presenter.display().transition(), None);
    run.check(None);
}

fn enter_partial_doorway() -> CoverRun {
    let mut run = CoverRun::field();
    for tick in 1..=80 {
        let pad = if tick >= 20 {
            Pad::new(Button::Up)
        } else {
            Pad::NEUTRAL
        };
        assert_eq!(run.step(pad), StepDriver::Battle(BattleDriver::Field));
        if run.session.runtime().map_id().0 == 0x11 {
            break;
        }
    }
    assert_eq!(
        run.session.runtime().map_id().0,
        0x11,
        "must enter SandboxHall"
    );
    assert_eq!(run.raw(TransitionKind::Doorway), None);
    run.check(None);
    run.field_tick();
    run.check(Some((CoverPlane::Field, full_black(1))));
    assert_eq!(run.raw(TransitionKind::Doorway), Some(full_black(1)));
    run
}

#[test]
fn visible_transition_covers_doorways_and_unlit_scene_starts_below_the_stage() {
    enter_partial_doorway().restore_title(TransitionKind::Doorway, full_black(1));

    let mut run = CoverRun::field();
    assert!(!run.session.runtime().cram().live);
    let effects = run.presenter.start_debug_scene(&run.session, 0x8001);
    assert!(effects.errors.is_empty(), "{:?}", effects.errors);
    assert_eq!(
        run.raw(TransitionKind::SceneStart),
        Some(full_black(PALETTE_LEVELS))
    );
    run.check(Some((CoverPlane::Field, full_black(PALETTE_LEVELS))));
    run.field_tick();
    run.check(Some((CoverPlane::Field, full_black(1))));
}

#[test]
fn visible_transition_places_encounter_screen_above_windows_until_title_returns() {
    let mut run = CoverRun::field();
    let entry = run.session.debug_encounter_entry(0);
    let effects = run.presenter.observe_events(&run.session, &[entry]);
    assert!(effects.errors.is_empty(), "{:?}", effects.errors);
    for _ in 1..=120 {
        run.step(Pad::NEUTRAL);
        if run.session.runtime().battle_load_view().is_none()
            && let Some(word) = run.session.runtime().battle_entry_screen()
        {
            let expected = TransitionVisual {
                color: TransitionColor::Cram(word),
                ..full_black(PALETTE_LEVELS)
            };
            assert_eq!(run.raw(TransitionKind::Screen(word)), Some(expected));
            run.check(Some((CoverPlane::AboveWindows, expected)));
            run.restore_title(TransitionKind::Screen(word), expected);
            return;
        }
    }
    panic!("expected an encounter screen before battle loading");
}
