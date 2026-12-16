//! The player's answer, including NO, controls Chaz's house recovery.
use crate::test_pack::RuntimeFixture;
use crate::{Runtime, RuntimeEvent};
use psiv_core::{CharId, Input};
use std::path::Path;

fn fixture() -> Option<Runtime> {
    crate::test_pack::path("manifest.json")?;
    Some(
        RuntimeFixture::new(0x5E)
            .party([Some(CharId(1)), Some(CharId(0)), None, None, None])
            .pos_px(368, 544)
            .build_with(|game| {
                for who in [CharId(0), CharId(1)] {
                    let stats = game.roster_mut().get_mut(who).unwrap();
                    stats.curr_hp = 1;
                    stats.curr_tp = 1;
                    stats.curr_skill_uses = [0; 8];
                }
                for vehicle in game.vehicles_mut() {
                    vehicle.current_hp = 3;
                    vehicle.current_skill_uses = [0; 8];
                }
            }),
    )
}

fn write_house_schedule(dir: &Path) -> std::io::Result<()> {
    super::dialogue_schedule::write(
        dir,
        [
            (400, "prompt".into()),
            (480, "selected".into()),
            (620, "answer".into()),
            (1200, "settled".into()),
        ],
    )
}

#[test]
fn house_schedule_keeps_the_three_driver_draws_and_follows_the_recovery() {
    let scratch = psiv_testkit::scratch_dir("house schedule");
    let dir = scratch.path().canonicalize().unwrap();
    write_house_schedule(&dir).unwrap();
    let path = dir.join("schedule.json");
    let bytes = std::fs::read(&path).unwrap();
    let entries: Vec<psiv_data::capture::ShotScheduleEntry> =
        serde_json::from_slice(&bytes).unwrap();
    assert_eq!(entries.len(), 4);
    for (entry, (tick, label)) in entries.iter().zip([
        (400, "prompt"),
        (480, "selected"),
        (620, "answer"),
        (1200, "settled"),
    ]) {
        assert_eq!(entry.tick, tick);
        assert_eq!(Path::new(&entry.shot), dir.join(format!("{label}.png")));
        assert_eq!(
            Path::new(entry.state.as_deref().unwrap()),
            dir.join(format!("{label}.json"))
        );
    }
    assert_eq!(
        write_house_schedule(&dir).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

fn run_house(yes: bool, delayed: bool) {
    let Some(mut rt) = fixture() else {
        return;
    };
    if yes
        && !delayed
        && let Some(dir) = std::env::var_os("PSIV_CHOICE_SMOKE_SAVE_DIR")
    {
        if let Some(shots) = std::env::var_os("PSIV_CHOICE_SHOTS") {
            write_house_schedule(Path::new(&shots)).unwrap();
        }
        rt.save_slot(Path::new(&dir), 0).unwrap();
    }
    let before = rt.game().snapshot();
    assert!(rt.start_event(0x3B));
    let mut prompted = false;
    let mut waited = false;
    for _ in 0..5000 {
        for event in rt.tick(Input::Neutral) {
            match event {
                RuntimeEvent::SceneDialogue { entry: 49 } => {
                    prompted = true;
                    if !delayed {
                        rt.dialogue_choice(yes);
                    }
                    rt.dialogue_closed();
                }
                RuntimeEvent::SceneChoiceRequested => {
                    assert!(delayed, "the dialogue's answer should already be available");
                    for _ in 0..60 {
                        assert!(
                            rt.tick(Input::Neutral)
                                .iter()
                                .all(|e| !matches!(e, RuntimeEvent::SceneEnded))
                        );
                        assert_eq!(
                            rt.game().snapshot(),
                            before,
                            "waiting cannot heal or advance"
                        );
                    }
                    waited = true;
                    rt.dialogue_choice(yes);
                    // Godot closes the standalone choice window on this tick.
                    rt.dialogue_closed();
                }
                RuntimeEvent::SceneFaulted { .. } => panic!("{event:?}"),
                _ => {}
            }
        }
        if !rt.scene_active() {
            break;
        }
    }
    assert!(prompted);
    assert_eq!(waited, delayed);
    assert!(!rt.scene_active());
    assert_eq!(
        rt.game().roster().get(CharId(2)),
        before.characters[2].as_ref(),
        "off-party characters are untouched"
    );
    for vehicle in rt.game().vehicles() {
        assert_eq!(
            vehicle.current_hp, 3,
            "retail recovery does not write saved vehicle HP"
        );
        assert_eq!(
            vehicle.current_skill_uses,
            if yes { vehicle.max_skill_uses } else { [0; 8] }
        );
    }
    for who in [CharId(0), CharId(1)] {
        let stats = rt.game().roster().get(who).unwrap();
        assert_eq!(stats.curr_hp, if yes { stats.max_hp } else { 1 });
        assert_eq!(stats.curr_tp, if yes { stats.max_tp } else { 1 });
        assert_eq!(
            stats.curr_skill_uses,
            if yes { stats.max_skill_uses } else { [0; 8] }
        );
    }
    if !yes {
        let mut expected = before;
        // Both answers latch the house trigger until the party leaves.
        expected.temp_flags[3] |= 0x80;
        assert_eq!(rt.game().snapshot(), expected);
    }
}

#[test]
fn house_yes_recovers_the_party() {
    run_house(true, false);
}
#[test]
fn house_no_leaves_resources_untouched() {
    run_house(false, false);
}
#[test]
fn unanswered_scene_waits_and_later_no_survives_window_close() {
    run_house(false, true);
}

#[test]
fn paid_inn_recovers_the_same_character_and_vehicle_use_banks() {
    let Some(mut rt) = fixture() else {
        return;
    };
    let before = rt.game().snapshot();
    assert_eq!(
        rt.inn_begin(5),
        crate::InnOpening::Resting {
            cost: 10,
            party_slots: 2
        }
    );
    // The bill is charged after the rest, as the Aiedo counter's transaction
    // does (`ps4.asm:136414`).
    assert_eq!(rt.inn_charge(10), before.money - 10);
    for who in [CharId(0), CharId(1)] {
        let stats = rt.game().roster().get(who).unwrap();
        assert_eq!(stats.curr_hp, stats.max_hp);
        assert_eq!(stats.curr_tp, stats.max_tp);
        assert_eq!(stats.curr_skill_uses, stats.max_skill_uses);
    }
    for vehicle in rt.game().vehicles() {
        assert_eq!(vehicle.current_skill_uses, vehicle.max_skill_uses);
        assert_eq!(vehicle.current_hp, 3);
    }
}
