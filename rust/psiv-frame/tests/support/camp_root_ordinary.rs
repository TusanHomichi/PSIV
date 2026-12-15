//! Ordinary post-opening map `$13` session at tape 22's pre-camp idle frame
//! `f7605` (no `camp_fixture`, no `DebugCampReceiptPin`, no injected
//! `WanderAnimation`).

use psiv_core::{Cell, CharId, Direction, Flag, Leash, RetailLocation, RetailSave, WanderState};
use psiv_data::{BattleFiles, GameData, PackOverlay};
use psiv_runtime::Session;

/// Builds an ordinary post-opening session on map `map_id` (`0x13`) at tape
/// 22's pre-camp idle frame `f7605`: Chaz at `(0x2F0, 0x150)`, slot 0 IDLE at
/// cell `(46, 15)` (`(736, 224)`, facing Up, `timer: 1`, `step: None`,
/// `animation: None`), and RNG seeded at `0xAD43_F2F3`.
pub fn pre_camp_idle_session(data: GameData, overlay: &PackOverlay, map_id: u16) -> Session {
    let mut game = Session::start(data.clone())
        .new_game()
        .expect("new game builds")
        .runtime()
        .game()
        .clone();
    for id in [7, 21] {
        game.set(Flag::event(id)).expect("post-opening flag");
    }
    game.set_party([Some(CharId(0)), None, None, None, None]);
    game.set_money(500);
    let files = BattleFiles::load_overlay(overlay).expect("battle records");
    let mut session = Session::start(data)
        .with_battles(files)
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0xFFFF,
                map_index: map_id,
                char_x: 0x2F0,
                char_y: 0x140 + 16,
            },
        })
        .expect("map $13 save loads");
    session
        .debug_restore_object(
            0,
            Cell::new(46, 15),
            Direction::Up,
            WanderState {
                timer: 1,
                leash: Leash {
                    x_max: 4,
                    y_max: 4,
                    x: 4,
                    y: 1,
                },
                step: None,
                animation: None,
            },
        )
        .expect("slot 0 pre-camp idle state");
    session.debug_set_rng_seed(0xAD43_F2F3);
    session
}
