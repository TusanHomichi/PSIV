//! Record the Academy scene's real battle entry and command windows.
//! The roster resolves a round before all its beats have been presented.
//! Observe the actual removal and replacement on the visible timeline.

use super::*;
use crate::{BattleBeat, BattleStart};

fn enter(runtime: &Runtime) -> Round {
    let (mut session, mut recording) = Round::at_hook(runtime, true);
    // The map trigger can start the requested scene before the debug hook.
    if session.runtime().scene_event() != Some(psiv_core::EventIndex(0x6B)) {
        assert!(
            session.debug_start_event(0x6B),
            "unexpected active scene: {:?}",
            session.runtime().scene_event()
        );
    }
    for _ in 0..180 {
        recording.tape.pads.push(Pad::NEUTRAL.bits());
        if let Some(battle) = session.frame(Pad::NEUTRAL).battle {
            assert_eq!(battle.fault, None);
            assert_eq!(battle.started, Some(BattleStart::EventBattle(0)));
            return Round {
                session,
                view: battle.view.unwrap(),
                recording,
            };
        }
    }
    panic!("the Academy event never started its battle");
}

fn visible(view: &BattleView) -> Vec<u8> {
    view.enemies
        .iter()
        .filter(|e| e.visible)
        .map(|e| e.fighter)
        .collect()
}

fn defend(round: &mut Round, actor: u8) {
    round.select_action(actor, 4);
    round.tap(Button::Speak);
}

fn command(round: &mut Round, use_item: bool) {
    round.tap(Button::Speak);
    defend(round, 1);
    if use_item {
        round.open(2, MenuPage::Items, 3);
        // Select the single inventory row after this actor's equipment.
        let menu = round.menu(2, MenuPage::Items);
        for _ in menu.cursor..menu.rows.len() - 1 {
            round.tap(Button::Down);
        }
        let menu = round.menu(2, MenuPage::Items);
        assert_eq!(menu.cursor, menu.rows.len() - 1);
        round.aim(
            2,
            TargetKind::Item {
                item: 139,
                source: ItemSource::Inventory(0),
            },
            6,
            "left-target",
        );
    } else {
        defend(round, 2);
    }
    defend(round, 3);
    assert!(!round.view.ready);
}

pub(crate) fn fission_commands(runtime: &Runtime) {
    let mut round = enter(runtime);
    round.wait_for_top();
    let mut last = visible(&round.view);
    assert_eq!(last, [7]);
    round.recording.mark("alone");
    for (name, count) in [("first-birth", 2), ("both-born", 3)] {
        command(&mut round, false);
        let mut defenses = [false; 3];
        let mut appeared = false;
        round.observe_round(|r| {
            if let Some(BattleBeat::Defense(actor)) = r.view.current.map(|beat| beat.beat) {
                defenses[usize::from(actor.get() - 1)] = true;
            }
            let now = visible(&r.view);
            if now != last {
                // Either dormant neighbour can be chosen first.
                assert!(!appeared);
                assert_eq!(now.len(), count);
                assert!(last.iter().all(|slot| now.contains(slot)));
                appeared = true;
                last = now;
            }
        });
        assert!(appeared);
        assert_eq!(defenses, [true; 3]);
        round.recording.mark(name);
    }
    assert_eq!(last, [6, 7, 8]);
    command(&mut round, true);
    let mut changes = 0;
    round.observe_round(|r| {
        let now = visible(&r.view);
        if now == last {
            return;
        }
        match changes {
            0 => {
                assert_eq!(now, [7, 8]);
                assert_eq!(r.view.current.unwrap().beat, BattleBeat::Hide(id(6)));
                r.recording.mark("left-removed");
            }
            1 => {
                assert_eq!(now, [6, 7, 8]);
                assert!(
                    r.view
                        .enemies
                        .iter()
                        .any(|e| e.fighter == 6 && e.enemy_id == 9)
                );
                r.recording.mark("replacement-progress");
            }
            _ => panic!("unexpected change in enemy slots: {last:?} to {now:?}"),
        }
        last = now;
        changes += 1;
    });
    assert_eq!(changes, 2, "the fight must show a death and a new birth");
    let runtime = round.session.runtime();
    assert_eq!(runtime.game().inventory().get(0), None);
    let roster = runtime.battle_roster().unwrap();
    for (slot, hp) in [(6, 16), (7, 300), (8, 16)] {
        assert_eq!(roster.get(id(slot)).unwrap().stats.curr_hp, hp);
    }
    round.recording.mark("restored");
    round.export("PSIV_FISSION_SMOKE_SAVE_DIR");
}
