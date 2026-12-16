//! Suppress both live field fills on the title and battle planes.
use super::*;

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
