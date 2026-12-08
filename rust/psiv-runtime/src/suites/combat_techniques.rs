//! Real JSON -> native commands -> victory -> field -> save/continue.
use crate::Runtime;
use crate::test_pack::{RuntimeFixture, fighter_id as id};
use psiv_core::battle::{BattleEvent, Command, Outcome, RoundOrders};
use psiv_core::{CharId, StepFrames};
use std::path::Path;

#[test]
fn early_party_techniques_survive_victory_and_save_continue() {
    if crate::test_pack::path("manifest.json").is_none() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let mut runtime = RuntimeFixture::new(0x17)
        .party([
            Some(CharId(0)),
            Some(CharId(1)),
            Some(CharId(2)),
            None,
            None,
        ])
        .build_with(|game| {
            game.roster_mut().get_mut(CharId(0)).unwrap().curr_hp = 20;
        });
    // Optional reproducible Godot fixture. Isolated directory only; the test
    // never touches the player's normal save location.
    if let Some(directory) = std::env::var_os("PSIV_COMBAT_SMOKE_SAVE_DIR") {
        runtime.save_slot(Path::new(&directory), 0).unwrap();
    }
    for tech in runtime
        .battle_party()
        .iter()
        .flat_map(|p| p.stats.techniques)
        .filter(|t| *t != 0)
    {
        assert!(
            runtime
                .battle_techniques()
                .find(|t| t.id == tech)
                .unwrap()
                .supported(),
            "starting technique {tech}"
        );
    }
    runtime.set_rng_seed(0x1234_5678);
    runtime.start_battle(0x8A, runtime.battle_party()).unwrap();
    let timeline = runtime
        .battle_round_timeline(&RoundOrders::Commands(vec![
            Command::Technique {
                technique: 24,
                target: Some(id(1)),
            },
            Command::Technique {
                technique: 1,
                target: Some(id(6)),
            },
            Command::Technique {
                technique: 20,
                target: None,
            },
        ]))
        .unwrap();
    for (actor, technique, tp) in [(1, 24, 7), (2, 1, 37), (3, 20, 20)] {
        assert!(timeline.events.iter().any(|event| matches!(event, BattleEvent::TechniqueUsed { actor: a, technique: t, remaining_tp, .. } if *a == id(actor) && *t == technique && *remaining_tp == tp)), "{timeline:?}");
    }
    assert!(timeline.events.iter().any(|e| matches!(e, BattleEvent::Healed { target, amount, .. } if *target == id(1) && *amount > 0)));
    assert!(
        !timeline
            .events
            .iter()
            .any(|e| matches!(e, BattleEvent::TechniqueRejected { .. }))
    );
    // Technique events must never borrow physical weapon sounds/animations.
    for sound in &timeline.sounds {
        assert!(!matches!(
            timeline.events[sound.event_index],
            BattleEvent::TechniqueUsed { .. }
        ));
    }
    let mut all_events = timeline.events;
    for _ in 0..20 {
        if all_events
            .iter()
            .any(|e| matches!(e, BattleEvent::Ended { .. }))
        {
            break;
        }
        all_events.extend(runtime.battle_round(&RoundOrders::attack_all()).unwrap());
    }
    assert!(
        all_events.contains(&BattleEvent::Ended {
            outcome: Outcome::Victory
        }),
        "{all_events:?}"
    );
    let reward = all_events
        .iter()
        .find_map(|e| match e {
            BattleEvent::Rewarded {
                experience_each, ..
            } => Some(*experience_each),
            _ => None,
        })
        .unwrap();
    runtime.finish_battle_for_outcome(Outcome::Victory, reward);
    assert!(!runtime.battle_active());
    for (character, tp) in [(0, 7), (1, 37), (2, 20)] {
        assert_eq!(
            runtime
                .game()
                .roster()
                .get(CharId(character))
                .unwrap()
                .curr_tp,
            tp
        );
    }
    let snapshot = runtime.game().snapshot();
    let directory = psiv_testkit::scratch_dir("technique-save");
    runtime.save_slot(&directory, 0).unwrap();
    let mut loaded = Runtime::load_slot(
        crate::test_pack::game_data(),
        &directory,
        0,
        StepFrames::default(),
    )
    .unwrap();
    loaded
        .enable_battles(crate::test_pack::battle_files())
        .unwrap();
    assert_eq!(loaded.game().snapshot(), snapshot);
}
