//! Shared scene-driving, relocation, and scripted-battle helpers for `suites/`.

use crate::test_pack::{battle_files, game_data};
use crate::{Runtime, RuntimeEvent};
use psiv_core::battle::{BattleEvent, Outcome, RoundOrders};
use psiv_core::{
    Cell, CharId, DestinationMask, Direction, Input, PARTY_SLOTS, RetailLocation, RetailSave,
    SceneOp, StepFrames, WORLD_KURAN, WORLD_ZELAN,
};

pub(super) fn runtime_at(map: u16) -> Runtime {
    Runtime::new(
        game_data(),
        map,
        Cell::new(1, 1),
        Direction::Down,
        StepFrames::default(),
    )
    .expect("runtime starts")
}

pub(super) fn runtime_with_battles_at(map: u16) -> Runtime {
    let mut runtime = runtime_at(map);
    runtime
        .enable_battles(battle_files())
        .expect("battles enable");
    runtime
}

pub(super) fn runtime_with_party(map: u16, party: [Option<CharId>; PARTY_SLOTS]) -> Runtime {
    let mut game = psiv_core::GameState::new();
    game.set_party(party);
    Runtime::from_save(
        game_data(),
        RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0,
                map_index: map,
                char_x: 16,
                char_y: 16,
            },
        },
        StepFrames::default(),
    )
    .expect("runtime with seeded party starts")
}

pub(super) fn runtime_with_four_party_at(map: u16) -> Runtime {
    let fourth = if map == 0xD8 { CharId(3) } else { CharId(4) };
    runtime_with_party(
        map,
        [
            Some(CharId(0)),
            Some(CharId(1)),
            Some(CharId(2)),
            Some(fourth),
            None,
        ],
    )
}

pub(super) fn relocate_with_state(runtime: &Runtime, map: u16) -> Runtime {
    Runtime::from_save(
        runtime.data().clone(),
        RetailSave {
            snapshot: runtime.game().snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0,
                map_index: map,
                char_x: 0x1E0,
                char_y: 0x120,
            },
        },
        StepFrames::default(),
    )
    .expect("runtime relocates with persistent state")
}

pub(super) fn relocate_with_edit<F>(runtime: &Runtime, map: u16, edit: F) -> Runtime
where
    F: FnOnce(&mut psiv_core::GameState),
{
    let mut game = psiv_core::GameState::from_snapshot(&runtime.game().snapshot());
    edit(&mut game);
    Runtime::from_save(
        runtime.data().clone(),
        RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0,
                map_index: map,
                char_x: 0x1E0,
                char_y: 0x120,
            },
        },
        StepFrames::default(),
    )
    .expect("runtime relocates with edited persistent state")
}

pub(super) fn relocate_with_battles(runtime: &Runtime, map: u16) -> Runtime {
    let mut relocated = relocate_with_state(runtime, map);
    relocated
        .enable_battles(battle_files())
        .expect("battles enable after relocation");
    relocated
}

pub(super) fn relocate_with_edit_and_battles<F>(runtime: &Runtime, map: u16, edit: F) -> Runtime
where
    F: FnOnce(&mut psiv_core::GameState),
{
    let mut relocated = relocate_with_edit(runtime, map, edit);
    relocated
        .enable_battles(battle_files())
        .expect("battles enable after edited relocation");
    relocated
}

/// The ship's destination menu is the session's window; this harness has no
/// session, so it answers as the player the chain plays does, written the way
/// the session writes a confirm: Zelan (`World_Index` 3), or Kuran (4) in the
/// sabotage scene, whose copy of the menu lists nothing else (`loc_76586`).
pub(super) fn answer_ship_menu(runtime: &mut Runtime, item: &RuntimeEvent) {
    if let RuntimeEvent::ScenePresentation {
        op: SceneOp::DestinationMenu { mask, .. },
        ..
    } = item
    {
        let world = match mask {
            DestinationMask::Fixed(_) => WORLD_KURAN,
            DestinationMask::FlagTable => WORLD_ZELAN,
        };
        runtime.answer_destination(Some(world));
    }
}

pub(super) fn drive_scene(
    runtime: &mut Runtime,
    event: u16,
    answer_ship: bool,
) -> Vec<RuntimeEvent> {
    assert!(runtime.start_event(event), "event {event:#x} starts");
    let mut log = Vec::new();
    let mut start_pressed = false;
    for _ in 0..50_000 {
        let input = if start_pressed {
            start_pressed = false;
            Input::Action
        } else {
            Input::Neutral
        };
        let events = runtime.tick(input);
        for item in &events {
            assert!(
                !matches!(item, RuntimeEvent::SceneFaulted { .. }),
                "event {event:#x} faulted: {item:?}; party={:?}; actors={:?}",
                runtime.game().party_members(),
                runtime.scene_actors()
            );
            if matches!(item, RuntimeEvent::SceneChoiceRequested) {
                runtime.dialogue_choice(true);
            }
            if answer_ship {
                answer_ship_menu(runtime, item);
            }
            if matches!(
                item,
                RuntimeEvent::SceneDialogue { .. } | RuntimeEvent::SceneDialogueResume
            ) {
                runtime.dialogue_closed();
            }
            if matches!(
                item,
                RuntimeEvent::ScenePresentation {
                    op: SceneOp::WaitForStart,
                    ..
                }
            ) {
                // The next frame presses Start; the session's input path turns
                // that edge into the scene's continue input.
                start_pressed = true;
            }
            assert!(
                !matches!(item, RuntimeEvent::SceneBattleStarted { .. }),
                "event {event:#x} unexpectedly owns a battle"
            );
        }
        log.extend(events);
        if !runtime.scene_active() {
            return log;
        }
    }
    panic!(
        "event {event:#x} did not finish; tail: {:?}",
        &log[log.len().saturating_sub(8)..]
    );
}

pub(super) fn drive_until_battle(
    runtime: &mut Runtime,
    event: u16,
    answer_ship: bool,
) -> Vec<RuntimeEvent> {
    assert!(runtime.start_event(event), "event {event:#x} starts");
    let mut log = Vec::new();
    for _ in 0..20_000 {
        let events = runtime.tick(Input::Neutral);
        let battle_started = events
            .iter()
            .any(|item| matches!(item, RuntimeEvent::SceneBattleStarted { .. }));
        for item in &events {
            assert!(
                !matches!(item, RuntimeEvent::SceneFaulted { .. }),
                "event {event:#x} faulted: {item:?}"
            );
            if matches!(item, RuntimeEvent::SceneChoiceRequested) {
                runtime.dialogue_choice(true);
            }
            if answer_ship {
                answer_ship_menu(runtime, item);
            }
            if matches!(
                item,
                RuntimeEvent::SceneDialogue { .. } | RuntimeEvent::SceneDialogueResume
            ) {
                runtime.dialogue_closed();
            }
        }
        log.extend(events);
        if battle_started {
            return log;
        }
    }
    panic!("event {event:#x} never requested its battle");
}

pub(super) fn resolve_scene_battle(runtime: &mut Runtime, tick_between_rounds: bool) -> Outcome {
    resolve_scene_battle_with_limit(runtime, 400, tick_between_rounds)
}

pub(super) fn resolve_scene_battle_with_limit(
    runtime: &mut Runtime,
    max_rounds: usize,
    tick_between_rounds: bool,
) -> Outcome {
    let mut outcome = None;
    let mut last_events = Vec::new();
    for _ in 0..max_rounds {
        if tick_between_rounds {
            // A frame between rounds, as a played battle has: `Rng2` mixes
            // `Main_Frame_Count` into every roll, and a count pinned for the
            // whole battle can pin it in one regime (`psiv_core::battle::Rng2`).
            let _ = runtime.tick(Input::Neutral);
        }
        let events = runtime
            .battle_round(&RoundOrders::attack_all())
            .expect("battle round resolves");
        last_events = events.clone();
        for event in events {
            if let BattleEvent::Ended { outcome: result } = event {
                outcome = Some(result);
            }
        }
        if outcome.is_some() {
            break;
        }
    }
    let outcome = outcome.unwrap_or_else(|| {
        panic!(
            "scene battle ends; active={} party_len={} last={:?}",
            runtime.battle_active(),
            runtime.battle_party().len(),
            last_events
        )
    });
    runtime.finish_battle_for_outcome(outcome, 0);

    for _ in 0..100 {
        let events = runtime.tick(Input::Neutral);
        for item in &events {
            if matches!(item, RuntimeEvent::SceneChoiceRequested) {
                runtime.dialogue_choice(true);
            }
            if matches!(
                item,
                RuntimeEvent::SceneDialogue { .. } | RuntimeEvent::SceneDialogueResume
            ) {
                runtime.dialogue_closed();
            }
        }
        if !runtime.scene_active() {
            return outcome;
        }
    }
    panic!("scene did not consume BattleFinished");
}
