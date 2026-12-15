//! The session's modal bookkeeping against the real pack: which windows a
//! front-door change, a defeat or a scene fault closes, what the frame reports
//! when an encounter cannot start, and the camp's cursor and target rules.

use psiv_core::{Cell, CharId, DestinationMask, Direction, SceneFault, StepFrames};
use psiv_data::GameData;

use super::camp::{CampPage, CampView, MenuInput};
use super::destination::DestinationMode;
use super::game_over::{GAME_OVER_FADE_FRAMES, GameOverMode};
use super::menu_scene::MenuScene;
use super::shop::ShopPage;
use super::{FlightView, FrameMode, Mode, Session};
use crate::pad::{Button, Pad};
use crate::{CampItem, Runtime, RuntimeEvent};

fn data() -> Option<GameData> {
    crate::test_pack::try_game_data("manifest.json")
}

/// The field at map `$13` with the battle pack armed and the party `party`.
fn runtime(data: GameData, party: [Option<CharId>; 5]) -> Runtime {
    let mut runtime = Runtime::new(
        data,
        0x13,
        Cell::new(48, 19),
        Direction::Down,
        StepFrames::default(),
    )
    .expect("field runtime");
    runtime
        .enable_battles(crate::test_pack::battle_files())
        .expect("battles enable");
    runtime.game.set_party(party);
    runtime
}

fn trio() -> [Option<CharId>; 5] {
    [
        Some(CharId(1)),
        Some(CharId(0)),
        Some(CharId(2)),
        None,
        None,
    ]
}

fn flight() -> FlightView {
    FlightView {
        caption: Some("caption".to_owned()),
        arrival: None,
    }
}

fn menu_input(accept: bool) -> MenuInput {
    MenuInput {
        up: false,
        down: false,
        left: false,
        right: false,
        accept,
        cancel: false,
        start: false,
        left_held: false,
        right_held: false,
    }
}

#[test]
fn a_new_game_drops_the_last_runs_flight_text() {
    let Some(data) = data() else { return };
    let mut session = Session::new(runtime(data, trio()));
    session.core_mut().flight = Some(flight());
    session.core_mut().start_new_game().expect("new game");
    assert!(
        session.flight_view().is_none(),
        "the old run's caption leaked"
    );
}

#[test]
fn the_title_a_defeat_restores_closes_every_window() {
    let Some(data) = data() else { return };
    let mut session = Session::new(runtime(data, trio()));
    {
        let core = session.core_mut();
        core.camp = Some(CampView::open(&core.runtime));
        core.flight = Some(flight());
        core.notice_open = true;
        core.mode = Mode::GameOver(Box::new(GameOverMode::new()));
    }
    for _ in 0..=GAME_OVER_FADE_FRAMES {
        session.core_mut().game_over_frame();
    }
    assert!(
        matches!(session.core().mode, Mode::Title(_)),
        "the title is back"
    );
    assert!(session.camp_view().is_none(), "the camp window leaked");
    assert!(session.flight_view().is_none(), "the flight text leaked");
    assert!(!session.core().notice_open, "the notice latch leaked");
}

#[test]
fn starting_the_title_closes_every_window_and_blocks_the_press() {
    let Some(data) = data() else { return };
    let mut session = Session::new(runtime(data, trio()));
    {
        let core = session.core_mut();
        core.camp = Some(CampView::open(&core.runtime));
        core.flight = Some(flight());
    }
    session.start_title();
    assert!(session.camp_view().is_none(), "the camp window leaked");
    assert!(session.flight_view().is_none(), "the flight text leaked");
    assert!(
        session.core().accept_blocked,
        "the title's press is blocked"
    );
}

#[test]
fn a_faulted_menu_scene_hands_the_menus_back() {
    let Some(data) = data() else { return };
    let mut session = Session::new(runtime(data, trio()));
    let fault = [RuntimeEvent::SceneFaulted {
        fault: SceneFault::BadWrite,
    }];
    session.core_mut().menu_scene = Some(MenuScene::ItemAction { event: 0x10 });
    session.core_mut().resume_menu_scene(&fault);
    assert!(
        session.core().menu_scene.is_none(),
        "the menus stay locked out"
    );
    assert!(session.core().accept_blocked);

    // The inn's transaction closes on a fault as on an ending: the rest was
    // already taken, so the bill is charged.
    {
        let core = session.core_mut();
        core.runtime.game.set_money(100);
        let palette = core.runtime.cram().words;
        core.menu_scene = Some(MenuScene::AiedoInn {
            event: 0x10,
            counter: usize::MAX,
            cost: 30,
            palette,
        });
        core.resume_menu_scene(&fault);
    }
    assert!(session.core().menu_scene.is_none());
    assert_eq!(session.runtime().game().money(), 70, "the bill is charged");

    session.core_mut().flight = Some(flight());
    session.core_mut().sync_flight_view(&fault[0]);
    assert!(
        session.flight_view().is_none(),
        "the flight text outlived it"
    );
}

#[test]
fn closing_the_shop_with_speak_held_blocks_the_next_talk() {
    let Some(data) = data() else { return };
    let mut session = Session::new(runtime(data, trio()));
    let shop = (0..512).find(|&index| {
        session.open_shop_counter(index) && session.shop_view().is_some_and(|v| !v.counter.is_inn)
    });
    let Some(_) = shop else {
        panic!("the pack has a shop counter");
    };
    // Release the press that opened it, then leave from the farewell.
    session.frame(Pad::NEUTRAL);
    session.core_mut().shop.as_mut().expect("shop").page = ShopPage::Farewell;
    let frame = session.frame(Pad::new(Button::Speak));
    assert_eq!(frame.mode, FrameMode::Shop);
    assert!(session.shop_view().is_none(), "the window closed");
    assert!(
        session.core().accept_blocked,
        "the held Speak would read as a talk on the next field frame"
    );
}

#[test]
fn a_whole_party_item_skips_the_target_pick_for_every_group_range() {
    let Some(data) = data() else { return };
    let mut runtime = runtime(data, trio());
    for targeting in [5, 7, 9, 0x25] {
        let mut view = CampView::open(&runtime);
        view.snapshot.inventory = vec![CampItem {
            slot: 0,
            id: 0x30,
            name: "GROUP".to_owned(),
            usable: true,
            targeting,
        }];
        view.page = CampPage::ItemList;
        view.frame(&mut runtime, menu_input(true));
        assert_ne!(
            view.page,
            CampPage::ItemTarget,
            "targeting {targeting:#04x} heals the whole side"
        );
    }
}

#[test]
fn equip_lists_the_selected_members_items_not_the_raw_slots() {
    let Some(data) = data() else { return };
    // Slot 0 holds a character with no roster record, so the camp's first
    // member is party slot 1.
    let mut runtime = runtime(
        data,
        [Some(CharId(0x30)), Some(CharId(0)), None, None, None],
    );
    for item in 1..=8 {
        let _ = runtime.game.inventory_mut().add(item);
    }
    let expected = runtime.camp_equipment(1);
    assert!(!expected.is_empty(), "Chaz can equip something");
    let mut view = CampView::open(&runtime);
    assert_eq!(view.snapshot.party[0].party_slot, 1);
    assert_eq!(view.equipment_options, expected, "on open");
    view.page = CampPage::Root;
    view.root_selection = 3;
    view.frame(&mut runtime, menu_input(true));
    assert_eq!(view.page, CampPage::EquipCharacters);
    assert_eq!(view.equipment_options, expected, "on EQUIP");
    view.frame(&mut runtime, menu_input(true));
    assert_eq!(view.page, CampPage::EquipStats);
    assert_eq!(view.equipment_options, expected, "on the member");
}

#[test]
fn a_root_cursor_past_the_options_does_not_panic() {
    let Some(data) = data() else { return };
    let mut runtime = runtime(data, trio());
    let mut view = CampView::open(&runtime);
    view.root_selection = 7;
    view.frame(&mut runtime, menu_input(true));
    assert_eq!(view.page, CampPage::Unsupported);
}

#[test]
fn an_encounter_that_cannot_start_leaves_the_frame_on_the_field() {
    let Some(data) = data() else { return };
    let mut runtime = runtime(data, trio());
    runtime.begin_encounter_entry(0x7FFF);
    let mut session = Session::new(runtime);
    let faulted = (0..600).find_map(|_| {
        let frame = session.frame(Pad::NEUTRAL);
        let fault = frame.battle.as_ref().and_then(|b| b.fault.clone());
        fault.map(|fault| (frame.mode, fault))
    });
    let (mode, fault) = faulted.expect("the encounter faulted");
    assert!(!session.battle_active(), "{fault}");
    assert_eq!(mode, FrameMode::Field, "the session never left the field");
}

#[test]
fn the_destination_message_types_at_the_players_message_speed() {
    let Some(data) = data() else { return };
    let typed_after = |speed: u16| {
        let mut runtime = runtime(data.clone(), trio());
        runtime.game.set_message_speed(speed);
        let mut mode = DestinationMode::open(&runtime, DestinationMask::Fixed(0x08));
        for _ in 0..64 {
            mode.frame(&runtime, Pad::NEUTRAL, Pad::NEUTRAL);
        }
        let speak = Pad::new(Button::Speak);
        mode.frame(&runtime, speak, speak);
        for _ in 0..10 {
            mode.frame(&runtime, Pad::NEUTRAL, Pad::NEUTRAL);
        }
        mode.view().typed.chars().count()
    };
    let fastest = typed_after(0);
    let slowest = typed_after(4);
    assert!(fastest > 0, "the confirmation types");
    assert!(
        fastest > slowest,
        "speed 0 typed {fastest}, speed 4 typed {slowest}"
    );
}

#[test]
fn start_with_battle_rng_and_session_setter_switch_modes() {
    let Some((data, battles)) = crate::test_pack::try_both("manifest.json") else {
        return;
    };
    let mut session = super::Session::start(data)
        .with_battles(battles.clone())
        .with_battle_rng(psiv_core::BattleRngMode::Seeded(0x5555_AAAA))
        .field()
        .expect("field boot");
    assert_eq!(
        session.runtime().battle_rng_mode,
        psiv_core::BattleRngMode::Seeded(0x5555_AAAA)
    );
    session.set_battle_rng(psiv_core::BattleRngMode::Fair);
    assert_eq!(
        session.runtime().battle_rng_mode,
        psiv_core::BattleRngMode::Fair
    );
}

#[test]
fn reapplying_same_seeded_rng_preserves_generator_state_and_new_seed_resets() {
    use psiv_core::battle::Rolls;

    let sandbox = psiv_testkit::sandbox_pack();
    let data = GameData::load(&sandbox).expect("sandbox pack");
    let seed = 0x1234_5678;
    let mut session = super::Session::start(data)
        .with_battle_rng(psiv_core::BattleRngMode::Seeded(seed))
        .field()
        .expect("sandbox field boot");
    assert_eq!(
        session.battle_rng_mode(),
        psiv_core::BattleRngMode::Seeded(seed)
    );

    let mut reference = psiv_core::SeededRng::new(seed);
    for _ in 0..3 {
        assert_eq!(
            session.core_mut().runtime.seeded_rng.next_roll(),
            reference.next_roll()
        );
    }

    // Re-applying the same Seeded mode + seed must not rewind the generator.
    session.set_battle_rng(psiv_core::BattleRngMode::Seeded(seed));
    assert_eq!(
        session.core_mut().runtime.seeded_rng.next_roll(),
        reference.next_roll()
    );

    // Changing the seed (or switching modes and back) resets to roll #1 of the requested seed.
    let other_seed = 0x5555_AAAA;
    session.set_battle_rng(psiv_core::BattleRngMode::Seeded(other_seed));
    assert_eq!(
        session.battle_rng_mode(),
        psiv_core::BattleRngMode::Seeded(other_seed)
    );
    let mut other_ref = psiv_core::SeededRng::new(other_seed);
    assert_eq!(
        session.core_mut().runtime.seeded_rng.next_roll(),
        other_ref.next_roll()
    );

    session.set_battle_rng(psiv_core::BattleRngMode::Fair);
    session.set_battle_rng(psiv_core::BattleRngMode::Seeded(seed));
    let mut fresh_ref = psiv_core::SeededRng::new(seed);
    assert_eq!(
        session.core_mut().runtime.seeded_rng.next_roll(),
        fresh_ref.next_roll()
    );
}

#[test]
fn scene_created_field_objects_outlive_scene_scope_until_map_change() {
    use psiv_core::{ObjectOp, SceneEffect, SceneOp};

    let data = GameData::load(&psiv_testkit::sandbox_pack()).unwrap();
    let mut session = Session::start(data).field().unwrap();
    let rt = &mut session.core_mut().runtime;
    let map = rt.map_id();
    let cell = rt.state().cell();
    for op in [
        SceneOp::CreateFieldObject {
            slot: 1,
            object_id: 1,
            art_tile: 2,
            x: 16,
            y: 32,
        },
        SceneOp::Object(ObjectOp::Spawn {
            slot: 1,
            routine: 1,
            art_tile: 2,
            x: 16,
            y: 32,
            solid: false,
        }),
    ] {
        assert!(!rt.scene_created_field_objects());
        rt.translate_scene_effect(SceneEffect::Presentation { op }, &mut Vec::new());
        rt.reset_scene_scope();
        assert!(rt.scene_created_field_objects());
        rt.change_map(map, cell, Direction::Down).unwrap();
        assert!(!rt.scene_created_field_objects());
    }
}
