//! Scene outcomes for the Pennant (`$97`) and the Wood Carving (`$98`), #81.
//! Record: `docs/scenes/203_HomeDecor.md`.

mod common;

use common::{dialogues, open_map, play_ops};
use psiv_core::{
    ActorRef, Cell, Direction, EventIndex, Flag, GameState, SceneEffect, SceneOp, ScriptedActor,
    scene_for,
};

fn play(event: u16, state: &mut GameState) -> Vec<SceneEffect> {
    let map = open_map(4, 4);
    let scene = scene_for(EventIndex(event)).expect("registered");
    let cast = vec![ScriptedActor::new(
        ActorRef::PartyMember(0),
        Cell::new(1, 1),
        Direction::Up,
    )];
    play_ops(scene.ops, cast, &map, state, 200, false, None)
}

fn loaded(log: &[SceneEffect]) -> (u16, u16, u16, Direction) {
    log.iter()
        .find_map(|e| match e {
            SceneEffect::MapRequested {
                op:
                    SceneOp::LoadMap {
                        map,
                        start_x,
                        start_y,
                        facing,
                        ..
                    },
            } => Some((*map, *start_x, *start_y, *facing)),
            _ => None,
        })
        .expect("the house reloads")
}

#[test]
fn each_souvenir_goes_up_once_with_every_copy_taken() {
    for (event, item, line, flag, place) in [
        (0x97, 0x94, 0x64, 0x1C, (0x5E, 0x50, 0x46, Direction::Left)),
        (0x98, 0x95, 0x66, 0x1D, (0x5E, 0x38, 0x3E, Direction::Up)),
    ] {
        let mut state = GameState::new();
        for held in [item, 0x10, item] {
            state.inventory_mut().add(held).unwrap();
        }
        let log = play(event, &mut state);
        assert_eq!(dialogues(&log), [line]);
        assert!(
            !state.inventory().slots().contains(&item),
            "every copy goes"
        );
        assert_eq!(state.inventory().slots()[0], 0x10, "compacted");
        assert!(state.is_set(Flag::temp(flag)));
        assert!(
            !state.is_set(Flag::chest(flag)),
            "the temp bank, not chests"
        );
        assert_eq!(loaded(&log), place);
    }
}
