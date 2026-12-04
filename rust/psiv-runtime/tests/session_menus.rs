//! Shops, inns, the camp menu and the chest window, through `Session::frame`
//! with pads only.
//!
//! Nothing here calls a runtime mutator: the party stands where a player would,
//! presses Speak at a shopkeeper, and walks the menus with the d-pad. The state
//! that results is read back from the runtime. The negative controls sit beside
//! the cases they guard: a purchase the purse cannot cover changes nothing, and
//! the Camp button does not open the menu while a scene runs.

use std::path::Path;
use std::sync::OnceLock;

use psiv_core::{CharId, GameState, RetailLocation, RetailSave};
use psiv_data::{BattleFiles, GameData};
use psiv_runtime::{
    Button, CampPage, Frame, FrameMode, Pad, Routed, Runtime, RuntimeEvent, SaveStore, Session,
    ShopPage,
};

const PACK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack");

/// Piata's item shop (`PiataItemShop`, map `$1B`): the party stands two cells
/// below the shopkeeper at (33,30) with the counter between them.
const ITEM_SHOP: (u16, u16, u16) = (0x1B, 33, 32);
/// Piata's inn (`PiataInn`, map `$19`): shopkeeper at (41,30).
const INN: (u16, u16, u16) = (0x19, 41, 32);
/// A quiet field map with no scene and no counter (the Academy corridor the
/// camp fixtures use).
const FIELD: (u16, u16, u16) = (0x13, 48, 19);

fn pack_present() -> bool {
    Path::new(PACK).join("manifest.json").is_file()
}

/// The pack, read once for the whole test binary.
fn pack() -> &'static (GameData, BattleFiles) {
    static PACK_FILES: OnceLock<(GameData, BattleFiles)> = OnceLock::new();
    PACK_FILES.get_or_init(|| {
        let path = Path::new(PACK);
        (
            GameData::load(path).expect("pack loads"),
            BattleFiles::load(path).expect("battle files load"),
        )
    })
}

/// A session standing at `(map, x, y)` with `game`'s party, battle data loaded
/// (the camp needs the item and ability tables) — a game from an in-memory
/// save, which is what the session's own constructors take.
fn session_at(place: (u16, u16, u16), game: &GameState) -> Session {
    let (data, files) = pack();
    let (map, x, y) = place;
    Session::start(data.clone())
        .with_battles(files.clone())
        .from_save(RetailSave {
            snapshot: game.snapshot(),
            location: RetailLocation {
                world_index: 0,
                map_index_2: 0,
                map_index: map,
                char_x: x * 16,
                char_y: y * 16,
            },
        })
        .expect("the session starts")
}

/// A new game's state: the roster the title's initializer builds.
fn fresh_game() -> GameState {
    let (data, files) = pack();
    let initial = Session::start(data.clone())
        .with_battles(files.clone())
        .new_game()
        .expect("START");
    GameState::from_snapshot(&initial.runtime().game().snapshot())
}

/// Chaz alone with `money` meseta.
fn chaz_alone(money: u32) -> GameState {
    let mut game = fresh_game();
    game.set_party([Some(CharId(0)), None, None, None, None]);
    game.set_money(money);
    game
}

/// A session and the frames it has been given.
struct Player {
    session: Session,
}

impl Player {
    fn new(place: (u16, u16, u16), game: &GameState) -> Player {
        Player {
            session: session_at(place, game),
        }
    }

    /// One frame; the frame's events are only checked for faults, since the
    /// session has already opened every window itself.
    fn tick(&mut self, pad: Pad) -> Frame {
        let frame = self.session.frame(pad);
        for event in &frame.events {
            assert!(
                !matches!(
                    event,
                    RuntimeEvent::SceneFaulted { .. }
                        | RuntimeEvent::MapRefreshFailed { .. }
                        | RuntimeEvent::EncounterRolled { .. }
                ),
                "unexpected {event:?}"
            );
        }
        frame
    }

    /// A fresh press: the button down for a frame, released for the next.
    fn press(&mut self, button: Button) -> Frame {
        let frame = self.tick(Pad::new(button));
        self.tick(Pad::NEUTRAL);
        frame
    }

    fn runtime(&self) -> &Runtime {
        self.session.runtime()
    }

    /// Faces the shopkeeper across the counter and presses Speak; returns the
    /// frame the window opened on.
    fn talk_up(&mut self) -> Frame {
        // The counter is solid: walking into it turns the party to face it.
        for _ in 0..4 {
            self.tick(Pad::new(Button::Up));
        }
        self.tick(Pad::NEUTRAL);
        self.press(Button::Speak)
    }

    /// Moves the cursor of whichever menu is up with Down presses until `read`
    /// says it is on `target`; menus wrap, so it always arrives.
    fn down_to(&mut self, read: impl Fn(&Session) -> usize, target: usize) {
        for _ in 0..64 {
            if read(&self.session) == target {
                return;
            }
            self.press(Button::Down);
        }
        panic!("the cursor never reached {target}");
    }
}

fn shop_page(player: &Player) -> ShopPage {
    player.session.shop_view().expect("the shop is up").page
}

fn camp_page(player: &Player) -> CampPage {
    player.session.camp_view().expect("the camp is up").page
}

/// Three-member field fixture: Chaz hurt with the heal technique, Hahn and
/// Demi beside him.
fn camp_game() -> GameState {
    let mut game = fresh_game();
    game.set_party([
        Some(CharId(0)),
        Some(CharId(2)),
        Some(CharId(6)),
        None,
        None,
    ]);
    game.set_money(300);
    for (id, hp) in [(0, 10), (2, 40), (6, 90)] {
        let stats = game.roster_mut().get_mut(CharId(id)).unwrap();
        stats.curr_hp = hp;
        stats.max_hp = 100;
        stats.status = 0;
        stats.curr_tp = 60;
        stats.max_tp = 60;
        stats.mental.modified = 31;
    }
    let chaz = game.roster_mut().get_mut(CharId(0)).unwrap();
    chaz.techniques = [1, 34, 24, 27, 36, 37, 35, 25, 26, 28, 29, 39, 40, 0, 0, 0];
    game.inventory_mut().add(1).unwrap(); // a Dagger
    game
}

#[test]
fn the_camp_menu_casts_a_healing_technique_on_a_party_member() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let mut player = Player::new(FIELD, &camp_game());
    player.press(Button::Camp);
    assert_eq!(camp_page(&player), CampPage::Root);
    assert!(
        player.runtime().field_suspended(),
        "the field waits under the menu"
    );
    player.down_to(|s| s.camp_view().unwrap().root_selection, 1); // TECH
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::AbilityCharacters);
    player.press(Button::Speak); // Chaz
    assert_eq!(camp_page(&player), CampPage::AbilityList);
    let heal = player
        .session
        .camp_view()
        .unwrap()
        .ability_options
        .iter()
        .position(|ability| ability.id == 24)
        .expect("Chaz knows technique 24");
    player.down_to(|s| s.camp_view().unwrap().ability_selection, heal);
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::AbilityTarget);
    player.down_to(|s| s.camp_view().unwrap().target_selection, 1); // Hahn
    let tp_before = player
        .runtime()
        .game()
        .roster()
        .get(CharId(0))
        .unwrap()
        .curr_tp;
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::AbilityResult);

    let hahn = player.runtime().game().roster().get(CharId(2)).unwrap();
    assert!(hahn.curr_hp > 40, "Hahn was healed: {}", hahn.curr_hp);
    let message = player.session.camp_view().unwrap().message.clone();
    assert!(
        message.ends_with(&format!("Hahn {} HP", hahn.curr_hp - 40)),
        "the result line names the target and the amount: {message}"
    );
    assert!(
        player
            .runtime()
            .game()
            .roster()
            .get(CharId(0))
            .unwrap()
            .curr_tp
            < tp_before,
        "the cast cost TP"
    );
    // Cancel all the way out: result, list, casters, root, field.
    for _ in 0..4 {
        player.press(Button::Cancel);
    }
    assert!(player.session.camp_view().is_none());
    assert!(!player.runtime().field_suspended());
}

#[test]
fn the_camp_menu_equips_and_unequips_by_item_data() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let mut player = Player::new(FIELD, &camp_game());
    let weapon = player
        .runtime()
        .game()
        .roster()
        .get(CharId(0))
        .unwrap()
        .equipment[0];
    assert_ne!(weapon, 0, "Chaz starts with a right-hand weapon");
    let packed = player
        .runtime()
        .game()
        .inventory()
        .slots()
        .iter()
        .filter(|id| **id != 0)
        .count();

    player.press(Button::Camp);
    player.down_to(|s| s.camp_view().unwrap().root_selection, 3); // EQUIP
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::EquipCharacters);
    player.press(Button::Speak); // Chaz
    assert_eq!(camp_page(&player), CampPage::EquipStats);
    // The cursor order is head, right, left, body: RIGHT is row 1.
    player.down_to(|s| s.camp_view().unwrap().equipment_slot_selection, 1);

    // A slot holding an item takes it off: the equipment byte decides.
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::EquipResult);
    assert!(
        player
            .session
            .camp_view()
            .unwrap()
            .message
            .starts_with("REMOVED"),
        "{}",
        player.session.camp_view().unwrap().message
    );
    assert_eq!(
        player
            .runtime()
            .game()
            .roster()
            .get(CharId(0))
            .unwrap()
            .equipment[0],
        0
    );
    let unpacked = player
        .runtime()
        .game()
        .inventory()
        .slots()
        .iter()
        .filter(|id| **id != 0)
        .count();
    assert_eq!(unpacked, packed + 1, "the weapon went back into the pack");

    // The same slot, now empty, opens the item list; equipping from it puts
    // the weapon back.
    player.press(Button::Speak); // result -> stats
    assert_eq!(camp_page(&player), CampPage::EquipStats);
    player.press(Button::Speak);
    assert_eq!(
        camp_page(&player),
        CampPage::EquipItems,
        "an empty slot opens the item list"
    );
    let choice = player
        .session
        .camp_view()
        .unwrap()
        .equipment_options
        .iter()
        .position(|item| item.id == weapon)
        .expect("the weapon is a candidate again");
    player.down_to(|s| s.camp_view().unwrap().equipment_item_selection, choice);
    player.press(Button::Speak);
    // A weapon offers the hand choice when its type says so; take whichever
    // page the item data asked for.
    if camp_page(&player) == CampPage::EquipHands {
        player.press(Button::Speak); // RIGHT HAND
    }
    assert_eq!(camp_page(&player), CampPage::EquipResult);
    assert!(
        player
            .session
            .camp_view()
            .unwrap()
            .message
            .starts_with("EQUIPPED")
    );
    assert_eq!(
        player
            .runtime()
            .game()
            .roster()
            .get(CharId(0))
            .unwrap()
            .equipment[0],
        weapon,
        "the weapon is back in the right hand"
    );
    let repacked = player
        .runtime()
        .game()
        .inventory()
        .slots()
        .iter()
        .filter(|id| **id != 0)
        .count();
    assert_eq!(repacked, packed);
}

#[test]
fn the_camp_menu_reorders_the_party() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let mut player = Player::new(FIELD, &camp_game());
    assert_eq!(
        player.runtime().game().party_members(),
        vec![CharId(0), CharId(2), CharId(6)]
    );
    player.press(Button::Camp);
    player.down_to(|s| s.camp_view().unwrap().root_selection, 4); // STATE
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::State);
    player.down_to(|s| s.camp_view().unwrap().state_selection, 1); // ORDER
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::Order);
    // Demi first; the cursor walks the members still to be placed.
    player.down_to(|s| s.camp_view().unwrap().order_draft.cursor, 2);
    player.press(Button::Speak);
    // Chaz next: the last member, Hahn, is placed automatically.
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::OrderDone);
    assert_eq!(
        player.runtime().game().party_members(),
        vec![CharId(6), CharId(0), CharId(2)]
    );
    // The committed page closes on its own after the cartridge's wait.
    for _ in 0..70 {
        player.tick(Pad::NEUTRAL);
    }
    assert_eq!(camp_page(&player), CampPage::Root);
}

/// SAVE completes inside the session: the store writes the picked slot and the
/// page's result line is that write's answer. Negative control beside it: a
/// session with no run directory refuses and the line says so, instead of
/// falling back to a default path.
#[test]
fn the_camp_menu_saves_through_the_session_store() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let directory = std::env::temp_dir().join(format!("psiv-camp-save-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let mut player = Player::new(FIELD, &camp_game());
    player.press(Button::Camp);
    player.down_to(|s| s.camp_view().unwrap().root_selection, 4); // STATE
    player.press(Button::Speak);
    player.down_to(|s| s.camp_view().unwrap().state_selection, 2); // SAVE
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::SaveSlots);
    player.down_to(|s| s.camp_view().unwrap().save_selection, 1);
    // A session without a store refuses the row: the shell resolved no
    // directory, and a runtime never guesses one.
    player.session.set_save_store(SaveStore::new(&directory));
    let frame = player.tick(Pad::new(Button::Speak));
    assert_eq!(frame.mode, FrameMode::Camp);
    assert_eq!(frame.camp_save_written, Some(1));
    assert!(frame.camp_save_error.is_none());
    assert_eq!(camp_page(&player), CampPage::SaveResult);
    assert_eq!(player.session.camp_view().unwrap().message, "FILE SAVED");
    assert!(
        directory.join("slot_2.sram").is_file(),
        "the picked slot was written"
    );
    assert!(
        !directory.join("slot_1.sram").exists(),
        "only the picked slot was written"
    );
    // The written slot is the state the session is in: a fresh session over the
    // same store loads the same party and purse.
    let (data, files) = pack();
    let loaded = Session::start(data.clone())
        .with_battles(files.clone())
        .with_saves(SaveStore::new(&directory))
        .continue_slot(1)
        .expect("the slot loads");
    assert_eq!(
        loaded.runtime().game().snapshot(),
        player.runtime().game().snapshot(),
        "camp SAVE wrote the live state"
    );
    std::fs::remove_dir_all(&directory).expect("the run directory is ours");
    player.tick(Pad::NEUTRAL);
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::State);
}

/// Negative control: a session whose run named no directory refuses the camp's
/// SAVE with the store's own message and writes nothing.
#[test]
fn a_save_without_a_run_directory_is_refused() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let mut player = Player::new(FIELD, &camp_game());
    player.press(Button::Camp);
    player.down_to(|s| s.camp_view().unwrap().root_selection, 4);
    player.press(Button::Speak);
    player.down_to(|s| s.camp_view().unwrap().state_selection, 2);
    player.press(Button::Speak);
    player.down_to(|s| s.camp_view().unwrap().save_selection, 0);
    assert!(player.session.save_store().is_none());
    assert_eq!(player.session.save_slots(), [false; 3]);
    assert_eq!(
        player
            .session
            .save_slot(0)
            .err()
            .map(|error| error.to_string()),
        Some("the session has no save directory for this run".to_owned())
    );
    let frame = player.tick(Pad::new(Button::Speak));
    assert_eq!(frame.camp_save_written, None);
    assert!(frame.camp_save_error.is_some());
    assert_eq!(
        player.session.camp_view().unwrap().message,
        "SAVE ERROR: the session has no save directory for this run"
    );
}

/// The cartridge's menus confirm on Speak or Camp (`ps4.asm:134986`,
/// `117260-117281`): Camp advances a shop greeting and picks a camp option.
#[test]
fn the_camp_button_confirms_in_shops_and_the_camp() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let mut player = Player::new(ITEM_SHOP, &chaz_alone(100));
    player.talk_up();
    player.tick(Pad::NEUTRAL);
    player.press(Button::Camp);
    assert_eq!(
        shop_page(&player),
        ShopPage::Root,
        "Camp confirms the greeting"
    );
    player.press(Button::Cancel);
    assert_eq!(shop_page(&player), ShopPage::Farewell);
    player.press(Button::Camp);
    assert!(player.session.shop_view().is_none(), "Camp acknowledges it");

    player.press(Button::Camp);
    assert_eq!(camp_page(&player), CampPage::Root, "Camp opens the menu");
    player.press(Button::Down); // TECH
    player.press(Button::Camp);
    assert_eq!(
        camp_page(&player),
        CampPage::AbilityCharacters,
        "Camp picks the highlighted option"
    );
}

/// Start closes the whole camp from a cursor page and dismisses a result line
/// like any other button (`ps4.asm:117260`, `122511`, `123286`).
#[test]
fn start_closes_the_camp_from_a_cursor_page_and_dismisses_a_result() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    // The Psyco-Wand is in the ITEM table with `ItemAction_Nothing`
    // (`ps4.asm:123355-123397`), so USING it answers with its own record.
    let mut game = camp_game();
    game.inventory_mut().add(0x39).unwrap();
    let mut player = Player::new(ITEM_SHOP, &game);
    player.press(Button::Camp);
    player.down_to(|s| s.camp_view().unwrap().root_selection, 4); // STATE
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::State);
    player.press(Button::Start);
    assert!(
        player.session.camp_view().is_none(),
        "Start closed every page"
    );

    // A result line: ITEM on the Psyco-Wand, whose action table entry
    // (`ItemAction_Nothing`, `ps4.asm:123498`) refuses with its own text, then
    // Start dismisses the line but not the menu.
    player.press(Button::Camp);
    player.press(Button::Speak); // ITEM
    assert_eq!(camp_page(&player), CampPage::ItemList);
    let wand = player
        .session
        .camp_view()
        .unwrap()
        .snapshot
        .inventory
        .iter()
        .position(|item| item.id == 0x39)
        .expect("the pack holds the Psyco-Wand");
    player.down_to(|s| s.camp_view().unwrap().item_selection, wand);
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::ItemResult);
    assert_eq!(
        player.session.camp_view().unwrap().message,
        "PSYCO-WAND has no effect\nwhen used here!"
    );
    player.press(Button::Start);
    assert!(
        player.session.camp_view().is_some(),
        "Start dismissed the result, not the menu"
    );
    assert_ne!(camp_page(&player), CampPage::ItemResult);
}

/// The camp's `Sound_Index` writes: a root step and pick
/// (`Win_MenuOptionsMain`, `ps4.asm:117257`, `:117272`) and the item list's
/// (`Win_ItemListMain`, `:122385`, `:122442`). The opening Camp press, a
/// result line's wait, and a Cancel or Start pressed with a step or pick
/// write none.
#[test]
fn the_camp_sounds_its_steps_and_picks_and_nothing_else() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let mut game = camp_game();
    game.inventory_mut().add(0x39).unwrap();
    let mut player = Player::new(ITEM_SHOP, &game);
    assert_eq!(player.press(Button::Camp).sound, None, "the menu opens");
    assert_eq!(camp_page(&player), CampPage::Root);
    assert_eq!(player.press(Button::Down).sound, Some(0xF2), "a step");
    assert_eq!(player.press(Button::Up).sound, Some(0xF2), "a step back");
    assert_eq!(player.press(Button::Speak).sound, Some(0xF3), "ITEM");
    assert_eq!(camp_page(&player), CampPage::ItemList);
    let wand = player
        .session
        .camp_view()
        .unwrap()
        .snapshot
        .inventory
        .iter()
        .position(|item| item.id == 0x39)
        .expect("the pack holds the Psyco-Wand");
    player.down_to(|s| s.camp_view().unwrap().item_selection, wand);
    assert_eq!(player.press(Button::Speak).sound, Some(0xF3), "the wand");
    assert_eq!(camp_page(&player), CampPage::ItemResult);
    assert_eq!(player.press(Button::Speak).sound, None, "the result's wait");
    assert_eq!(camp_page(&player), CampPage::ItemList);
    let cancel = player.tick(Pad::of(&[Button::Cancel, Button::Speak]));
    player.tick(Pad::NEUTRAL);
    assert_eq!(
        cancel.sound, None,
        "Cancel with Speak acts, and sounds, as Cancel"
    );
    assert_eq!(camp_page(&player), CampPage::Root);
    let start = player.tick(Pad::of(&[Button::Start, Button::Down]));
    player.tick(Pad::NEUTRAL);
    assert_eq!(
        start.sound, None,
        "Start with Down closes the menu silently"
    );
    assert!(player.session.camp_view().is_none());
}

/// The negative control for the Camp button: while a scene runs, the button
/// does not open the menu.
#[test]
fn camp_pressed_while_a_scene_runs_does_not_open_the_menu() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let (data, files) = pack();
    let mut player = Player {
        session: Session::start(data.clone())
            .with_battles(files.clone())
            .new_game()
            .expect("START"),
    };
    assert!(player.runtime().scene_active());
    for _ in 0..6 {
        player.press(Button::Camp);
    }
    assert!(
        player.session.camp_view().is_none(),
        "the Camp button is not a menu while the story owns the party"
    );
    assert!(
        player.runtime().scene_active(),
        "the scene is still running"
    );
}

#[test]
fn camp_opens_on_the_pad_edge_and_not_on_a_held_button() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    // Held across the frame the menu closes on, the button must not reopen it:
    // an edge opens the menu, a level does not.
    let mut player = Player::new(ITEM_SHOP, &camp_game());
    player.tick(Pad::new(Button::Camp));
    assert!(player.session.camp_view().is_some());
    player.tick(Pad::of(&[Button::Camp, Button::Cancel]));
    assert!(player.session.camp_view().is_none(), "Cancel closed it");
    for _ in 0..5 {
        player.tick(Pad::of(&[Button::Camp, Button::Cancel]));
    }
    assert!(
        player.session.camp_view().is_none(),
        "a held button is not a new press"
    );
    player.tick(Pad::NEUTRAL);
    player.tick(Pad::new(Button::Camp));
    assert!(
        player.session.camp_view().is_some(),
        "a fresh press opens it again"
    );
}

/// The chest in map `$47` at (17,17), read from below: it holds a Monomate
/// (`src/loot_tests.rs`, `chest_item_normal_input_grants_once...`).
const CHEST: (u16, u16, u16) = (0x47, 17, 18);

/// Forty Daggers: no free slot.
fn full_pack() -> GameState {
    let mut game = chaz_alone(0);
    for _ in 0..40 {
        game.inventory_mut().add(1).unwrap();
    }
    game
}

#[test]
fn a_chest_opens_into_the_pack_and_its_window_closes_on_confirm() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let mut player = Player::new(CHEST, &chaz_alone(0));
    player.talk_up();
    // The frame after the open, the field has parked and the window is up.
    assert_eq!(camp_page(&player), CampPage::LootMessage);
    let view = player.session.camp_view().unwrap();
    assert!(view.is_loot());
    assert_eq!(
        view.message,
        "Chest has been opened!\nMONOMATE is procured!"
    );
    assert_eq!(player.runtime().game().inventory().get(0), Some(125));
    assert!(player.runtime().loot_state().is_some());

    player.press(Button::Speak);
    assert!(player.session.camp_view().is_none(), "the window closed");
    assert!(player.runtime().loot_state().is_none());
    assert_eq!(player.runtime().game().inventory().get(0), Some(125));
}

#[test]
fn a_full_pack_can_give_the_chest_up_and_keeps_every_item() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let mut player = Player::new(CHEST, &full_pack());
    player.talk_up();
    assert_eq!(camp_page(&player), CampPage::LootMessage);
    assert!(
        player
            .session
            .camp_view()
            .unwrap()
            .message
            .contains("Itempack is full!")
    );
    player.press(Button::Speak); // the message -> the pack list
    assert_eq!(camp_page(&player), CampPage::LootItems);
    player.press(Button::Cancel); // give it up?
    assert_eq!(camp_page(&player), CampPage::LootReturnConfirm);
    assert_eq!(
        player.session.camp_view().unwrap().confirm_selection,
        1,
        "NO is the cartridge's default"
    );
    player.press(Button::Down); // YES
    player.press(Button::Speak);
    assert!(player.session.camp_view().is_none());
    assert!(player.runtime().loot_state().is_none());
    assert!(
        player
            .runtime()
            .game()
            .inventory()
            .slots()
            .iter()
            .all(|id| *id == 1),
        "nothing was discarded or added"
    );
}

#[test]
fn a_full_pack_can_discard_an_item_to_take_the_chest() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let mut player = Player::new(CHEST, &full_pack());
    player.talk_up();
    player.press(Button::Speak); // the pack list
    assert_eq!(camp_page(&player), CampPage::LootItems);
    player.press(Button::Speak); // discard the first Dagger?
    assert_eq!(camp_page(&player), CampPage::LootDiscardConfirm);
    // NO is the default: confirming it only returns to the list.
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::LootItems);
    player.press(Button::Speak);
    player.press(Button::Down); // YES
    player.press(Button::Speak);
    assert_eq!(camp_page(&player), CampPage::LootMessage);
    assert_eq!(
        player.session.camp_view().unwrap().message,
        "DAGGER discarded\nMONOMATE is procured."
    );
    let slots = player.runtime().game().inventory().slots().to_vec();
    assert_eq!(slots.iter().filter(|id| **id == 1).count(), 39);
    assert_eq!(slots.iter().filter(|id| **id == 125).count(), 1);
    player.press(Button::Speak);
    assert!(player.session.camp_view().is_none());
}

#[test]
fn camp_talk_switches_label_by_party_size_and_opens_talk_dialogue_with_portrait_slots() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    // Solo Chaz shows MUMBL.
    let mut solo = Player::new(FIELD, &chaz_alone(0));
    solo.press(Button::Camp);
    assert_eq!(
        solo.session.camp_view().unwrap().root_option_label(5),
        "MUMBL"
    );

    // Chaz + Alys shows TALK and opens the Tree 31/32 banter when chosen.
    let mut party = Player::new(FIELD, &fresh_game());
    party.press(Button::Camp);
    assert_eq!(
        party.session.camp_view().unwrap().root_option_label(5),
        "TALK"
    );
    for _ in 0..5 {
        party.press(Button::Down);
    }
    party.press(Button::Speak);
    assert!(
        party.session.camp_view().is_none(),
        "choosing TALK closes the camp menu"
    );
    // Advance until dialogue opens and types out a portrait.
    for _ in 0..10 {
        party.tick(Pad::NEUTRAL);
    }
    let view = party
        .runtime()
        .dialogue_view()
        .expect("TALK opened a dialogue window");
    assert!(
        !view.lines.iter().all(String::is_empty),
        "talk dialogue typed non-empty banter text"
    );
    // Talk tree portraits carry a talk_portrait_slot (0..=2) shifting by slot * 96px.
    if let Some(slot) = view.talk_portrait_slot {
        assert_eq!(view.portrait_offset(), (i32::from(slot) * 96, 0));
    }

    // Anger Tower F2 ($00FE) overrides to entry $32 while flag $E7 is clear.
    let mut tower = Player::new((0x00FE, 12, 12), &chaz_alone(0));
    tower.press(Button::Camp);
    for _ in 0..5 {
        tower.press(Button::Down);
    }
    tower.press(Button::Speak);
    for _ in 0..20 {
        tower.tick(Pad::NEUTRAL);
    }
    let tower_view = tower
        .runtime()
        .dialogue_view()
        .expect("Anger Tower MUMBL opens override dialogue");
    assert_eq!(tower_view.tree, 32);
    assert!(
        tower_view.lines.join(" ").contains("Where is this?"),
        "expected Anger Tower F2 override text, got {:?}",
        tower_view.lines
    );
}

#[test]
fn start_opens_field_system_menu_adjusts_speeds_and_dialogue_cadence_and_saves() {
    if !pack_present() {
        eprintln!("runtime pack not present; skipping");
        return;
    }
    let mut player = Player::new(ITEM_SHOP, &chaz_alone(0));
    assert_eq!(player.runtime().game().message_speed(), 2);
    assert_eq!(player.runtime().game().battle_speed(), 2);

    // Start opens SystemRoot (SAVE / MSG.SPEED / BAT.SPEED).
    player.press(Button::Start);
    assert_eq!(
        player.session.camp_view().map(|v| v.page),
        Some(CampPage::SystemRoot),
        "Start opens SystemRoot"
    );
    assert_eq!(player.session.camp_view().unwrap().system_selection, 0);

    // Down -> MSG.SPEED -> Speak opens SystemMessageSpeed; Left twice sets speed 0 (fastest).
    player.press(Button::Down);
    player.press(Button::Speak);
    assert_eq!(
        player.session.camp_view().map(|v| v.page),
        Some(CampPage::SystemMessageSpeed),
        "MSG.SPEED opens SystemMessageSpeed"
    );
    player.press(Button::Left);
    player.press(Button::Left);
    player.press(Button::Left); // clamps at 0
    assert_eq!(player.runtime().game().message_speed(), 0);
    // Cancel backs out to SystemRoot while keeping the adjusted speed.
    player.press(Button::Cancel);
    assert_eq!(
        player.session.camp_view().map(|v| v.page),
        Some(CampPage::SystemRoot),
        "Cancel from SystemMessageSpeed returns to SystemRoot"
    );

    // Down -> BAT.SPEED -> Speak -> Right three times clamps at 4; Speak confirms and closes.
    player.press(Button::Down);
    player.press(Button::Speak);
    assert_eq!(
        player.session.camp_view().map(|v| v.page),
        Some(CampPage::SystemBattleSpeed),
        "BAT.SPEED opens SystemBattleSpeed"
    );
    player.press(Button::Right);
    player.press(Button::Right);
    player.press(Button::Right);
    assert_eq!(player.runtime().game().battle_speed(), 4);
    player.press(Button::Speak);
    assert!(
        player.session.camp_view().is_none(),
        "confirming a speed closes the system menu"
    );

    // Reopen SystemRoot -> SAVE -> Cancel returns to SystemRoot (not CampPage::State).
    player.press(Button::Start);
    assert_eq!(
        player.session.camp_view().map(|v| v.page),
        Some(CampPage::SystemRoot),
        "reopen SystemRoot"
    );
    player.press(Button::Speak);
    assert_eq!(
        player.session.camp_view().map(|v| v.page),
        Some(CampPage::SaveSlots),
        "SAVE opens SaveSlots"
    );
    player.press(Button::Cancel);
    assert_eq!(
        player.session.camp_view().map(|v| v.page),
        Some(CampPage::SystemRoot),
        "Cancel from SaveSlots returns to SystemRoot"
    );
    player.press(Button::Start);
    assert!(player.session.camp_view().is_none());

    // Negative control: message_speed=0 types faster than message_speed=4 on a real dialogue.
    let mut fast = Player::new(ITEM_SHOP, &chaz_alone(0));
    fast.press(Button::Start);
    fast.press(Button::Down);
    fast.press(Button::Speak);
    fast.press(Button::Left);
    fast.press(Button::Left);
    fast.press(Button::Speak); // speed 0 (1 frame/glyph)

    let mut slow = Player::new(ITEM_SHOP, &chaz_alone(0));
    slow.press(Button::Start);
    slow.press(Button::Down);
    slow.press(Button::Speak);
    slow.press(Button::Right);
    slow.press(Button::Right);
    slow.press(Button::Speak); // speed 4 (5 frames/glyph)

    // Facing Down at ITEM_SHOP searches empty floor and opens Chaz's system
    // dialogue ("Nothing here"), which types at `Message_Speed`.
    fast.press(Button::Speak);
    slow.press(Button::Speak);
    for _ in 0..25 {
        fast.tick(Pad::NEUTRAL);
        slow.tick(Pad::NEUTRAL);
    }
    let fast_rev = fast.runtime().dialogue_view().unwrap().revealed;
    let slow_rev = slow.runtime().dialogue_view().unwrap().revealed;
    assert!(
        fast_rev > slow_rev,
        "message_speed=0 ({fast_rev}) must reveal faster than message_speed=4 ({slow_rev})"
    );
}

#[path = "session_menus/abilities.rs"]
mod abilities;
#[path = "session_menus/hand_cancel.rs"]
mod hand_cancel;
#[path = "session_menus/macros.rs"]
mod macros;
#[path = "session_menus/shops.rs"]
mod shops;
