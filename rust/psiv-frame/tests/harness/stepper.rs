//! Focused zero-ROM integration tests for [`psiv_frame::harness::HarnessStepper`]
//! over the committed MIT sandbox pack (`packs/sandbox/`).
//!
//! Covers pre-`begin_tick(T)` capture visibility, shared readback for coinciding
//! paths, duplicate-capture/mid-tick controls, title vs field capture clocks,
//! tick-30 / `event_frame` trigger timing and duplicate-trigger controls,
//! camp/telepipe lead-in and `DebugCampReceiptPin`, `RetailPace` cadence, and
//! `BattleDriver` dispatch without Godot, ROM assets, or global env mutation.

use crate::{SandboxPictures, compile_scenes, sandbox_host_at, selectors_from};
use std::collections::BTreeMap;

use psiv_core::{EventIndex, Flag};
use psiv_data::{DataSceneProgram, GameData};
use psiv_frame::animation::DebugCampReceiptPin;

use crate::display_overlays::*;
use psiv_frame::battle::setup::BattleSetup;
use psiv_frame::battle::stage::BattleDriver;
use psiv_frame::display::display_off_colour;
use psiv_frame::harness::{
    BootOptions, HarnessStepper, LaunchSelectors, ShotSchedule, StepDriver, boot_session,
    format_debug_state,
};
use psiv_frame::presenter::PresentationState;

use psiv_runtime::{
    BattleStart, BattleView, Button, CampPage, EnemyStatus, Pad, PartyStatus,
    RETAIL_DISMISS_HOLD_FRAMES, Session,
};

const TOWN_JSON: &str = "maps/010_SandboxTown.json";
fn sandbox_host(
    selectors: &LaunchSelectors,
    mod_scenes: Option<&BTreeMap<u16, DataSceneProgram>>,
) -> (SandboxPictures, Session, PresentationState) {
    sandbox_host_at(&psiv_testkit::sandbox_pack(), selectors, mod_scenes)
}

fn command_idle_battle_fixture(session: &Session) -> (BattleSetup, BattleView) {
    let setup = BattleSetup::from_start(
        session.battle_files().expect("sandbox battle files"),
        session.runtime(),
        BattleStart::Encounter(0),
    )
    .expect("sandbox formation 0 setup");
    let party = setup
        .party
        .iter()
        .map(|member| PartyStatus {
            fighter: member.fighter_id,
            name: member.name.as_str().into(),
            hp: member.hp,
            max_hp: member.hp,
            tp: member.tp,
            status: 0,
        })
        .collect();
    let enemies = setup
        .enemies
        .iter()
        .map(|enemy| EnemyStatus {
            fighter: enemy.fighter_id,
            name: enemy.name.as_str().into(),
            visible: true,
            enemy_id: enemy.enemy_id,
            position: None,
        })
        .collect();
    (setup, BattleView::command_idle(party, enemies))
}

mod display;

#[test]
fn schedule_shot_is_visible_before_begin_tick_shares_readback_and_blocks_duplicates() {
    let selectors = selectors_from(
        &[
            ("PSIV_DEBUG_SHOT_SCHEDULE", "/virtual/schedule.json"),
            ("PSIV_DEBUG_SHOT", "/virtual/ignored.png"),
            ("PSIV_DEBUG_STATE", "/virtual/ignored.json"),
        ],
        &[],
    );
    let schedule = ShotSchedule::from_selector(&selectors, |_| {
        Ok(r#"[
            {"tick": 1, "shot": "/virtual/t1.png"},
            {"tick": 3, "shot": "/virtual/t3-a.png", "state": "/virtual/t3-a.json"},
            {"tick": 3, "shot": "/virtual/t3-b.png", "state": "/virtual/t3-b.json"},
            {"tick": 4, "shot": "/virtual/t4.png"}
        ]"#
        .into())
    });
    let (assets, mut session, mut presenter) = sandbox_host(&selectors, None);
    let mut stepper = HarnessStepper::new(selectors, schedule);

    // Tick 1 capture is visible BEFORE begin_tick(1) while presenter is synced at tick 0.
    assert_eq!(presenter.tick(), 0);
    assert!(presenter.is_synced_with(&session));
    let peek = stepper
        .pending_capture(&session, &presenter)
        .expect("tick 1 pending before begin_tick(1)");
    assert_eq!(peek.tick, 1);
    assert!(!peek.on_title);
    assert_eq!(peek.shot_paths, vec!["/virtual/t1.png"]);
    assert!(peek.state_paths.is_empty());

    let taken = stepper
        .take_pending_capture(&session, &presenter)
        .expect("take tick 1 capture");
    assert_eq!(taken, peek);

    // Duplicate-capture control: taking again before stepping must yield None.
    assert_eq!(stepper.pending_capture(&session, &presenter), None);
    assert_eq!(stepper.take_pending_capture(&session, &presenter), None);

    // Step tick 1 -> tick 2 (no capture at tick 2).
    let step1 = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(step1.tick, 1);
    assert_eq!(presenter.tick(), 1);
    assert_eq!(stepper.pending_capture(&session, &presenter), None);

    let step2 = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(step2.tick, 2);
    assert_eq!(presenter.tick(), 2);

    // Tick 3 has two coinciding shot paths and two coinciding state paths:
    // readback and state build each run ONCE and share the result across paths in order.
    let cap3 = stepper
        .take_pending_capture(&session, &presenter)
        .expect("tick 3 capture pending before begin_tick(3)");
    assert_eq!(cap3.tick, 3);
    let mut readbacks = 0usize;
    let mut written_shots = Vec::new();
    let count = cap3
        .emit_shots(
            || -> Result<u32, ()> {
                readbacks += 1;
                Ok(0xDEAD_BEEF)
            },
            |path, frame| {
                written_shots.push((path.to_owned(), *frame));
                Ok(())
            },
        )
        .expect("emit shots");
    assert_eq!(count, 2);
    assert_eq!(readbacks, 1, "coinciding paths must share one readback");
    assert_eq!(
        written_shots,
        vec![
            ("/virtual/t3-a.png".to_owned(), 0xDEAD_BEEF),
            ("/virtual/t3-b.png".to_owned(), 0xDEAD_BEEF),
        ]
    );

    let mut state_builds = 0usize;
    let mut written_states = Vec::new();
    let state_count = cap3
        .emit_states(
            |tick| -> Result<String, ()> {
                state_builds += 1;
                Ok(format!("tick:{tick}"))
            },
            |path, report| {
                written_states.push((path.to_owned(), report.clone()));
                Ok(())
            },
        )
        .expect("emit states");
    assert_eq!(state_count, 2);
    assert_eq!(state_builds, 1, "coinciding state dumps must build once");
    assert_eq!(
        written_states,
        vec![
            ("/virtual/t3-a.json".to_owned(), "tick:3".to_owned()),
            ("/virtual/t3-b.json".to_owned(), "tick:3".to_owned()),
        ]
    );

    // Negative control: mid-tick (after begin_tick, before observe_frame) refuses capture.
    let step3 = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(step3.tick, 3);
    assert!(
        stepper.pending_capture(&session, &presenter).is_some(),
        "tick 4 is visible while synced at tick 3"
    );
    let token = presenter.begin_tick(Some(session.activity()));
    assert!(
        !presenter.is_synced_with(&session),
        "begin_tick clears sync guard"
    );
    assert_eq!(
        stepper.pending_capture(&session, &presenter),
        None,
        "mid-tick capture must be refused"
    );
    let frame = session.frame(Pad::NEUTRAL);
    let _ = presenter.observe_frame(token, &session, frame, &assets);
    assert_eq!(presenter.tick(), 4);
    // Tick 4 was stepped past without capturing; tick 5 has nothing scheduled.
    assert_eq!(stepper.pending_capture(&session, &presenter), None);

    // Negative control: invalid schedule never falls back to single-shot selectors.
    let invalid_selectors = selectors_from(
        &[
            ("PSIV_DEBUG_SHOT_SCHEDULE", "/virtual/broken.json"),
            ("PSIV_DEBUG_SHOT", "/virtual/fallback.png"),
            ("PSIV_DEBUG_SHOT_FRAME", "1"),
            ("PSIV_DEBUG_STATE", "/virtual/fallback.json"),
        ],
        &[],
    );
    let invalid_schedule = ShotSchedule::from_selector(&invalid_selectors, |_| Err("bad".into()));
    let (_assets2, session2, presenter2) = sandbox_host(&invalid_selectors, None);
    let invalid_stepper = HarnessStepper::new(invalid_selectors, invalid_schedule);
    assert_eq!(
        invalid_stepper.pending_capture(&session2, &presenter2),
        None
    );
}

#[test]
fn title_capture_requires_title_shot_and_ignores_shot_last() {
    let selectors = selectors_from(
        &[
            ("PSIV_DEBUG_TITLE_SHOT", "1"),
            ("PSIV_DEBUG_SHOT", "/virtual/title.png"),
            ("PSIV_DEBUG_SHOT_FRAME", "2"),
            ("PSIV_DEBUG_SHOT_LAST", "3"),
            ("PSIV_DEBUG_STATE", "/virtual/state.json"),
        ],
        &[],
    );
    let (assets, mut session, mut presenter) = sandbox_host(&selectors, None);
    assert!(session.title().is_some());
    assert_overlays_suppressed(&presenter, &session, "title startup");
    let mut stepper = HarnessStepper::new(selectors, ShotSchedule::Unset);

    assert_eq!(stepper.pending_capture(&session, &presenter), None);
    let step1 = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(step1.tick, 1);
    assert_eq!(step1.driver, StepDriver::Title);
    assert!(!step1.driver.is_gameplay_frame());
    assert_overlays_suppressed(&presenter, &session, "title tick 1");

    let cap2 = stepper
        .take_pending_capture(&session, &presenter)
        .expect("title shot pending before tick 2");
    assert_eq!(cap2.tick, 2);
    assert!(cap2.on_title);
    assert_eq!(cap2.shot_paths, vec!["/virtual/title.png"]);
    assert!(
        cap2.state_paths.is_empty(),
        "title does not emit state dumps"
    );

    let step2 = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(step2.driver, StepDriver::Title);
    assert_overlays_suppressed(&presenter, &session, "title tick 2");
    assert_eq!(
        stepper.pending_capture(&session, &presenter),
        None,
        "single-shot title capture must ignore PSIV_DEBUG_SHOT_LAST"
    );

    // Negative control: without PSIV_DEBUG_TITLE_SHOT=1, title never captures,
    // and title suppresses field display overlays even when FieldPoisonFlash is active.
    let no_title_shot = selectors_from(&[("PSIV_DEBUG_SHOT_FRAME", "1")], &[]);
    let (_assets2, session2, mut presenter2) = sandbox_host(&no_title_shot, None);
    let stepper2 = HarnessStepper::new(no_title_shot, ShotSchedule::Unset);
    assert_eq!(stepper2.pending_capture(&session2, &presenter2), None);
    trigger_poison_flash(&mut presenter2, &session2);
    assert_overlays_suppressed(&presenter2, &session2, "title with active poison flash");
}

#[test]
fn event_frame_timing_refusals_map_trigger_noop_and_duplicate_guards() {
    let mod_scenes = compile_scenes(&[
        "scene 0x7F01\nname \"First\"\nset_flag event:0x05\nwait 4\nend\n",
        "scene 0x7F02\nname \"Second\"\nset_flag event:0x06\nwait 4\nend\n",
    ]);

    // 1. Default event_frame (30): does not fire before 30, fires once at 30.
    let default_sel = selectors_from(&[("PSIV_DEBUG_EVENT", "0x7F01")], &[]);
    let (assets, mut session, mut presenter) = sandbox_host(&default_sel, Some(&mod_scenes));
    let mut stepper = HarnessStepper::new(default_sel, ShotSchedule::Unset);
    for tick in 1..30 {
        let out = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert_eq!(out.tick, tick);
        assert!(
            !session.runtime().scene_active(),
            "must not start at {tick}"
        );
        assert!(out.hooks.effects.is_empty());
    }
    let out30 = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(out30.tick, 30);
    assert_eq!(session.runtime().scene_event(), Some(EventIndex(0x7F01)));
    assert_eq!(out30.hooks.effects.len(), 1);
    assert!(out30.hooks.errors.is_empty());

    // Duplicate-trigger control: even if a fresh PresentationState reaches tick 30
    // again with the same stepper, the one-shot guard blocks a second trigger.
    let mut dup_presenter = PresentationState::default();
    let mut dup_session = boot_session(
        GameData::load(&psiv_testkit::sandbox_pack()).unwrap(),
        stepper.selectors(),
        &BootOptions {
            mod_scenes: Some(&mod_scenes),
            ..BootOptions::default()
        },
    )
    .unwrap()
    .session;
    let _ = dup_presenter.enter_field(&dup_session);
    for _ in 1..=30 {
        let out = stepper.step(&mut dup_session, &mut dup_presenter, &assets, Pad::NEUTRAL);
        assert!(
            out.hooks.effects.is_empty()
                && out.hooks.logs.is_empty()
                && out.hooks.errors.is_empty(),
            "one-shot guard must block duplicate tick-30/event triggers at tick {}",
            out.tick
        );
    }
    assert!(!dup_session.runtime().scene_active());

    // 2. Explicit PSIV_DEBUG_EVENT_FRAME=35 delays start past tick 30 to tick 35.
    let delayed_sel = selectors_from(
        &[
            ("PSIV_DEBUG_EVENT", "0x7F01"),
            ("PSIV_DEBUG_EVENT_FRAME", "35"),
        ],
        &[],
    );
    let (assets, mut session, mut presenter) = sandbox_host(&delayed_sel, Some(&mod_scenes));
    let mut stepper = HarnessStepper::new(delayed_sel, ShotSchedule::Unset);
    for tick in 1..35 {
        let out = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert!(
            !session.runtime().scene_active(),
            "must not fire at tick {tick}"
        );
        assert!(out.hooks.errors.is_empty());
    }
    let out35 = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(out35.tick, 35);
    assert_eq!(session.runtime().scene_event(), Some(EventIndex(0x7F01)));
    assert_eq!(out35.hooks.effects.len(), 1);

    // 3. Negative control: invalid/premature PSIV_DEBUG_EVENT_FRAME=29 reports one
    //    error at tick 30 and NEVER starts the event.
    let bad_frame_sel = selectors_from(
        &[
            ("PSIV_DEBUG_EVENT", "0x7F01"),
            ("PSIV_DEBUG_EVENT_FRAME", "29"),
        ],
        &[],
    );
    let (assets, mut session, mut presenter) = sandbox_host(&bad_frame_sel, Some(&mod_scenes));
    let mut stepper = HarnessStepper::new(bad_frame_sel, ShotSchedule::Unset);
    let mut error_ticks = Vec::new();
    for tick in 1..=35 {
        let out = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert!(
            !session.runtime().scene_active(),
            "refused event must not start at {tick}"
        );
        if !out.hooks.errors.is_empty() {
            error_ticks.push(tick);
        }
    }
    assert_eq!(error_ticks, vec![30]);

    // 4. Already-running same event is a clean map-trigger no-op; a different active
    //    scene refuses without clobbering the running scene.
    for (requested, expect_error) in [("0x7F01", false), ("0x7F02", true)] {
        let sel = selectors_from(&[("PSIV_DEBUG_EVENT", requested)], &[]);
        let (assets, mut session, mut presenter) = sandbox_host(&sel, Some(&mod_scenes));
        let mut stepper = HarnessStepper::new(sel, ShotSchedule::Unset);
        for _ in 1..=28 {
            let _ = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        }
        assert!(session.debug_start_event(0x7F01));
        let _ = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        let out30 = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert_eq!(out30.tick, 30);
        assert_eq!(!out30.hooks.errors.is_empty(), expect_error, "{requested}");
        assert_eq!(session.runtime().scene_event(), Some(EventIndex(0x7F01)));
    }
}

#[test]
fn camp_pin_tick30_camp_open_and_telepipe_preserve_presentation_tick() {
    // Pin is active ONLY for valid PSIV_DEBUG_CAMP selectors.
    for valid in ["1", "telepipe", "telepipe-message", "telepipe-close"] {
        let sel = selectors_from(&[("PSIV_DEBUG_CAMP", valid)], &[]);
        let stepper = HarnessStepper::new(sel, ShotSchedule::Unset);
        assert_eq!(
            stepper.camp_receipt_pin(),
            Some(DebugCampReceiptPin::tape_22()),
            "{valid}"
        );
        assert_eq!(
            stepper.render_options().debug_camp_receipt,
            Some(DebugCampReceiptPin::tape_22()),
            "{valid}"
        );
    }
    for invalid in [None, Some("0"), Some(""), Some("other")] {
        let env: Vec<(&str, &str)> = invalid
            .map(|v| vec![("PSIV_DEBUG_CAMP", v)])
            .unwrap_or_default();
        let sel = selectors_from(&env, &[]);
        let stepper = HarnessStepper::new(sel, ShotSchedule::Unset);
        assert_eq!(stepper.camp_receipt_pin(), None, "{invalid:?}");
        assert_eq!(stepper.render_options().debug_camp_receipt, None);
    }

    // Boot a plain field sandbox session and drive it with PSIV_DEBUG_CAMP=1.
    let camp_sel = selectors_from(&[("PSIV_DEBUG_CAMP", "1")], &[]);
    let plain_field = selectors_from(&[("PSIV_DEBUG_SHOT", "/v/unused.png")], &[]);
    let (assets, mut session, mut presenter) = sandbox_host(&plain_field, None);
    let mut stepper = HarnessStepper::new(camp_sel, ShotSchedule::Unset);
    for tick in 1..30 {
        let _ = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert!(
            session.camp_view().is_none(),
            "camp must not open at {tick}"
        );
    }
    let out30 = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(out30.tick, 30);
    assert_eq!(presenter.tick(), 30);
    assert!(out30.hooks.errors.is_empty());
    assert_eq!(
        session.camp_view().map(|v| v.page),
        Some(CampPage::Root),
        "camp root must open at tick 30"
    );

    // Negative control: active scene at tick 30 refuses camp open cleanly.
    let mod_scenes = compile_scenes(&["scene 0x7F01\nwait 10\nend\n"]);
    let (assets, mut session, mut presenter) = sandbox_host(&plain_field, Some(&mod_scenes));
    let mut stepper = HarnessStepper::new(
        selectors_from(&[("PSIV_DEBUG_CAMP", "1")], &[]),
        ShotSchedule::Unset,
    );
    for _ in 1..=28 {
        let _ = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    }
    assert!(session.debug_start_event(0x7F01));
    let _ = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    let out30 = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert!(!out30.hooks.errors.is_empty());
    assert!(session.camp_view().is_none());

    // Telepipe lead-in runs inside tick 30 without incrementing presenter.tick()
    // beyond 30 (even when sandbox lacks TELEPIPE and exhausts its 6-press lead-in).
    let (assets, mut session, mut presenter) = sandbox_host(&plain_field, None);
    let mut telepipe_stepper = HarnessStepper::new(
        selectors_from(&[("PSIV_DEBUG_CAMP", "telepipe-close")], &[]),
        ShotSchedule::Unset,
    );
    for _ in 1..30 {
        let _ = telepipe_stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    }
    let main_before = session.main_frame_count();
    let out30 = telepipe_stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(out30.tick, 30);
    assert_eq!(
        presenter.tick(),
        30,
        "telepipe lead-in presses must never bump presenter.tick()"
    );
    assert!(
        session.main_frame_count() > main_before + 1,
        "telepipe navigation must run inside presentation tick 30"
    );
    assert!(
        presenter.is_synced_with(&session),
        "{:?}",
        out30.effects.errors
    );
    assert!(
        out30.effects.errors.is_empty(),
        "{:?}",
        out30.effects.errors
    );
    assert!(
        out30
            .hooks
            .errors
            .iter()
            .any(|msg| msg.contains("TELEPIPE town list never opened")),
        "missing TELEPIPE item must report explicit refusal"
    );
}

#[test]
fn retail_pace_holds_dismissable_page_then_injects_speak_only_when_both_flags_are_one() {
    let mod_scenes = compile_scenes(&[
        "scene 0x7F10\nset_dialogue_tree tree:1\ndialogue 0\nset_flag event:0x06\nend\n",
    ]);

    // 1. Both AutocloseScene=1 and RetailPace=1: holds dismissable page for
    //    RETAIL_DISMISS_HOLD_FRAMES ticks, then injects Button::Speak.
    let pace_sel = selectors_from(
        &[
            ("PSIV_DEBUG_EVENT", "0x7F10"),
            ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
            ("PSIV_DEBUG_RETAIL_PACE", "1"),
        ],
        &[],
    );
    let (assets, mut session, mut presenter) = sandbox_host(&pace_sel, Some(&mod_scenes));
    let mut stepper = HarnessStepper::new(pace_sel, ShotSchedule::Unset);
    let mut dismissable_neutral_streak = 0u16;
    let mut saw_synthetic_speak = false;
    for _ in 1..=350 {
        let dismissable_before = session
            .runtime()
            .dialogue_view()
            .is_some_and(|view| view.dismissable);
        let out = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        if out.pad == Some(Pad::NEUTRAL.with(Button::Speak)) {
            assert!(
                dismissable_before,
                "synthetic Speak must only fire on a dismissable page"
            );
            assert_eq!(
                dismissable_neutral_streak, RETAIL_DISMISS_HOLD_FRAMES,
                "synthetic Speak must wait exactly RETAIL_DISMISS_HOLD_FRAMES"
            );
            saw_synthetic_speak = true;
        } else if dismissable_before {
            dismissable_neutral_streak += 1;
        } else {
            dismissable_neutral_streak = 0;
        }
        if session.runtime().game().is_set(Flag::event(0x06)) {
            break;
        }
    }
    assert!(
        saw_synthetic_speak,
        "retail pace must inject synthetic Speak"
    );
    assert!(
        session.runtime().game().is_set(Flag::event(0x06)),
        "scene must complete after retail-paced dismissal"
    );

    // 2. AutocloseScene=1 WITHOUT RetailPace=1: runtime autoclose completes scene
    //    and stepper never injects synthetic Speak.
    let autoclose_only = selectors_from(
        &[
            ("PSIV_DEBUG_EVENT", "0x7F10"),
            ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
        ],
        &[],
    );
    let (assets, mut session, mut presenter) = sandbox_host(&autoclose_only, Some(&mod_scenes));
    let mut stepper = HarnessStepper::new(autoclose_only, ShotSchedule::Unset);
    for _ in 1..=80 {
        let out = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert_eq!(
            out.pad,
            Some(Pad::NEUTRAL),
            "autoclose without retail pace must never inject Speak"
        );
        if session.runtime().game().is_set(Flag::event(0x06)) {
            break;
        }
    }
    assert!(session.runtime().game().is_set(Flag::event(0x06)));

    // 3. RetailPace=1 WITHOUT AutocloseScene=1: neither autoclose nor synthetic Speak fires.
    let pace_only = selectors_from(
        &[
            ("PSIV_DEBUG_EVENT", "0x7F10"),
            ("PSIV_DEBUG_RETAIL_PACE", "1"),
        ],
        &[],
    );
    let (assets, mut session, mut presenter) = sandbox_host(&pace_only, Some(&mod_scenes));
    let mut stepper = HarnessStepper::new(pace_only, ShotSchedule::Unset);
    for _ in 1..=250 {
        let out = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert_eq!(out.pad, Some(Pad::NEUTRAL));
    }
    assert!(
        !session.runtime().game().is_set(Flag::event(0x06)),
        "RetailPace=1 alone must not auto-dismiss dialogue"
    );
}

#[test]
fn battle_driver_fixture_never_calls_session_frame_while_session_battle_steps_normally() {
    // 1. Static BattleDriver::Fixture: advances overlay clocks via advance_battle_fixture,
    //    never invokes Session::frame, keeps presenter synced for pre-tick captures.
    let shot_sel = selectors_from(
        &[
            ("PSIV_DEBUG_SHOT", "/virtual/battle-fixture.png"),
            ("PSIV_DEBUG_SHOT_FRAME", "4"),
        ],
        &[],
    );
    let (assets, mut session, mut presenter) = sandbox_host(&shot_sel, None);
    assert_overlays_suppressed(&presenter, &session, "field startup before battle fixture");
    // Positive field control: before battle starts, FieldPoisonFlash exposes the
    // field overlay; installing the static battle fixture on the same tick suppresses it.
    trigger_poison_flash(&mut presenter, &session);
    assert_display_overlays(
        &presenter,
        &session,
        true,
        None,
        "field with poison flash before static battle fixture",
    );

    let (setup, view) = command_idle_battle_fixture(&session);
    let _ = presenter
        .begin_battle_fixture(&assets, Some(&session), &setup, view)
        .expect("static fixture installs");
    assert!(presenter.battle_active() && presenter.display().poison_flash());
    assert_overlays_suppressed(
        &presenter,
        &session,
        "static battle fixture startup with active poison flash",
    );

    let mut stepper = HarnessStepper::new(shot_sel, ShotSchedule::Unset);
    let frame_count_before = session.main_frame_count();
    let mut before_calls = 0usize;
    let mut after_calls = 0usize;
    for tick in 1..=3 {
        let out = stepper.step_with(
            &mut session,
            &mut presenter,
            &assets,
            Pad::NEUTRAL,
            |_, _| before_calls += 1,
            |_, _| after_calls += 1,
        );
        assert_eq!(out.tick, tick);
        assert_eq!(out.driver, StepDriver::Battle(BattleDriver::Fixture));
        assert_eq!(out.pad, None);
        assert!(!out.driver.is_gameplay_frame());
        assert_overlays_suppressed(&presenter, &session, "static battle fixture tick");
        assert!(presenter.is_synced_with(&session));
    }
    assert_eq!(
        session.main_frame_count(),
        frame_count_before,
        "BattleDriver::Fixture must never call Session::frame"
    );
    assert_eq!((before_calls, after_calls), (0, 0));

    let cap4 = stepper
        .take_pending_capture(&session, &presenter)
        .expect("fixture capture at tick 4 visible before begin_tick(4)");
    assert_eq!(cap4.tick, 4);
    assert_eq!(cap4.shot_paths, vec!["/virtual/battle-fixture.png"]);
    trigger_poison_flash(&mut presenter, &session);
    assert_overlays_suppressed(
        &presenter,
        &session,
        "static battle fixture with active poison flash",
    );

    // 2. Tick-30 random debug battle selector (formation 0x0000 on sandbox):
    //    emits battle theme audio, transitions into BattleDriver::Session, and
    //    steps Session::frame normally.
    let battle_sel = selectors_from(&[("PSIV_DEBUG_BATTLE", "0x0000")], &[]);
    let (assets, mut session, mut presenter) = sandbox_host(&battle_sel, None);
    assert_overlays_suppressed(&presenter, &session, "field startup before debug battle");
    let mut stepper = HarnessStepper::new(battle_sel, ShotSchedule::Unset);
    for _ in 1..30 {
        let out = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert_eq!(out.driver, StepDriver::Battle(BattleDriver::Field));
    }
    // Positive field control right before tick 30 enters BattleDriver::Session.
    trigger_poison_flash(&mut presenter, &session);
    assert_display_overlays(
        &presenter,
        &session,
        true,
        None,
        "field tick 29 with poison flash before debug battle",
    );
    let out30 = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(out30.tick, 30);
    assert!(!out30.hooks.audio.is_empty(), "battle theme must dispatch");
    assert_eq!(out30.driver, StepDriver::Battle(BattleDriver::Session));
    assert!(out30.driver.is_gameplay_frame());
    assert_eq!(out30.pad, Some(Pad::NEUTRAL));
    assert!(presenter.battle_active());
    assert_overlays_suppressed(&presenter, &session, "active session battle tick 30");
    // Suppression control: an active poison flash on the presenter stays hidden
    // during BattleDriver::Session and clears cleanly on the next stepped tick.
    trigger_poison_flash(&mut presenter, &session);
    assert_overlays_suppressed(
        &presenter,
        &session,
        "active session battle with active poison flash",
    );
    let out31 = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(out31.tick, 31);
    assert_eq!(out31.driver, StepDriver::Battle(BattleDriver::Session));
    assert!(!presenter.display().poison_flash());
    assert_overlays_suppressed(&presenter, &session, "active session battle tick 31");
}

#[test]
fn failure_to_present_a_debug_battle_recovers_before_the_driver_advances() {
    let selectors = selectors_from(&[("PSIV_DEBUG_BATTLE", "0")], &[]);
    let (assets, mut session, mut presenter) = sandbox_host(&selectors, None);
    presenter.set_stage(psiv_frame::battle::stage::Stage::default());
    let mut stepper = HarnessStepper::new(selectors, ShotSchedule::Unset);
    for _ in 1..30 {
        let _ = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    }
    let out = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(out.tick, 30);
    assert!(out.hooks.effects.iter().any(|e| e.battle.abort_battle));
    assert!(
        !session.battle_active(),
        "failed start must be aborted before Session::frame"
    );
    assert!(!presenter.battle_active());
    assert_eq!(out.driver, StepDriver::Battle(BattleDriver::Field));
    assert!(presenter.validate_capture(&session).is_ok());
}

#[test]
fn rejecting_another_session_leaves_both_clocks_and_the_one_shot_hook_untouched() {
    let selectors = selectors_from(&[("PSIV_DEBUG_BATTLE", "0")], &[]);
    let (assets, mut session, mut presenter) = sandbox_host(&selectors, None);
    let (_, mut other, _) = sandbox_host(&selectors, None);
    let mut stepper = HarnessStepper::new(selectors, ShotSchedule::Unset);
    for _ in 1..30 {
        let _ = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    }
    let before = other.state_stamp();
    let mut callbacks = 0;
    let out = stepper.step_with(
        &mut other,
        &mut presenter,
        &assets,
        Pad::NEUTRAL,
        |_, _| callbacks += 1,
        |_, _| panic!("unobserved frame emitted"),
    );
    assert_eq!(other.state_stamp(), before);
    assert_eq!(out.driver, StepDriver::Rejected);
    assert_eq!(presenter.tick(), 29);
    assert_eq!(callbacks, 0);
    assert!(!out.effects.errors.is_empty());
    assert!(out.hooks.audio.is_empty());
    assert!(out.pad.is_none());
    let out = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(out.tick, 30);
    assert!(!out.hooks.audio.is_empty());
    assert!(session.battle_active() && presenter.battle_active());
    assert!(presenter.is_synced_with(&session));
}

#[test]
fn an_ordinary_encounter_failure_is_recovered_by_the_shared_step() {
    let selectors = selectors_from(&[("PSIV_DEBUG_SHOT", "/virtual/field.png")], &[]);
    let (assets, mut session, mut presenter) = sandbox_host(&selectors, None);
    presenter.set_stage(psiv_frame::battle::stage::Stage::default());
    let mut stepper = HarnessStepper::new(selectors, ShotSchedule::Unset);
    let entry = session.debug_encounter_entry(0);
    let _ = presenter.observe_events(&session, &[entry]);
    for _ in 0..240 {
        let out = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        if out.effects.battle.abort_battle {
            assert!(out.effects.battle.error.is_some());
            assert!(!session.battle_active());
            assert!(out.effects.field_sampled && presenter.animated_field(&session).is_some());
            assert!(presenter.validate_capture(&session).is_ok());
            return;
        }
    }
    panic!("expected an encounter on a stage with no resources");
}

#[test]
fn command_window_fixture_failure_cannot_leave_an_invisible_battle_running() {
    let selectors = selectors_from(
        &[
            ("PSIV_DEBUG_BATTLE_WINDOW", "top"),
            ("PSIV_DEBUG_BATTLE_FORMATION", "0"),
        ],
        &[],
    );
    // The command fixture seats three characters. Fill the missing slots
    // with the sandbox leader's synthetic stats before opening the window.
    let pack = psiv_testkit::sandbox_pack();
    let (_, seed, _) = sandbox_host(&selectors, None);
    let sram = seed.snapshot_sram_bytes().unwrap();
    let mut save = psiv_core::RetailSlot::from_bytes(&sram, 0)
        .unwrap()
        .decode()
        .unwrap();
    for index in 1..=2 {
        save.snapshot.characters[index] = save.snapshot.characters[0].clone();
    }
    let session = Session::start(GameData::load(&pack).unwrap())
        .from_save(save)
        .unwrap();
    let (assets, mut session, mut presenter) = crate::with_stage(&pack, session);
    presenter.set_stage(psiv_frame::battle::stage::Stage::default());
    let mut stepper = HarnessStepper::new(selectors, ShotSchedule::Unset);
    for _ in 1..30 {
        let _ = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    }
    let mut active_when_reading_input = None;
    let out = stepper.step_with(
        &mut session,
        &mut presenter,
        &assets,
        Pad::NEUTRAL,
        |session, _| active_when_reading_input = Some(session.battle_active()),
        |_, _| {},
    );
    assert!(
        matches!(
            out.hooks.battle_fixture,
            Some(psiv_frame::harness::BattleFixtureOutcome::Failed { .. })
        ),
        "{:?}",
        out.hooks
    );
    assert_eq!(active_when_reading_input, Some(false));
    assert!(!session.battle_active() && !presenter.battle_active());
    assert_eq!(out.driver, StepDriver::Battle(BattleDriver::Field));
    assert!(presenter.validate_capture(&session).is_ok());
}

#[test]
fn opening_input_probe_requires_ordinary_up_at_3344_to_3352_and_tick_3360_state_sees_it() {
    let base_env = [
        ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
        ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
        ("PSIV_DEBUG_TITLE_SHOT", "1"),
    ];
    let mut probe_env = base_env.to_vec();
    probe_env.push(("PSIV_DEBUG_OPENING_INPUT", "up"));
    let probe_selectors = selectors_from(&probe_env, &[]);
    assert_eq!(
        probe_selectors.opening_input_probe(),
        Ok(Some(psiv_frame::harness::OpeningInputProbe::Up))
    );
    // A disconnected host must not be rescued by a second Up injection
    // inside the harness. A missing input is visible in both pad and hooks.
    let (assets, mut session, mut presenter) = sandbox_host(&probe_selectors, None);
    let mut disconnected = HarnessStepper::new(probe_selectors.clone(), ShotSchedule::Unset);
    for _ in 1..3344 {
        let _ = disconnected.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    }
    let missing = disconnected.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
    assert_eq!(missing.tick, 3344);
    assert_eq!(missing.pad, Some(Pad::NEUTRAL));
    assert_eq!(
        missing.hooks.errors,
        vec!["host missed opening input at tick 3344".to_owned()]
    );

    let (assets, mut session, mut presenter) = sandbox_host(&probe_selectors, None);
    let probe = probe_selectors.opening_input_probe().unwrap().unwrap();
    let mut stepper = HarnessStepper::new(probe_selectors, ShotSchedule::Unset);
    let mut host_pad = Pad::NEUTRAL;
    for tick in 1..=3359 {
        if let Some((button, down)) = probe.edge_at(tick) {
            host_pad = if down {
                host_pad.with(button)
            } else {
                host_pad.without(button)
            };
        }
        let out = stepper.step(&mut session, &mut presenter, &assets, host_pad);
        assert!(out.hooks.errors.is_empty(), "{:?}", out.hooks.errors);
        assert_eq!(out.tick, tick);
        let expected = if (3344..3352).contains(&tick) {
            Pad::new(Button::Up)
        } else {
            Pad::NEUTRAL
        };
        assert_eq!(out.pad, Some(expected), "resolved pad at shell tick {tick}");
    }
    let report =
        format_debug_state(&session, &presenter, 3360).expect("field state before tick 3360");
    let state: serde_json::Value = serde_json::from_str(&report).expect("state JSON");
    assert_eq!(state["tick"], serde_json::json!(3360));
    assert_eq!(state["map"], serde_json::json!(16));
    assert_eq!(state["cell"], serde_json::json!([10, 6]));
    assert_eq!(state["scene_active"], serde_json::json!(false));

    // Negative control: the same startup without the opt-in probe stays
    // neutral through the probe window and tick 3360, so the cell does not move.
    let control_selectors = selectors_from(&base_env, &[]);
    assert_eq!(control_selectors.opening_input_probe(), Ok(None));
    let (assets, mut session, mut presenter) = sandbox_host(&control_selectors, None);
    let mut stepper = HarnessStepper::new(control_selectors, ShotSchedule::Unset);
    for tick in 1..=3359 {
        let out = stepper.step(&mut session, &mut presenter, &assets, Pad::NEUTRAL);
        assert_eq!(out.tick, tick);
        assert_eq!(out.pad, Some(Pad::NEUTRAL), "control pad at tick {tick}");
    }
    let report = format_debug_state(&session, &presenter, 3360)
        .expect("control field state before tick 3360");
    let state: serde_json::Value = serde_json::from_str(&report).expect("state JSON");
    assert_eq!(state["cell"], serde_json::json!([10, 7]));
}

#[test]
fn opening_input_probe_reports_up_left_held_at_release_tick_3352() {
    let selectors = selectors_from(
        &[
            ("PSIV_DEBUG_TITLE_AUTOSTART", "1"),
            ("PSIV_DEBUG_AUTOCLOSE_SCENE", "1"),
            ("PSIV_DEBUG_TITLE_SHOT", "1"),
            ("PSIV_DEBUG_OPENING_INPUT", "up"),
        ],
        &[],
    );
    let probe = selectors
        .opening_input_probe()
        .expect("valid opening selectors")
        .expect("probe enabled");
    let (assets, mut session, mut presenter) = sandbox_host(&selectors, None);
    let mut stepper = HarnessStepper::new(selectors, ShotSchedule::Unset);
    let mut host_pad = Pad::NEUTRAL;
    for tick in 1..3352 {
        if let Some((button, down)) = probe.edge_at(tick) {
            host_pad = if down {
                host_pad.with(button)
            } else {
                host_pad.without(button)
            };
        }
        let out = stepper.step(&mut session, &mut presenter, &assets, host_pad);
        assert_eq!(out.tick, tick);
        assert!(
            out.hooks.errors.is_empty(),
            "tick {tick}: {:?}",
            out.hooks.errors
        );
    }
    // The release at 3352 must be honored: keeping Up held is stuck input.
    assert_eq!(host_pad, Pad::new(Button::Up));
    let stuck = stepper.step(&mut session, &mut presenter, &assets, host_pad);
    assert_eq!(stuck.tick, 3352);
    assert_eq!(
        stuck.hooks.errors,
        vec!["host left opening input stuck at tick 3352".to_owned()]
    );
}
