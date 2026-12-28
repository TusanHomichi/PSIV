//! Isolated measured preemptive interval, separate from campaign evidence.
use super::*;
use crate::Session;
use psiv_core::battle::{Command, Lcg41, Side};

fn session() -> Option<Session> {
    let mut session = Session::new(super::player_tests::runtime()?);
    let start = session.debug_battle_window(0x8A, "preemptive");
    assert!(start.fault.is_none());
    assert!(
        start.advance_enemy_overlays,
        "origin loop; the loader owns its prior call"
    );
    let view = start.view.unwrap();
    assert_eq!(view.opening_transient_width, Some(0));
    assert!(!view.ready);
    assert_eq!(
        session.runtime().battle_pending_priority(),
        Some(Priority::Preemptive)
    );
    Some(session)
}

/// A frame-end count/seed sample describes the loop just run; the view's
/// plane writes reach cartridge video on the following frame. Thus this
/// view at offset 9 compares to f24850, and the poll is offset 60.
#[test]
fn measured_preemptive_interval_pins_every_seed_hold_and_visible_window() {
    let Some(mut session) = session() else { return };
    let mut seed = Lcg41::new(0x2C5A9843);
    let mut counted = 0;
    for offset in 1..=60 {
        let held = offset == 1 || offset == 56;
        let frame = session.frame(Pad::NEUTRAL).battle.unwrap();
        if !held {
            counted += 1;
            seed.step();
        }
        assert_eq!(frame.advance_enemy_overlays, !held, "offset {offset}");
        assert_eq!(session.runtime().frames, 23949 + counted, "offset {offset}");
        assert_eq!(session.runtime().rng_seed(), seed.seed(), "offset {offset}");
        assert_eq!(
            session.runtime().battle_pending_priority(),
            Some(Priority::Preemptive)
        );
        let view = frame.view.unwrap();
        let transient = match offset {
            1..=8 => Some(2 * offset),
            9..=45 => Some(18),
            46..=53 => Some(2 * (54 - offset)),
            54..=58 => Some(0),
            _ => None,
        };
        assert_eq!(view.opening_transient_width, transient, "offset {offset}");
        assert_eq!(
            view.message == "Surprise Attack!",
            (9..=45).contains(&offset)
        );
        assert_eq!(view.ready, offset >= 59);
        if offset < 55 {
            assert!(view.menu.is_none());
        } else if offset < 59 {
            let width = [0, 2, 4, 6][usize::from(offset - 55)];
            assert!(matches!(view.menu, Some(MenuView::Top { width: Some(w), .. }) if w == width));
        } else {
            assert!(matches!(view.menu, Some(MenuView::Top { width: None, .. })));
        }
    }
    assert_eq!(counted, 58);
    assert_eq!(seed.seed(), 0x7C0F6933, "US f24900 endpoint");
}

#[test]
fn preemptive_opening_ignores_edges_and_consumes_held_buttons_before_first_poll() {
    for button in Button::ALL {
        for held in [false, true] {
            let Some(mut session) = session() else { return };
            for offset in 1..=59 {
                let pad = if held || offset % 2 == 1 {
                    Pad::new(button)
                } else {
                    Pad::NEUTRAL
                };
                let view = session.frame(pad).battle.unwrap().view.unwrap();
                assert_eq!(view.cursor, 0, "{button:?} at {offset}");
                assert!(!matches!(view.menu, Some(MenuView::Commands(_))));
            }
            // The press on the last growing/full frame is consumed. Keeping
            // it held into the first poll cannot move or accept the cursor.
            let view = session
                .frame(Pad::new(button))
                .battle
                .unwrap()
                .view
                .unwrap();
            assert_eq!(view.cursor, 0);
            assert!(matches!(view.menu, Some(MenuView::Top { width: None, .. })));
            let released = session.frame(Pad::NEUTRAL).battle.unwrap().view.unwrap();
            assert!(
                matches!(released.menu, Some(MenuView::Top { width: None, .. })),
                "held press must not start closure"
            );
            let view = session
                .frame(Pad::new(button))
                .battle
                .unwrap()
                .view
                .unwrap();
            if button == Button::Down {
                assert_eq!(view.cursor, 1);
            }
            if button == Button::Up {
                assert_eq!(view.cursor, 2);
            }
            if matches!(button, Button::Speak | Button::Camp) {
                assert!(matches!(view.menu, Some(MenuView::Top { width: None, .. })));
                // The accepted frame still shows the whole options window;
                // its first two-cell close is visible on the next call.
                let closing = session.frame(Pad::NEUTRAL).battle.unwrap().view.unwrap();
                assert!(matches!(
                    closing.menu,
                    Some(MenuView::Top { width: Some(6), .. })
                ));
            }
        }
    }
    // Fresh confirm and direction edges on offset 60 are accepted.
    for button in [Button::Down, Button::Speak, Button::Camp] {
        let Some(mut session) = session() else { return };
        for _ in 1..=59 {
            session.frame(Pad::NEUTRAL);
        }
        let view = session
            .frame(Pad::new(button))
            .battle
            .unwrap()
            .view
            .unwrap();
        assert_eq!(view.cursor, usize::from(button == Button::Down));
        if button != Button::Down {
            assert!(matches!(view.menu, Some(MenuView::Top { width: None, .. })));
        }
        assert_eq!(session.runtime().rng_seed(), 0x7C0F6933);
        if button != Button::Down {
            let closing = session.frame(Pad::NEUTRAL).battle.unwrap().view.unwrap();
            assert!(matches!(
                closing.menu,
                Some(MenuView::Top { width: Some(6), .. })
            ));
        }
    }
}

#[test]
fn preemptive_first_round_keeps_only_party_actors_then_clears_priority() {
    let Some(mut session) = session() else { return };
    for _ in 1..=60 {
        session.frame(Pad::NEUTRAL);
    }
    let events = session
        .core_mut()
        .runtime
        .battle_round(&RoundOrders::Commands(vec![Command::Defend; 5]))
        .unwrap();
    let order = events
        .iter()
        .find_map(|e| match e {
            BattleEvent::RoundBegan { order, .. } => Some(order),
            _ => None,
        })
        .unwrap();
    assert_eq!(order.len(), 3);
    assert!(order.iter().all(|id| id.side() == Side::Party));
    assert_eq!(
        session.runtime().battle_pending_priority(),
        Some(Priority::Normal)
    );
}

fn ambush_session() -> Option<Session> {
    let mut session = Session::new(super::player_tests::runtime()?);
    let start = session.debug_battle_window(0x8A, "ambush");
    assert!(start.fault.is_none());
    assert!(
        start.advance_enemy_overlays,
        "origin loop; the loader owns its prior call"
    );
    let view = start.view.unwrap();
    assert_eq!(view.opening_name_width, Some(0));
    assert_eq!(view.opening_transient_width, None);
    assert!(
        view.message.is_empty(),
        "ambush origin must not show a transient banner: {:?}",
        view.message
    );
    assert_eq!(view.message_kind, MessageKind::None);
    assert_eq!(view.menu, None);
    assert!(!view.ready);
    assert_eq!(
        session.runtime().battle_pending_priority(),
        Some(Priority::Ambush)
    );
    Some(session)
}

#[test]
fn measured_ambush_interval_pins_every_seed_hold_and_enemy_only_queue() {
    let Some(mut session) = ambush_session() else {
        return;
    };
    let mut seed = Lcg41::new(0xAC599843);
    let mut counted = 0u16;
    for offset in 1..=10 {
        let held = offset == 1;
        let frame = session.frame(Pad::NEUTRAL).battle.unwrap();
        if !held {
            counted += 1;
            seed.step();
        }
        assert_eq!(frame.advance_enemy_overlays, !held, "offset {offset}");
        assert_eq!(session.runtime().frames, 23949 + counted, "offset {offset}");
        assert_eq!(session.runtime().rng_seed(), seed.seed(), "offset {offset}");
        assert_eq!(
            session.runtime().battle_pending_priority(),
            Some(Priority::Ambush),
            "priority stays set until offset 11 queue: offset {offset}"
        );
        let view = frame.view.unwrap();
        assert_eq!(
            view.opening_name_width, None,
            "enemy-name routine stays parked while status strip is visible: offset {offset}"
        );
        assert_eq!(view.opening_transient_width, None, "offset {offset}");
        assert!(
            view.message.is_empty(),
            "ambush opening must never display a banner at offset {offset}: {:?}",
            view.message
        );
        assert_eq!(view.message_kind, MessageKind::None, "offset {offset}");
        assert_eq!(view.menu, None, "offset {offset}");
        assert!(!view.ready, "offset {offset}");
        assert!(view.current.is_none(), "no beat plays before offset 11");
    }
    assert_eq!(counted, 9);

    // Offset 11: 10th counted frame + enemy-only round submission.
    let queue_frame = session.frame(Pad::NEUTRAL).battle.unwrap();
    assert!(queue_frame.advance_enemy_overlays);
    assert_eq!(session.runtime().frames, 23959, "10 counted steps total");
    assert_eq!(
        session.runtime().battle_pending_priority(),
        Some(Priority::Normal),
        "enemy-only queue clears ambush priority on offset 11"
    );
    let view = queue_frame.view.unwrap();
    assert_eq!(view.opening_name_width, None);
    assert_eq!(view.opening_transient_width, None);
    assert_eq!(view.menu, None);
    assert!(!view.ready);
    assert!(
        view.current.is_some(),
        "enemy-only round started at offset 11"
    );
    assert!(
        view.poses.iter().all(|id| id.side() == Side::Enemy),
        "no party actor may act during the ambush round: {:?}",
        view.poses
    );

    // Let the enemy-only round play out; ordinary options open afterward.
    let mut opened = false;
    let mut saw_enemy_attack = false;
    for _ in 0..500 {
        let view = session.frame(Pad::NEUTRAL).battle.unwrap().view.unwrap();
        assert!(
            view.poses.iter().all(|id| id.side() == Side::Enemy),
            "party cannot attack in ambush round: {:?}",
            view.poses
        );
        saw_enemy_attack |= view.poses.iter().any(|id| id.side() == Side::Enemy);
        if view.ready {
            assert!(matches!(view.menu, Some(MenuView::Top { cursor: 0, .. })));
            opened = true;
            break;
        }
    }
    assert!(
        saw_enemy_attack,
        "at least one enemy attacked during ambush"
    );
    assert!(opened, "ordinary options open after the ambush round");
}

#[test]
fn ambush_opening_ignores_all_inputs_until_enemy_round_submits() {
    for button in Button::ALL {
        let Some(mut session) = ambush_session() else {
            return;
        };
        for offset in 1..=10 {
            let pad = if offset % 2 == 1 {
                Pad::new(button)
            } else {
                Pad::NEUTRAL
            };
            let view = session.frame(pad).battle.unwrap().view.unwrap();
            assert!(view.message.is_empty(), "{button:?} at {offset}");
            assert_eq!(
                view.message_kind,
                MessageKind::None,
                "{button:?} at {offset}"
            );
            assert_eq!(view.menu, None, "{button:?} at {offset}");
            assert!(!view.ready, "{button:?} at {offset}");
            assert!(view.current.is_none(), "{button:?} at {offset}");
        }
        let view = session
            .frame(Pad::new(button))
            .battle
            .unwrap()
            .view
            .unwrap();
        assert_eq!(view.menu, None);
        assert!(!view.ready);
        assert!(view.current.is_some());
        assert_eq!(
            session.runtime().battle_pending_priority(),
            Some(Priority::Normal)
        );
    }
}

#[test]
fn failed_run_does_not_reenter_ambush_opening() {
    let mut saw_failed_run = false;
    for high in 0..256u32 {
        let Some(mut session) = ambush_session() else {
            return;
        };
        // Complete the ambush opening and its enemy-only round until options are whole.
        for _ in 0..500 {
            let view = session.frame(Pad::NEUTRAL).battle.unwrap().view.unwrap();
            if view.ready && matches!(view.menu, Some(MenuView::Top { width: None, .. })) {
                break;
            }
        }
        // Choose RUN (cursor 2) on the same live battle session with a candidate
        // seed (non-zero low word so `UpdateRNGSeed` does not reseed to `RESEED`).
        session.core_mut().runtime.rng = Lcg41::new((high << 16) | 1);
        for pad in [
            Pad::new(Button::Down),
            Pad::NEUTRAL,
            Pad::new(Button::Down),
            Pad::NEUTRAL,
        ] {
            let _ = session.frame(pad);
        }
        let pre_run = session.frame(Pad::NEUTRAL).battle.unwrap().view.unwrap();
        assert_eq!(pre_run.cursor, 2, "cursor must be on RUN before accepting");
        for pad in [Pad::new(Button::Speak), Pad::NEUTRAL] {
            let _ = session.frame(pad);
        }
        let mut failed_this_seed = false;
        let mut reopened = false;
        for _ in 0..500 {
            let Some(frame) = session.frame(Pad::NEUTRAL).battle else {
                break;
            };
            let view = frame.view.unwrap();
            assert_eq!(
                view.opening_name_width, None,
                "failed RUN must not re-enter Opening"
            );
            assert_eq!(view.opening_transient_width, None);
            if view.message == "Cannot escape!" {
                failed_this_seed = true;
            }
            if failed_this_seed
                && view.ready
                && matches!(view.menu, Some(MenuView::Top { width: None, .. }))
            {
                reopened = true;
                break;
            }
        }
        if failed_this_seed {
            assert!(
                reopened,
                "options must reopen after failed RUN's enemy turn"
            );
            assert_eq!(
                session.runtime().battle_pending_priority(),
                Some(Priority::Normal)
            );
            saw_failed_run = true;
            break;
        }
    }
    assert!(
        saw_failed_run,
        "found a seed producing EscapeFailed on the same ambush session"
    );
}

#[test]
fn fatal_ambush_plays_defeat_and_closes_cleanly() {
    let Some(mut rt) = super::player_tests::runtime() else {
        return;
    };
    // Seat a 1-HP solo Chaz so the two Zoran Bults' ambush round is lethal.
    rt.game
        .set_party([Some(psiv_core::CharId(0)), None, None, None, None]);
    let chaz = rt.game.roster_mut().get_mut(psiv_core::CharId(0)).unwrap();
    chaz.curr_hp = 1;
    rt.frames = 23949;
    let word = psiv_core::battle::HV_SURROGATE
        .wrapping_add(23949)
        .wrapping_sub(0x1900);
    rt.rng = Lcg41::new((u32::from(word) << 16) | 0x9843);
    let timeline = rt.start_battle_timeline(0x8A, rt.battle_party()).unwrap();
    assert_eq!(rt.battle_pending_priority(), Some(Priority::Ambush));
    let mut mode = BattleMode::begin(&rt, timeline, BattleStart::Encounter(0x8A));
    let _ = mode.start_frame(&rt);
    let mut session = Session::new(rt);
    session.core_mut().install_battle(mode);

    let mut saw_defeat = false;
    let mut closed = false;
    for _ in 0..1_000 {
        let frame = session.frame(Pad::NEUTRAL);
        if let Some(battle) = frame.battle
            && let Some(view) = battle.view
        {
            if matches!(
                view.current.map(|beat| beat.beat),
                Some(BattleBeat::End(psiv_core::battle::Outcome::Defeat))
            ) {
                saw_defeat = true;
            }
            if view.close_ready {
                closed = true;
                break;
            }
        } else if session.runtime().game_over() {
            closed = true;
            break;
        }
    }
    assert!(saw_defeat, "lethal ambush must present defeat beat");
    assert!(closed, "lethal ambush must close cleanly to game over");
}

#[test]
fn mounted_battle_skips_priority_roll_and_starts_normal() {
    struct CountingRolls {
        roll: u16,
        draws: usize,
    }
    impl psiv_core::battle::Rolls for CountingRolls {
        fn next_roll(&mut self) -> u16 {
            self.draws += 1;
            self.roll
        }
    }
    let Some(runtime) = super::player_tests::runtime() else {
        return;
    };
    let set = runtime.battles.as_ref().expect("battles enabled");
    let record = set
        .formation_for(BattleStart::Encounter(0x8A))
        .expect("formation 0x8A");
    for roll in [0x0000_u16, 0x003F] {
        let prepared = psiv_core::battle::Battle::prepare(
            record,
            runtime.battle_party(),
            &set.data,
            false,
            true,
        )
        .expect("mounted prepare");
        let mut rolls = CountingRolls { roll, draws: 0 };
        let (battle, events) = prepared.roll(&mut rolls);
        assert_eq!(
            rolls.draws, 0,
            "mounted battles skip priority via Vehicle_Index (ps4.asm:10040-10044) before loc_B62A (ps4.asm:17436)"
        );
        assert_eq!(battle.pending_priority(), Priority::Normal);
        assert!(events.iter().any(|e| matches!(
            e,
            BattleEvent::Started {
                priority: Priority::Normal,
                ..
            }
        )));
    }
}

/// The retail battle-speed table: `12 * (Battle_Speed + 1)`, clamped to
/// `0..=4`. Moved from the bridge with the timing it describes
/// in commit 25701a10.
#[test]
fn battle_speed_uses_the_retail_dwell_table() {
    assert_eq!(
        (0..=4).map(battle_dwell_frames).collect::<Vec<_>>(),
        [12, 24, 36, 48, 60]
    );
    assert_eq!(battle_dwell_frames(99), 60);
}
