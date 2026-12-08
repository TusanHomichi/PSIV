//! The retail scene arc's scene-owned battles.
//!
//! A scene hands the fight to the battle engine and takes it back: the first
//! Zio encounter runs its five scripted stages and exits from its own Black
//! Wave object, and an ordinary story battle dispatches through the existing
//! battle-requested path. The scenes that own them are covered per scene in
//! `next_arc_scenes.rs`, and the whole chain in `next_arc.rs`.

use super::scene_harness::{relocate_with_edit_and_battles, runtime_with_battles_at};
use crate::{Runtime, RuntimeEvent};
use psiv_core::battle::{BattleEvent, Outcome, RoundOrders};
use psiv_core::{CharId, Flag, Input};

fn drive_until_battle(runtime: &mut Runtime, event: u16) -> Vec<RuntimeEvent> {
    super::scene_harness::drive_until_battle(runtime, event, false)
}

fn resolve_scene_battle(runtime: &mut Runtime) -> Outcome {
    super::scene_harness::resolve_scene_battle(runtime, false)
}

#[test]
fn first_zio_runs_five_stages_and_returns_without_killing_or_rewarding_party() {
    use psiv_core::battle::{Command, FirstZioAction, Side};
    if crate::test_pack::path("battle").is_none() {
        return;
    }
    let mut runtime = runtime_with_battles_at(0xAC);
    runtime = relocate_with_edit_and_battles(&runtime, 0xAC, |game| {
        game.set_party([
            Some(CharId(0)),
            Some(CharId(4)),
            Some(CharId(1)),
            Some(CharId(2)),
            Some(CharId(5)),
        ]);
        game.set_money(1234);
    });
    let start = drive_until_battle(&mut runtime, 0x8008);
    assert!(
        start
            .iter()
            .any(|e| matches!(e, RuntimeEvent::SceneBattleStarted { index: 4, .. }))
    );
    assert_eq!(
        runtime
            .battle_roster()
            .unwrap()
            .side(Side::Enemy)
            .next()
            .unwrap()
            .stats
            .enemy_id,
        152
    );
    let before = runtime
        .battle_roster()
        .unwrap()
        .side(Side::Party)
        .map(|f| (f.id, f.stats.curr_hp, f.stats.curr_tp, f.stats.status))
        .collect::<Vec<_>>();
    for (round, action) in [
        FirstZioAction::MagicBarrier,
        FirstZioAction::Invocation,
        FirstZioAction::Pause,
        FirstZioAction::Nightmare,
        FirstZioAction::BlackWave,
    ]
    .into_iter()
    .enumerate()
    {
        let events = runtime
            .battle_round(&RoundOrders::Commands(vec![Command::Defend; 5]))
            .unwrap();
        let stage = events
            .iter()
            .filter_map(|e| match e {
                BattleEvent::FirstZioAction { action, target, .. } => Some((*action, *target)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            stage,
            vec![(action, if round == 4 { Some(before[2].0) } else { None })]
        );
        assert!(!events.iter().any(|e| matches!(
            e,
            BattleEvent::UnsupportedAbility { .. }
                | BattleEvent::Resolved { .. }
                | BattleEvent::Died { .. }
                | BattleEvent::Rewarded { .. }
        )));
        let after = runtime
            .battle_roster()
            .unwrap()
            .side(Side::Party)
            .map(|f| (f.id, f.stats.curr_hp, f.stats.curr_tp, f.stats.status))
            .collect::<Vec<_>>();
        assert_eq!(after, before);
        if round == 4 {
            assert!(matches!(
                events.last(),
                Some(BattleEvent::Ended {
                    outcome: Outcome::ScriptedExit
                })
            ));
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, BattleEvent::RoundEnded { .. }))
            );
        } else {
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, BattleEvent::Ended { .. }))
            );
        }
    }
    assert!(
        runtime
            .battle_round(&RoundOrders::attack_all())
            .unwrap()
            .is_empty()
    );
    assert!(
        runtime
            .finish_battle_for_outcome(Outcome::ScriptedExit, 0)
            .is_empty()
    );
    assert!(!runtime.game_over());
    assert_eq!(runtime.game().money(), 1234);
    for _ in 0..100 {
        runtime.tick(Input::Neutral);
        if !runtime.scene_active() {
            break;
        }
    }
    assert!(!runtime.scene_active());
    assert!(runtime.game().is_set(Flag::event(0x42)));
}

#[test]
fn servant_battle_uses_the_existing_battle_requested_path() {
    if crate::test_pack::path("battle").is_none() {
        eprintln!("pack battle section not present; skipping");
        return;
    }
    let mut runtime = runtime_with_battles_at(0x24);
    let _ = drive_until_battle(&mut runtime, 0x008A);
    assert!(runtime.battle_active());
    let _ = resolve_scene_battle(&mut runtime);
    assert!(runtime.game().is_set(Flag::event(0xB2)));
}
