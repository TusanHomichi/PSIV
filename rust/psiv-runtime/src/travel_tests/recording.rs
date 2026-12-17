//! Build both travel observations from the same read-only party. The spell
//! fixture changes Chaz's record. The pipe fixture keeps the entire roster.

use super::*;
use crate::test_pack::recording::{tonoe_party, write_seed};
use psiv_core::{GameState, RetailSlot};

#[test]
fn tonoe_travel_fixtures() {
    let Some((mut rt, output)) = tonoe_party(
        fixture(),
        "PSIV_TRAVEL_SOURCE_SAVE",
        "PSIV_TRAVEL_SMOKE_SAVE_DIR",
    ) else {
        return;
    };
    rt.game.set(Flag::town(1)).unwrap();
    rt.change_map_from(MapId(0x47), Cell::new(30, 45), Direction::Down, 0x42)
        .unwrap();
    assert_eq!(rt.dungeon_exit_index(), 5);
    let initial = rt.game.snapshot();
    let mut pipes = initial.clone();
    pipes.inventory.fill(0);
    pipes.inventory[..5].copy_from_slice(&[125, TELEPIPE, ESCAPIPE, TELEPIPE, 126]);
    rt.game = GameState::from_snapshot(&pipes);
    let pipe_slot = rt.slot_bytes(0).unwrap();
    assert!(rt.begin_camp_item_travel(3).is_err());
    assert_eq!(rt.game.snapshot(), pipes);

    rt.game = GameState::from_snapshot(&initial);
    let caster = rt.game.roster_mut().get_mut(CharId(0)).unwrap();
    caster.techniques[..2].copy_from_slice(&[RYUKA, HINAS]);
    caster.status = 0;
    caster.max_tp = caster.max_tp.max(50);
    caster.curr_tp = 50;
    let spell_slot = rt.slot_bytes(0).unwrap();

    for (name, bytes) in [("travel", &spell_slot), ("pipes", &pipe_slot)] {
        let encoded = RetailSlot::from_bytes(bytes, 0).unwrap();
        let mut loaded = Runtime::from_save(
            rt.data.clone(),
            encoded.decode().unwrap(),
            StepFrames::default(),
        )
        .unwrap();
        loaded
            .enable_battles(crate::test_pack::battle_files())
            .unwrap();
        assert_eq!(loaded.state().cell(), Cell::new(30, 45));
        assert_eq!(loaded.dungeon_exit_index(), 5);
        if name == "travel" {
            loaded.begin_camp_travel(1, HINAS).unwrap();
        } else {
            loaded.begin_camp_item_travel(2).unwrap();
        }
        loaded.complete_camp_travel().unwrap();
        assert_eq!(
            (loaded.map_id(), loaded.state().cell()),
            (MapId(0x42), Cell::new(31, 28))
        );
        assert!(
            loaded
                .town_destinations()
                .iter()
                .any(|town| town.name == "MILE")
        );
    }

    if let Some(root) = output {
        std::fs::create_dir(&root).unwrap();
        for (name, bytes) in [("travel", spell_slot), ("pipes", pipe_slot)] {
            write_seed(&root.join(name), &bytes);
        }
    }
}
