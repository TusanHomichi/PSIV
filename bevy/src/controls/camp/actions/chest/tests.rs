use super::*;
use psiv_core::Inventory;

#[test]
fn the_chest_flag_bag_and_money_must_agree_at_each_boundary() {
    for (reward, flag, item) in [
        (Reward::Normal, 32, Some(125)),
        (Reward::White, 38, Some(129)),
        (Reward::Meseta, 31, None),
        (Reward::Full, 8, Some(141)),
    ] {
        let mut chest = Chest::new(reward);
        chest.money = 1234;
        let mut game = GameState::new();
        game.set_money(chest.money);
        let mut bag = match reward {
            Reward::Normal | Reward::White => [0; 40],
            Reward::Meseta | Reward::Full => [125; 40],
        };
        if reward == Reward::Full {
            bag[0] = 57;
            bag[2] = 126;
        }
        *game.inventory_mut() = Inventory::from_slots(bag);
        chest.check(&game, false).unwrap();
        assert!(chest.check(&game, true).is_err());
        game.set(Flag::chest(flag)).unwrap();
        assert!(chest.check(&game, false).is_err());
        assert!(chest.check(&game, true).is_err());
        if let Some(item) = item {
            if reward == Reward::Full {
                // Appending without compacting the first duplicate cannot pass.
                bag[39] = item;
                *game.inventory_mut() = Inventory::from_slots(bag);
                assert!(chest.check(&game, true).is_err());
                bag.swap(1, 2);
            } else {
                bag[0] = item;
            }
            *game.inventory_mut() = Inventory::from_slots(bag);
        } else {
            game.add_money(100);
        }
        chest.check(&game, true).unwrap();
        game.clear(Flag::chest(flag)).unwrap();
        assert!(chest.check(&game, true).is_err());
        game.set(Flag::chest(flag)).unwrap();
        game.add_money(1);
        assert!(chest.check(&game, true).is_err());
        game.set_money(chest.money + if reward == Reward::Meseta { 100 } else { 0 });
        bag[21] ^= 1;
        *game.inventory_mut() = Inventory::from_slots(bag);
        assert!(chest.check(&game, true).is_err());
    }
}
