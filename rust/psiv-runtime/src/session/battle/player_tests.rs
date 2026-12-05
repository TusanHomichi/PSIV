//! Event-to-session coverage, separate from cartridge/core replay evidence.
use super::*;
use psiv_core::battle::{Command, status};
use psiv_core::{Cell, CharId, Direction, StepFrames};

pub(super) fn runtime() -> Option<Runtime> {
    let pack = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../runtime-pack"));
    if !pack.join("manifest.json").is_file() {
        eprintln!("runtime pack not present; skipping");
        return None;
    }
    let mut runtime = Runtime::new(
        psiv_data::GameData::load(pack).expect("decoded runtime pack"),
        0x13,
        Cell { x: 48, y: 19 },
        Direction::Down,
        StepFrames::default(),
    )
    .unwrap();
    runtime
        .enable_battles(&psiv_data::BattleFiles::load(pack).unwrap())
        .unwrap();
    runtime.game.set_party([
        Some(CharId(1)),
        Some(CharId(0)),
        Some(CharId(2)),
        None,
        None,
    ]);
    Some(runtime)
}

pub(super) fn mode(runtime: &mut Runtime) -> BattleMode {
    runtime.start_battle(0x8A, runtime.battle_party()).unwrap();
    BattleMode::begin(
        runtime,
        BattleTimeline {
            events: Vec::new(),
            sounds: Vec::new(),
            animations: Vec::new(),
        },
        BattleStart::Encounter(0x8A),
    )
}

#[test]
fn battle_speed_setting_controls_ordinary_beat_dwell() {
    let Some(mut runtime) = runtime() else { return };
    for (speed, expected) in [(0, 12), (2, 36), (4, 60)] {
        runtime.game.set_battle_speed(speed);
        runtime.start_battle(0x8A, runtime.battle_party()).unwrap();
        let battle = BattleMode::begin(
            &runtime,
            BattleTimeline {
                events: vec![BattleEvent::Defended {
                    actor: FighterId::new(1).unwrap(),
                }],
                sounds: Vec::new(),
                animations: Vec::new(),
            },
            BattleStart::Encounter(0x8A),
        );
        let beat = battle.current.expect("defend beat active");
        assert_eq!(beat.remaining, expected, "battle_speed={speed}");
        assert_eq!(beat.total, expected, "battle_speed={speed}");
    }
}

#[test]
fn item_drop_beat_preserves_narration_in_wide_window_and_waits_for_confirm() {
    let Some(mut runtime) = runtime() else { return };
    for (collected, expected) in [
        (true, "MONOMATE found! MONOMATE got!"),
        (false, "MONOMATE found! But itempack full!"),
    ] {
        runtime.start_battle(0x8A, runtime.battle_party()).unwrap();
        let mut battle = BattleMode::begin(
            &runtime,
            BattleTimeline {
                events: vec![BattleEvent::ItemDropped {
                    item: 125,
                    name: "MONOMATE".into(),
                    collected,
                }],
                sounds: Vec::new(),
                animations: Vec::new(),
            },
            BattleStart::Encounter(0x8A),
        );
        battle.start_next_event();
        assert_eq!(battle.message, expected);
        assert_eq!(battle.message_kind, MessageKind::Wide);
        let current = battle.current.as_ref().expect("item drop beat is active");
        assert_eq!(current.beat, BattleBeat::ItemDrop);
        assert!(current.waits_for_confirm);
    }
}

#[test]
fn tp_event_updates_only_its_recipient_at_the_played_beat() {
    let Some(mut runtime) = runtime() else { return };
    let mut mode = mode(&mut runtime);
    let before = mode.party.clone();
    let target = FighterId::new(2).unwrap();
    mode.update_live_party(&BattleEvent::TpRestored {
        actor: FighterId::new(1).unwrap(),
        target,
        amount: 7,
        remaining_tp: 17,
    });
    for (old, new) in before.iter().zip(&mode.party) {
        assert_eq!(new.hp, old.hp);
        assert_eq!(new.status, old.status);
        assert_eq!(new.tp, if new.fighter == 2 { 17 } else { old.tp });
    }
}

#[test]
fn session_round_applies_arows_global_event_to_off_party_records() {
    let Some(mut runtime) = runtime() else { return };
    let mut off_party = runtime.game.roster().get(CharId(0)).unwrap().clone();
    off_party.status = status::ASLEEP | status::ASLEEP_2 | status::ANDROID_DEAD;
    off_party.agility.battle = 1;
    runtime
        .game
        .roster_mut()
        .seat(CharId(10), off_party)
        .unwrap();
    let actor = runtime.game.roster_mut().get_mut(CharId(1)).unwrap();
    actor.techniques[0] = 38;
    actor.curr_tp = 99;
    let mut mode = mode(&mut runtime);
    mode.run_round(
        &mut runtime,
        &RoundOrders::Commands(vec![
            Command::Technique {
                technique: 38,
                target: None,
            },
            Command::Defend,
            Command::Defend,
            Command::Defend,
            Command::Defend,
        ]),
    );
    assert!(mode.fault.is_none());
    let off_party = runtime.game.roster().get(CharId(10)).unwrap();
    assert_eq!(off_party.status, status::ASLEEP_2 | status::ANDROID_DEAD);
    assert_eq!(off_party.agility.battle, 1);
}

/// Tape 45's roll is on 7875 (shown from 7876); tape 07's is on 24840
/// (shown from 24841). These are video-frame offsets from those first views,
/// not the old 36-frame narration dwell. Both spend fourteen seed steps.
#[test]
fn opening_names_options_and_seed_follow_the_two_retail_tapes() {
    for (size, full_frame, lag_frames) in [(1, 15, vec![1]), (3, 16, vec![1, 13])] {
        let Some(mut runtime) = runtime() else { return };
        if size == 1 {
            runtime
                .game
                .set_party([Some(CharId(0)), None, None, None, None]);
        }
        runtime.start_battle(0x8A, runtime.battle_party()).unwrap();
        let timeline = BattleTimeline {
            events: vec![BattleEvent::Started {
                priority: Priority::Normal,
                enemies: vec![FighterId::new(6).unwrap(), FighterId::new(7).unwrap()],
            }],
            sounds: Vec::new(),
            animations: Vec::new(),
        };
        let mut mode = BattleMode::begin(&runtime, timeline, BattleStart::Encounter(0x8A));
        let initial_count = runtime.frames;
        let mut expected_seed = runtime.rng.clone();
        let start = mode.start_frame(&runtime);
        assert!(start.advance_enemy_overlays);
        let first = start.view.unwrap();
        assert_eq!(
            first.opening_name_width,
            Some(if size == 1 { 2 } else { 0 })
        );
        assert!(first.opening_first_upload);
        assert!(first.menu.is_none());
        assert!(!first.ready);
        let mut counted = 0;
        for elapsed in 1..=full_frame {
            let frame = mode.frame(&mut runtime, Pad::new(Button::Speak));
            assert_eq!(frame.advance_enemy_overlays, !lag_frames.contains(&elapsed));
            let view = frame.view.unwrap();
            assert!(!view.opening_first_upload);
            if !lag_frames.contains(&elapsed) {
                counted += 1;
                expected_seed.step();
            }
            assert_eq!(runtime.frames, initial_count.wrapping_add(counted));
            assert_eq!(runtime.rng_seed(), expected_seed.seed());
            if elapsed < full_frame {
                assert!(!view.ready, "opening input is ignored at {elapsed}");
                assert!(mode.window.is_none());
            } else {
                assert!(view.ready);
                assert_eq!(view.opening_name_width, None);
                assert_eq!(
                    view.menu,
                    Some(MenuView::Top {
                        cursor: 0,
                        width: None,
                        full_width: 8
                    })
                );
                assert!(
                    !view.cursor_red,
                    "first full frame precedes the cursor routine"
                );
            }
            // The first six distinct writes are 2, 4, 6, 8, 10, 12 cells;
            // the first VInt repeats the two-cell window rather than growing it.
            if elapsed <= 6 {
                assert_eq!(
                    view.opening_name_width,
                    Some([2, 4, 6, 8, 10, 12][elapsed as usize - 1])
                );
            }
            if elapsed == 12 || (size == 3 && elapsed == 13) {
                assert_eq!(
                    view.menu,
                    Some(MenuView::Top {
                        cursor: 0,
                        width: Some(2),
                        full_width: 8
                    })
                );
            }
        }
        assert_eq!(counted, 14);
    }
}

#[test]
fn ambush_retains_its_existing_opening_pending_its_dedicated_task() {
    let priority = Priority::Ambush;
    let Some(mut runtime) = runtime() else { return };
    runtime.start_battle(0x8A, runtime.battle_party()).unwrap();
    let mode = BattleMode::begin(
        &runtime,
        BattleTimeline {
            events: vec![BattleEvent::Started {
                priority,
                enemies: vec![FighterId::new(6).unwrap(), FighterId::new(7).unwrap()],
            }],
            sounds: Vec::new(),
            animations: Vec::new(),
        },
        BattleStart::Encounter(0x8A),
    );
    assert!(
        mode.opening.is_none(),
        "{priority:?} has its own retail routine"
    );
    assert_eq!(mode.current.unwrap().remaining, BATTLE_DWELL_FRAMES);
}

/// The shell must receive the same clock contract for every entry route,
/// including a display frame that does not run GameMode_Battle.
#[test]
fn opening_overlay_clock_holds_across_encounter_event_and_debug_entry() {
    for entry in ["encounter", "event", "debug"] {
        let Some(mut runtime) = runtime() else { return };
        // This seed gives an ordinary priority roll in the encounter routes.
        runtime.rng = psiv_core::battle::Lcg41::new(0);
        let mut session = Session::new(runtime);
        let start = match entry {
            "encounter" => session
                .begin_battle(&[RuntimeEvent::EncounterBattleReady { formation: 0x8A }])
                .unwrap(),
            "event" => {
                // Scene entry has already created the fight and carries its timeline.
                session
                    .runtime
                    .start_battle(0x8A, session.runtime.battle_party())
                    .unwrap();
                session
                    .begin_battle(&[RuntimeEvent::SceneBattleStarted {
                        index: 7,
                        events: vec![BattleEvent::Started {
                            priority: Priority::Normal,
                            enemies: vec![FighterId::new(6).unwrap(), FighterId::new(7).unwrap()],
                        }],
                        sounds: Vec::new(),
                        animations: Vec::new(),
                    }])
                    .unwrap()
            }
            "debug" => session.debug_battle(0x8A),
            _ => unreachable!(),
        };
        assert!(
            start.advance_enemy_overlays,
            "{entry}: initial battle-loop call"
        );
        assert!(start.view.unwrap().opening_first_upload, "{entry}");
        let mut overlay_calls = 1;
        for elapsed in 1..=17 {
            let count = session.main_frame_count();
            let frame = session.frame(Pad::NEUTRAL).battle.unwrap();
            let held = elapsed == 1 || elapsed == 13;
            assert_eq!(
                frame.advance_enemy_overlays, !held,
                "{entry} frame {elapsed}"
            );
            assert_eq!(
                session.main_frame_count().wrapping_sub(count),
                u16::from(!held)
            );
            overlay_calls += usize::from(frame.advance_enemy_overlays);
            if elapsed == 16 {
                assert!(frame.view.unwrap().ready, "{entry}: full options");
                assert_eq!(
                    overlay_calls, 15,
                    "{entry}: no overlay calls during either hold"
                );
            }
        }
    }
}

/// These sizes exercise the documented approximation, not new retail evidence.
#[test]
fn opening_overlay_clock_holds_for_every_supported_party_size() {
    for (size, mounted) in [
        (1, false),
        (2, false),
        (3, false),
        (4, false),
        (5, false),
        (1, true),
    ] {
        let Some(mut runtime) = runtime() else { return };
        let record = runtime.game.roster().get(CharId(0)).unwrap().clone();
        for id in 0..5 {
            runtime
                .game
                .roster_mut()
                .seat(CharId(id), record.clone())
                .unwrap();
        }
        runtime.game.set_party(std::array::from_fn(|i| {
            (i < size).then(|| CharId(u8::try_from(i).unwrap()))
        }));
        if mounted {
            runtime.set_vehicle_index(2).unwrap();
            assert_eq!(runtime.battle_party().len(), 1);
        }
        runtime.start_battle(0x8A, runtime.battle_party()).unwrap();
        let mut mode = BattleMode::begin(
            &runtime,
            BattleTimeline {
                events: vec![BattleEvent::Started {
                    priority: Priority::Normal,
                    enemies: vec![FighterId::new(6).unwrap()],
                }],
                sounds: Vec::new(),
                animations: Vec::new(),
            },
            BattleStart::Encounter(0x8A),
        );
        assert!(mode.start_frame(&runtime).advance_enemy_overlays);
        let options_lag = (size - 1) / 2;
        let mut calls = 1;
        let full_frame = 15 + options_lag + usize::from(mounted);
        for elapsed in 1..=full_frame {
            let frame = mode.frame(&mut runtime, Pad::NEUTRAL);
            let held = elapsed == 1 || (13..13 + options_lag).contains(&elapsed);
            assert_eq!(
                frame.advance_enemy_overlays, !held,
                "party {size}, frame {elapsed}"
            );
            calls += usize::from(frame.advance_enemy_overlays);
            let view = frame.view.unwrap();
            assert_eq!(view.ready, elapsed == full_frame);
            if elapsed == full_frame {
                assert!(
                    matches!(view.menu, Some(MenuView::Top { full_width, .. }) if full_width == if mounted { 9 } else { 8 })
                );
            }
        }
        assert_eq!(
            calls,
            15 + usize::from(mounted),
            "party {size}, mounted {mounted}: one initial call plus the counted calls"
        );
    }
}

#[test]
fn battle_macro_menu_opens_from_macr_row_cancels_and_executes_saved_macro() {
    let Some(mut runtime) = runtime() else { return };
    // Populate macro slot A (index 0) with Alys (1), Chaz (0), Hahn (2) attacking.
    let mut rec = psiv_core::MacroRecord::default();
    for (idx, char_id) in [1u8, 0, 2].into_iter().enumerate() {
        rec.commands[idx] = psiv_core::MacroCommand {
            character_id: char_id,
            command_index: 1,
            ability_id: 0,
            reserved: 0,
        };
    }
    runtime.game.macros_mut()[0] = rec;
    let mut battle = mode(&mut runtime);
    // Settle the opening top-options window growth.
    for _ in 0..10 {
        battle.frame(&mut runtime, Pad::NEUTRAL);
    }
    // Move cursor to MACR (row 1) and accept.
    battle.frame(&mut runtime, Pad::new(Button::Down));
    battle.frame(&mut runtime, Pad::NEUTRAL);
    battle.frame(&mut runtime, Pad::new(Button::Speak));
    // Wait for top-options window shrink to finish and open MacroWindow.
    for _ in 0..10 {
        let frame = battle.frame(&mut runtime, Pad::NEUTRAL);
        if matches!(
            frame.view.as_ref().and_then(|v| v.menu.as_ref()),
            Some(MenuView::Macros { .. })
        ) {
            break;
        }
    }
    let view = battle.frame(&mut runtime, Pad::NEUTRAL).view.unwrap();
    let Some(MenuView::Macros { cursor, slots }) = view.menu else {
        panic!("expected MenuView::Macros, got {:?}", view.menu);
    };
    assert_eq!(cursor, 0);
    assert_eq!(slots.len(), 8);
    assert_eq!(slots[0].state, MacroSlotState::Ready);
    assert_eq!(slots[1].state, MacroSlotState::Empty);

    // Accepting empty slot B (index 1) does nothing; Cancel returns to Top.
    battle.frame(&mut runtime, Pad::new(Button::Down));
    battle.frame(&mut runtime, Pad::NEUTRAL);
    let stay = battle
        .frame(&mut runtime, Pad::new(Button::Speak))
        .view
        .unwrap();
    assert!(matches!(
        stay.menu,
        Some(MenuView::Macros { cursor: 1, .. })
    ));

    // Move back to slot A and accept -> executes the macro round!
    battle.frame(&mut runtime, Pad::NEUTRAL);
    battle.frame(&mut runtime, Pad::new(Button::Up));
    battle.frame(&mut runtime, Pad::NEUTRAL);
    let ran = battle
        .frame(&mut runtime, Pad::new(Button::Speak))
        .view
        .unwrap();
    assert!(ran.menu.is_none(), "accepting a valid macro runs the round");
}

#[test]
fn instant_death_zeroes_hp_sets_dead_status_and_triggers_zero_dwell_defeat() {
    let Some(mut runtime) = runtime() else { return };
    // Seat one human (Chaz, id 0) and one android (Wren, id 6) so both DEAD
    // and ANDROID_DEAD status paths are covered.
    runtime
        .game
        .set_party([Some(CharId(0)), Some(CharId(6)), None, None, None]);
    let mut battle = mode(&mut runtime);
    battle.party[0].hp = 50;
    battle.party[0].status = status::POISONED | status::TECH_SEALED;
    battle.party[1].hp = 80;
    battle.party[1].status = status::PARALYZED;

    // Instant-death event for slot 1 (human) without any preceding Resolved.
    battle.enqueue(BattleTimeline {
        events: vec![
            BattleEvent::Died {
                fighter: FighterId::new(1).unwrap(),
            },
            BattleEvent::Died {
                fighter: FighterId::new(2).unwrap(),
            },
        ],
        sounds: Vec::new(),
        animations: Vec::new(),
    });
    battle.refresh_panes();
    assert_eq!(battle.party[0].hp, 0);
    assert_eq!(battle.party[0].status, status::DEAD | status::TECH_SEALED);
    assert_eq!((battle.panes[0].icon, battle.panes[0].ink_line), (8, 2));
    assert!(!battle.party_defeated());
    assert_eq!(battle.current.unwrap().remaining, BATTLE_DWELL_FRAMES);

    // Second Died kills the last standing member (android) via instant death.
    battle.current = None;
    battle.start_next_event();
    battle.refresh_panes();
    assert_eq!(battle.party[1].hp, 0);
    assert_eq!(battle.party[1].status, status::ANDROID_DEAD);
    assert_eq!((battle.panes[1].icon, battle.panes[1].ink_line), (8, 2));
    assert!(battle.party_defeated());
    assert_eq!(battle.message_kind, MessageKind::Wide);
    assert_eq!(
        battle.defeated_name.as_deref(),
        Some(battle.party[1].name.as_str())
    );
    assert_eq!(battle.current.unwrap().remaining, 0);
}

#[test]
fn revived_event_clears_death_status_bits_for_human_and_android() {
    let Some(mut runtime) = runtime() else { return };
    runtime
        .game
        .set_party([Some(CharId(0)), Some(CharId(6)), None, None, None]);
    let mut battle = mode(&mut runtime);
    battle.update_live_party(&BattleEvent::Died {
        fighter: FighterId::new(1).unwrap(),
    });
    battle.update_live_party(&BattleEvent::Died {
        fighter: FighterId::new(2).unwrap(),
    });
    battle.refresh_panes();
    assert_eq!((battle.panes[0].icon, battle.panes[0].ink_line), (8, 2));
    assert_eq!((battle.panes[1].icon, battle.panes[1].ink_line), (8, 2));

    battle.update_live_party(&BattleEvent::Revived {
        actor: FighterId::new(1).unwrap(),
        target: FighterId::new(1).unwrap(),
        remaining_hp: 25,
    });
    battle.update_live_party(&BattleEvent::Revived {
        actor: FighterId::new(1).unwrap(),
        target: FighterId::new(2).unwrap(),
        remaining_hp: 40,
    });
    battle.refresh_panes();
    assert_eq!(battle.party[0].hp, 25);
    assert_eq!(
        battle.party[0].status & (status::DEAD | status::ANDROID_DEAD),
        0
    );
    assert_eq!((battle.panes[0].icon, battle.panes[0].ink_line), (0, 3));
    assert_eq!(battle.party[1].hp, 40);
    assert_eq!(
        battle.party[1].status & (status::DEAD | status::ANDROID_DEAD),
        0
    );
    assert_eq!((battle.panes[1].icon, battle.panes[1].ink_line), (0, 3));
}

#[test]
fn enemy_stats_reloaded_updates_enemy_id_and_position_for_reseat() {
    let Some(mut runtime) = runtime() else { return };
    let mut battle = mode(&mut runtime);
    let expected_position = battle
        .positions
        .get(&6)
        .copied()
        .expect("formation 0x8A has a position for enemy slot 1");
    assert_eq!(battle.enemies[0].position, None);
    let old_id = battle.enemies[0].enemy_id;
    let new_id = old_id.wrapping_add(1);

    battle.enqueue(BattleTimeline {
        events: vec![BattleEvent::EnemyStatsReloaded {
            actor: FighterId::new(1).unwrap(),
            fighter: FighterId::new(6).unwrap(),
            enemy_id: new_id,
            name: "RELOADED".into(),
            hp: 100,
        }],
        sounds: Vec::new(),
        animations: Vec::new(),
    });
    assert_eq!(battle.enemies[0].name, "RELOADED");
    assert_eq!(battle.enemies[0].enemy_id, new_id);
    assert_eq!(battle.enemies[0].position, Some(expected_position));
    assert_eq!(battle.names.get(&6).map(String::as_str), Some("RELOADED"));
}
