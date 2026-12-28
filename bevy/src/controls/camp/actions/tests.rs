use super::super::Run;
use super::*;
use crate::{
    controls::default_sandbox_pack,
    isolation::IsolatedPaths,
    session_host::{BootConfig, DisplayPath},
};
use psiv_runtime::Pad;
use std::fs;

#[test]
fn a_press_releases_before_cooldown_and_a_capture_does_not_press() {
    let mut run = Run::default();
    let press = || Ok(Action::Press(Button::Speak));
    assert_eq!(
        run.next_action(press).unwrap(),
        Action::Press(Button::Speak)
    );
    for _ in 0..9 {
        assert_eq!(
            run.next_action(|| panic!("decided on release or during cooldown"))
                .unwrap(),
            Action::Wait
        );
    }
    let record = || Ok(Action::Record("learned-01".into(), 20));
    assert_eq!(run.next_action(record).unwrap(), record().unwrap());
    for _ in 0..20 {
        assert_eq!(
            run.next_action(|| panic!("decided on the held message"))
                .unwrap(),
            Action::Wait
        );
    }
    assert_eq!(
        run.next_action(press).unwrap(),
        Action::Press(Button::Speak)
    );
}

#[test]
fn the_command_recording_observes_and_moves_before_releasing() {
    let mut run = Run::default();
    let action = Action::RecordAndPress("round-01".into(), Button::Right);
    assert_eq!(
        run.next_action(|| Ok(action)).unwrap(),
        Action::RecordAndPress("round-01".into(), Button::Right)
    );
    for _ in 0..9 {
        assert_eq!(
            run.next_action(|| panic!("held key outlived its edge"))
                .unwrap(),
            Action::Wait
        );
    }
    assert_eq!(
        run.next_action(|| Ok(Action::Finish)).unwrap(),
        Action::Finish
    );
}

#[test]
fn each_earned_technique_is_recorded_once_before_confirming() {
    let mut script = Script::start(
        Objective::Progression(Vec::new()),
        CampFixture::Progression.destination(),
    );
    let mut view = BattleView::default();
    assert_eq!(script.battle(&view).unwrap(), Action::Wait);
    for (message, label) in [
        ("First learned A!", "learned-01"),
        ("Second learned B!", "learned-02"),
    ] {
        view.message = message.to_owned();
        assert_eq!(
            script.battle(&view).unwrap(),
            Action::Record(label.into(), 20)
        );
        assert_eq!(script.battle(&view).unwrap(), Action::Press(Button::Speak));
    }
    let mut details = json!({});
    script.describe(&mut details);
    assert_eq!(
        details["learned"],
        json!(["First learned A!", "Second learned B!"])
    );
}

#[test]
fn normal_attacks_reach_the_reward_check_and_save_requires_the_second_slot() {
    let pack = default_sandbox_pack();
    let scratch = fs::canonicalize(std::env::temp_dir())
        .unwrap()
        .join(format!(
            "psiv-camp-reward-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
    let paths = IsolatedPaths::create(&pack, &scratch).unwrap();
    let boot = BootConfig {
        pack_dir: paths.pack_dir().to_owned(),
        scratch_dir: scratch.clone(),
        start_at_title: false,
        enable_battles: true,
        mount_battle_stage: true,
        attach_save_store: true,
        seed_slot_0: None,
        display_path: DisplayPath::LivePlanes,
    };
    let mut host = PsivSessionResource::load(&boot, &paths).unwrap();
    host.start_mounted_debug_battle_for_test(0);
    let mut script = Script::new(CampFixture::Progression, host.session().runtime()).unwrap();
    let mut status = Script::new(CampFixture::Status, host.session().runtime()).unwrap();
    let mut run = Run::default();
    let mut party_refusal = false;
    let mut reached_camp = false;
    for _ in 0..2000 {
        if let Some(view) = host.presenter().stage().view()
            && view.ready
            && matches!(view.menu, Some(MenuView::Commands(_)))
        {
            assert!(
                status
                    .battle(view)
                    .unwrap_err()
                    .contains("five battle members")
            );
            party_refusal = true;
        }
        let action = run.next_action(|| script.decide(&host));
        match action {
            Ok(Action::Press(b)) => host.step_with_pad(Pad::new(b)),
            Ok(Action::Wait) => host.step_with_pad(Pad::NEUTRAL),
            Err(error) => {
                assert!(error.contains("missing learned-ability message"), "{error}");
                reached_camp = true;
                break;
            }
            other => panic!("unexpected reward: {other:?}"),
        }
    }
    assert!(reached_camp && party_refusal);
    assert_eq!(fs::read_dir(paths.save_dir()).unwrap().count(), 0);
    // This sandbox has no qualifying reward. Exercise the common SAVE phase
    // directly once the diagnostic has rejected the missing messages.
    script.phase = Phase::Save;
    let mut writes = Vec::new();
    let mut recorded = false;
    let mut finished = false;
    for _ in 0..300 {
        let pad = match run.next_action(|| script.decide(&host)).unwrap() {
            Action::Press(b) => Pad::new(b),
            Action::Wait => Pad::NEUTRAL,
            Action::Record(label, pause) => {
                assert_eq!((label.as_str(), pause), ("saved", 30));
                assert!(!recorded);
                recorded = true;
                Pad::NEUTRAL
            }
            Action::RecordAndPress(_, _) => panic!("a save checkpoint cannot press"),
            Action::Finish => {
                finished = true;
                break;
            }
        };
        host.step_with_pad(pad);
        if let Some(slot) = host.last_camp_save_written() {
            writes.push(slot);
        }
        assert!(host.last_camp_save_error().is_none());
    }
    assert!(finished && recorded);
    assert_eq!(writes, [1]);
    let save = Runtime::slot_path(paths.save_dir(), 1).unwrap();
    let lock = Runtime::slot_lock_path(paths.save_dir(), 1).unwrap();
    assert_eq!(
        fs::read(&save).unwrap(),
        host.session().runtime().slot_bytes(1).unwrap()
    );
    let entries: Vec<_> = fs::read_dir(paths.save_dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert!(entries.contains(&save));
    assert!(entries.iter().all(|p| p == &save || p == &lock));
    drop(host);
    fs::remove_dir_all(scratch).unwrap();
}
