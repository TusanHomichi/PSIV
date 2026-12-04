//! `Event_MeetingHahn` (`$04`): Hahn lines up under the leader before the
//! hiring line. Record: `docs/scenes/06_MeetingHahn.md`; retail
//! `ps4.asm:144630-144640` compares the two `curr_x_pos` words and walks Hahn
//! one cell toward the leader, or not at all when they already match.

mod common;

use common::map;
use psiv_core::{
    ActorRef, Cell, CharId, Direction, DialogueId, GameState, SCENES, SceneEffect, SceneInput,
    SceneRunner, ScriptedActor, StepFrames,
};

/// Ticks the scene until it opens its first dialogue and returns Hahn's cell
/// at that moment.
fn hahn_when_the_hiring_line_opens(leader_x: u16, hahn_x: u16) -> Cell {
    let scene = SCENES
        .iter()
        .find(|scene| scene.name == "Event_MeetingHahn")
        .expect("Event_MeetingHahn is registered");
    let map = map(&["........", "........", "........", "........"]);
    let mut state = GameState::new();
    state.set_party([Some(CharId(1)), Some(CharId(0)), None, None, None]);
    let mut runner = SceneRunner::new(
        scene.ops,
        vec![
            ScriptedActor::new(
                ActorRef::PartyMember(0),
                Cell::new(leader_x, 2),
                Direction::Up,
            ),
            ScriptedActor::new(ActorRef::Npc(0), Cell::new(hahn_x, 1), Direction::Down),
        ],
        StepFrames::default(),
    );
    for _ in 0..64 {
        let effects = runner.tick(&map, &mut state, SceneInput::None);
        assert!(!runner.is_finished(), "the scene ended before its line");
        if effects.contains(&SceneEffect::DialogueOpen(DialogueId(0x11))) {
            return runner.actor(ActorRef::Npc(0)).expect("Hahn").cell;
        }
    }
    panic!("the hiring line never opened");
}

#[test]
fn hahn_ends_on_the_leaders_column_from_either_side_or_already_there() {
    for (leader_x, hahn_x) in [(4, 3), (3, 3), (2, 3)] {
        let hahn = hahn_when_the_hiring_line_opens(leader_x, hahn_x);
        assert_eq!(
            hahn,
            Cell::new(leader_x, 1),
            "Hahn from x={hahn_x} under a leader at x={leader_x}"
        );
    }
}
