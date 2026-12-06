//! Zero-ROM end-to-end integration test against the committed MIT `packs/sandbox/`.

use std::path::Path;

use psiv_data::{BattleFiles, CommandUiArt, DamageDigitArt, GameData};
use psiv_runtime::{Button, Pad, Session};

const SANDBOX_PACK: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packs/sandbox");

fn pulse(session: &mut Session, button: Button, hold: usize, release: usize) {
    let pressed = Pad::NEUTRAL.with(button);
    for _ in 0..hold {
        session.frame(pressed);
    }
    for _ in 0..release {
        session.frame(Pad::NEUTRAL);
    }
}

fn walk_to_cell(session: &mut Session, target_x: u16, target_y: u16) {
    for _ in 0..600 {
        let cell = session.runtime().state().cell();
        if cell.x == target_x && cell.y == target_y {
            return;
        }
        let dir = if cell.x < target_x {
            Button::Right
        } else if cell.x > target_x {
            Button::Left
        } else if cell.y < target_y {
            Button::Down
        } else {
            Button::Up
        };
        session.frame(Pad::NEUTRAL.with(dir));
        // If facing another direction on step 0, holding the direction walks smoothly.
    }
    panic!(
        "timed out walking to ({target_x}, {target_y}); stopped at ({}, {}), mode={:?}, suspended={}, facing={:?}",
        session.runtime().state().cell().x,
        session.runtime().state().cell().y,
        session.frame(Pad::NEUTRAL).mode,
        session.runtime().field_suspended(),
        session.runtime().state().facing(),
    );
}

fn dismiss_dialogue(session: &mut Session) {
    for _ in 0..240 {
        if !session.runtime().dialogue_open() {
            return;
        }
        pulse(session, Button::Speak, 2, 4);
    }
    panic!("dialogue never dismissed");
}

#[test]
fn sandbox_pack_loads_title_field_dialogue_chest_warp_and_battle() {
    let pack = Path::new(SANDBOX_PACK);
    assert!(
        pack.join("manifest.json").is_file(),
        "packs/sandbox/manifest.json missing"
    );

    let data = GameData::load(pack).expect("GameData::load(packs/sandbox)");
    let battle_files = BattleFiles::load(pack).expect("BattleFiles::load(packs/sandbox)");
    let _cmd_ui = CommandUiArt::load(pack).expect("CommandUiArt::load(packs/sandbox)");
    let _dmg = DamageDigitArt::load(pack).expect("DamageDigitArt::load(packs/sandbox)");

    // 1. Power on into Title and verify Title -> START lands at SandboxTown (0x010) (10, 7).
    let mut session = Session::start(data)
        .with_battles(battle_files)
        .with_title_autostart(true)
        .power_on()
        .expect("power_on sandbox");

    let mut entered = false;
    for _ in 0..900 {
        let frame = session.frame(Pad::NEUTRAL);
        if let Some(title) = frame.title
            && title.entered.is_some()
        {
            entered = true;
            break;
        }
        if session.title().is_none() {
            entered = true;
            break;
        }
    }
    assert!(entered, "title autostart did not enter SandboxTown");
    assert_eq!(session.runtime().map_id().0, 0x010);
    let spawn = session.runtime().state().cell();
    assert_eq!((spawn.x, spawn.y), (10, 7));

    // Settle a couple idle frames.
    for _ in 0..4 {
        session.frame(Pad::NEUTRAL);
    }

    // 2. Talk to Guide NPC #1 at (12, 6) from (12, 7).
    walk_to_cell(&mut session, 12, 7);
    pulse(&mut session, Button::Up, 2, 2);
    pulse(&mut session, Button::Speak, 2, 4);
    assert!(
        session.runtime().dialogue_open(),
        "Guide NPC should open dialogue"
    );
    dismiss_dialogue(&mut session);

    // 3. Open chest #0 at (15, 5) from (15, 6).
    walk_to_cell(&mut session, 15, 6);
    pulse(&mut session, Button::Up, 2, 2);
    let mut chest_opened = false;
    session.frame(Pad::NEUTRAL.with(Button::Speak));
    for _ in 0..30 {
        let frame = session.frame(Pad::NEUTRAL);
        if frame.mode == psiv_runtime::FrameMode::Camp {
            chest_opened = true;
            break;
        }
    }
    assert!(chest_opened, "chest should open a Camp loot window");
    let mut chest_closed = false;
    for _ in 0..30 {
        let frame = session.frame(Pad::NEUTRAL.with(Button::Speak));
        let settle = session.frame(Pad::NEUTRAL);
        if settle.mode == psiv_runtime::FrameMode::Field {
            chest_closed = true;
            break;
        }
        let _ = frame;
    }
    assert!(chest_closed, "chest window should close after confirm");
    assert!(
        session.runtime().state().cell() == psiv_core::Cell::new(15, 6),
        "remained beside chest"
    );

    // 4. Walk around the chest (15, 5) and Guide NPC #1 (12, 6) via (14, 6) -> (14, 2) -> (10, 2).
    walk_to_cell(&mut session, 14, 6);
    walk_to_cell(&mut session, 14, 2);
    walk_to_cell(&mut session, 10, 2);
    assert_eq!(
        session.runtime().map_id().0,
        0x011,
        "did not warp to SandboxHall"
    );

    // 5. Walk back and forth inside SandboxHall to trigger an encounter, then run one combat round.
    let mut battle_started = false;
    for step in 0..120 {
        let target_x = if step % 2 == 0 { 4 } else { 6 };
        let dir = if session.runtime().state().cell().x < target_x {
            Button::Right
        } else {
            Button::Left
        };
        for _ in 0..16 {
            let frame = session.frame(Pad::NEUTRAL.with(dir));
            if frame.battle.is_some() {
                battle_started = true;
                break;
            }
        }
        if battle_started {
            break;
        }
    }
    assert!(
        battle_started,
        "expected random encounter inside SandboxHall"
    );

    // Advance battle through its command menu and execute one round (FIGHT -> target).
    let mut saw_round = false;
    for i in 0..360 {
        let pad = if i % 6 == 0 {
            Pad::NEUTRAL.with(Button::Speak)
        } else {
            Pad::NEUTRAL
        };
        let frame = session.frame(pad);
        if let Some(battle) = frame.battle {
            assert_eq!(battle.fault, None, "battle fault: {:?}", battle.fault);
            if let Some(view) = &battle.view {
                assert_eq!(view.fault, None, "battle view fault: {:?}", view.fault);
                if matches!(
                    view.current.as_ref().map(|c| c.beat),
                    Some(
                        psiv_runtime::BattleBeat::Attack(_)
                            | psiv_runtime::BattleBeat::Damage { .. }
                    )
                ) || view.damage.is_some()
                {
                    saw_round = true;
                    break;
                }
            }
        }
    }
    assert!(saw_round, "expected battle round beat in SandboxHall");
}

#[test]
fn sandbox_pack_opens_directly_via_start_new_game_with_no_opening_scene() {
    let pack = Path::new(SANDBOX_PACK);
    let data = GameData::load(pack).expect("sandbox game data");
    let battles = BattleFiles::load(pack).expect("sandbox battle files");

    let session = Session::start(data)
        .with_battles(battles)
        .new_game()
        .expect("sandbox Start::new_game should open without an opening scene");

    assert!(session.title().is_none());
    assert_eq!(session.runtime().map_id().0, 0x010);
    assert!(!session.runtime().scene_active());
    assert_eq!(
        session.runtime().state().cell(),
        psiv_core::Cell::new(10, 7)
    );
}
