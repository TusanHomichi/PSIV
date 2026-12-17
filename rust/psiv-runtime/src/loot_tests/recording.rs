//! Relocate a copy of the Tonoe party beside four solid chests. Check the
//! saved input through the real field interaction before exporting any of it.

use super::*;
use crate::test_pack::recording::{tonoe_party, write_seed};
use psiv_core::{GameState, MapId, RetailSlot};

#[test]
fn tonoe_chest_fixtures() {
    let Some((mut rt, output)) = tonoe_party(
        fixture(0x47, 17, 18),
        "PSIV_CHEST_SOURCE_SAVE",
        "PSIV_CHEST_SMOKE_SAVE_DIR",
    ) else {
        return;
    };
    let initial = rt.game.snapshot();
    let mut full = [125; 40];
    full[0] = 57;
    full[2] = 126;
    let mut seeds = Vec::new();
    for (name, map, cell, chest, items, outcome) in [
        (
            "normal",
            0x47,
            Cell::new(17, 18),
            32,
            [0; 40],
            ChestOutcome::Took { item: 125, slot: 0 },
        ),
        (
            "white",
            0xa6,
            Cell::new(46, 18),
            38,
            [0; 40],
            ChestOutcome::Took { item: 129, slot: 0 },
        ),
        (
            "meseta",
            0x47,
            Cell::new(40, 17),
            31,
            [125; 40],
            ChestOutcome::Meseta { amount: 100 },
        ),
        (
            "full",
            0x4a,
            Cell::new(40, 33),
            8,
            full,
            ChestOutcome::Full { item: 141 },
        ),
    ] {
        rt.game = GameState::from_snapshot(&initial);
        *rt.game.inventory_mut() = Inventory::from_slots(items);
        rt.game.clear(Flag::chest(chest)).unwrap();
        rt.change_map_from(MapId(map), cell, Direction::Up, 0x42)
            .unwrap();
        let bytes = rt.slot_bytes(0).unwrap();
        let encoded = RetailSlot::from_bytes(&bytes, 0).unwrap();
        let mut loaded = Runtime::from_save(
            rt.data.clone(),
            encoded.decode().unwrap(),
            StepFrames::default(),
        )
        .unwrap();
        loaded
            .enable_battles(crate::test_pack::battle_files())
            .unwrap();
        assert_eq!(loaded.game.snapshot().party, initial.party);
        assert!(loaded.game.is_clear(Flag::chest(chest)));
        loaded.tick(Input::Direction(Direction::Up));
        assert_eq!(loaded.state().cell(), cell, "{name}");
        loaded.tick(Input::Neutral);
        loaded.tick(Input::Action);
        assert_eq!(loaded.loot_state().unwrap().outcome, outcome, "{name}");
        assert_eq!(loaded.game.is_set(Flag::chest(chest)), name != "full");
        if name == "full" {
            assert!(loaded.game.is_clear(Flag::event(0x32)));
            assert_eq!(loaded.discard_for_loot(0), LootResult::Necessary);
        }
        seeds.push((name, bytes));
    }
    if let Some(root) = output {
        std::fs::create_dir(&root).unwrap();
        for (name, bytes) in seeds {
            write_seed(&root.join(name), &bytes);
        }
    }
}
