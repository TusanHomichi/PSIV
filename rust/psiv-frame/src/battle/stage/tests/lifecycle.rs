use super::super::session::SessionSnapshot;
use super::*;

#[test]
fn session_snapshot_load_handoff_repeat_draw_and_close_restart() {
    let assets = SyntheticPictures::new(false);
    let mut stage = synthetic_stage();
    let enemy = FighterId::new(6).unwrap();
    let start = BattleStart::Encounter(1);
    let load1 = BattleLoadView::new(start, 10, &[enemy]);
    let load2 = BattleLoadView::new(start, 14, &[enemy]);
    assert_eq!(stage.driver(None), BattleDriver::Field);
    assert!(!stage.drawable());

    // First entry load opens the battle viewport and seeds overlay clocks.
    let step = stage.observe_snapshot(
        &assets,
        SessionSnapshot {
            load: Some(load1),
            ..SessionSnapshot::default()
        },
        None,
        None,
        |load| {
            Ok(synthetic_setup(
                Some(0),
                None,
                load.enemy_animation_phase_ticks,
            ))
        },
        |_| unreachable!("load does not invoke direct start setup"),
    );
    assert_eq!(step.entered, Some(BattleEntered::Loading));
    assert!(step.updated);
    assert!(!step.closed);
    assert!(step.error.is_none());
    assert!(stage.loading());
    assert!(stage.drawable());
    assert_eq!(stage.driver(None), BattleDriver::Loading);
    assert_eq!(stage.overlay_clocks(), [(1, 1)]);

    // Second load frame for the same start updates without rebuilding or re-entering.
    let step = stage.observe_snapshot(
        &assets,
        SessionSnapshot {
            load: Some(load2),
            ..SessionSnapshot::default()
        },
        None,
        None,
        |_| panic!("subsequent load frames must not rebuild"),
        |_| unreachable!(),
    );
    assert_eq!(step.entered, None);
    assert!(step.updated);
    assert_eq!(stage.overlay_clocks(), [(1, 1)]);

    // Exact repeat draw during loading leaves pixels identical and clocks parked.
    let (mut first, mut second) = (Surface::default(), Surface::default());
    stage.draw(&mut first).unwrap();
    stage.draw(&mut second).unwrap();
    assert_eq!(first.rgba(), second.rgba());
    assert_eq!(stage.overlay_clocks(), [(1, 1)]);

    // Roll frame hands off the loaded stage without re-entering or rebuilding.
    let mut opening = synthetic_view(true);
    opening.sounds = vec![0x81, 0x82];
    let step = stage.observe_snapshot(
        &assets,
        SessionSnapshot::default(),
        Some(BattleFrame {
            view: Some(opening),
            advance_enemy_overlays: true,
            started: Some(start),
            fault: None,
        }),
        None,
        |_| unreachable!(),
        |_| panic!("handoff must keep the already-loaded stage"),
    );
    assert_eq!(step.entered, None);
    assert_eq!(step.sounds, vec![0x81, 0x82]);
    assert!(step.updated);
    assert!(!step.closed);
    assert!(!stage.loading());
    assert!(stage.drawable());
    assert_eq!(stage.overlay_clocks(), [(1, 0)]);

    // Upload hold (advance_enemy_overlays = false) keeps clocks and pixels identical.
    let step = stage.observe_snapshot(
        &assets,
        SessionSnapshot::default(),
        Some(sample_frame(synthetic_view(true), false)),
        None,
        |_| unreachable!(),
        |_| unreachable!(),
    );
    assert!(step.updated);
    assert_eq!(stage.overlay_clocks(), [(1, 0)]);
    stage.draw(&mut first).unwrap();
    stage.draw(&mut second).unwrap();
    assert_eq!(first.rgba(), second.rgba());
    assert_eq!(pixel(&first, 72, 112), cram_rgba(FRAME1_WORD));

    // Negative control: one advancing battle loop changes the enemy overlay pixel.
    let step = stage.observe_snapshot(
        &assets,
        SessionSnapshot::default(),
        Some(sample_frame(synthetic_view(true), true)),
        None,
        |_| unreachable!(),
        |_| unreachable!(),
    );
    assert!(step.updated);
    assert_eq!(stage.overlay_clocks(), [(0, 1)]);
    stage.draw(&mut second).unwrap();
    assert_ne!(first.rgba(), second.rgba());
    assert_eq!(pixel(&second, 72, 112), cram_rgba(FRAME0_WORD));

    // Normal close (close_ready && !game_over) forwards sounds, closes and resets.
    let mut closing = synthetic_view(true);
    closing.close_ready = true;
    closing.sounds = vec![0x99];
    let step = stage.observe_snapshot(
        &assets,
        SessionSnapshot::default(),
        Some(sample_frame(closing, false)),
        None,
        |_| unreachable!(),
        |_| unreachable!(),
    );
    assert!(step.closed);
    assert!(!step.updated);
    assert_eq!(step.sounds, vec![0x99]);
    assert!(!stage.active());
    assert!(!stage.drawable());
    assert_eq!(stage.driver(None), BattleDriver::Field);
    assert!(stage.draw(&mut second).is_err());
    assert!(second.rgba().iter().all(|&b| b == 0));

    // Restart on the same presenter with a direct start (no load phase):
    // enters cleanly with fresh clocks and a different background.
    let restart = BattleStart::Encounter(2);
    let step = stage.observe_snapshot(
        &assets,
        SessionSnapshot::default(),
        Some(BattleFrame {
            view: Some(synthetic_view(true)),
            advance_enemy_overlays: false,
            started: Some(restart),
            fault: None,
        }),
        None,
        |_| unreachable!(),
        |_| Ok(synthetic_setup(Some(1), None, 0)),
    );
    assert_eq!(step.entered, Some(BattleEntered::Start(restart)));
    assert!(step.updated);
    assert!(!step.closed);
    assert_eq!(stage.overlay_clocks(), [(0, 0)]);
    stage.draw(&mut second).unwrap();
    assert_eq!(pixel(&second, 0, 0), cram_rgba(BG1_WORD));
}

#[test]
fn missing_load_abandoned_load_and_start_failure_decisions() {
    let assets = SyntheticPictures::new(false);
    let mut stage = synthetic_stage();
    let enemy = FighterId::new(6).unwrap();
    let load = BattleLoadView::new(BattleStart::Encounter(1), 14, &[enemy]);

    // Missing battle pack on first load reports error without activating stage.
    let step = stage.observe_load_with(&assets, load, || {
        Err("battle load started with no battle pack".into())
    });
    assert!(step.error.is_some());
    assert!(!step.closed);
    assert!(!stage.active());
    assert!(!stage.drawable());

    // Enter load, then simulate load disappearing with no battle frame (abandoned load).
    let step = stage.observe_load_with(&assets, load, || {
        Ok(synthetic_setup(
            Some(0),
            None,
            load.enemy_animation_phase_ticks,
        ))
    });
    assert_eq!(step.entered, Some(BattleEntered::Loading));
    assert!(stage.loading());
    let mut surface = Surface::default();
    stage.draw(&mut surface).unwrap();

    let step = stage.observe_snapshot(
        &assets,
        SessionSnapshot::default(),
        None,
        None,
        |_| unreachable!(),
        |_| unreachable!(),
    );
    assert!(step.closed);
    assert!(!stage.active());
    assert!(!stage.loading());
    assert!(!stage.drawable());
    assert!(stage.draw(&mut surface).is_err());
    assert!(surface.rgba().iter().all(|&b| b == 0));

    // Fault-only BattleFrame during an active load clears the stale load and reports the fault.
    let step = stage.observe_load_with(&assets, load, || {
        Ok(synthetic_setup(
            Some(0),
            None,
            load.enemy_animation_phase_ticks,
        ))
    });
    assert!(step.entered.is_some());
    let step = stage.observe_battle_with(
        &assets,
        false,
        BattleFrame {
            fault: Some("encounter failed to start".into()),
            ..BattleFrame::default()
        },
        |_| unreachable!(),
    );
    assert_eq!(step.fault.as_deref(), Some("encounter failed to start"));
    assert!(step.closed);
    assert!(!step.abort_battle);
    assert!(!stage.active());

    // Direct start failure requests abort without clobbering error via observe.
    let step = stage.observe_battle_with(
        &assets,
        false,
        BattleFrame {
            view: Some(synthetic_view(true)),
            started: Some(BattleStart::Encounter(0x99)),
            ..BattleFrame::default()
        },
        |_| Err("unknown formation 0x099".into()),
    );
    assert!(step.abort_battle);
    assert!(!step.closed);
    assert_eq!(step.error.as_deref(), Some("unknown formation 0x099"));
    assert!(!stage.active());

    // Start failure replacing an active load also closes the active battle viewport.
    let _ = stage.observe_load_with(&assets, load, || {
        Ok(synthetic_setup(
            Some(0),
            None,
            load.enemy_animation_phase_ticks,
        ))
    });
    assert!(stage.active());
    let step = stage.observe_battle_with(
        &assets,
        false,
        BattleFrame {
            view: Some(synthetic_view(true)),
            started: Some(BattleStart::EventBattle(7)),
            ..BattleFrame::default()
        },
        |_| Err("missing boss art".into()),
    );
    assert!(step.abort_battle);
    assert!(step.closed);
    assert_eq!(step.error.as_deref(), Some("missing boss art"));
    assert!(!stage.active());

    // Battle view arriving with no active stage (missed start) fails cleanly.
    let step = stage.observe_battle_with(
        &assets,
        false,
        sample_frame(synthetic_view(true), false),
        |_| unreachable!(),
    );
    assert!(!step.abort_battle);
    assert!(!step.updated);
    assert_eq!(step.error.as_deref(), Some("no prepared battle"));
    assert!(!stage.drawable());
}

#[test]
fn defeat_holds_last_page_for_game_over_until_title_restore() {
    let assets = SyntheticPictures::new(false);
    let mut stage = synthetic_stage();
    stage
        .begin(&assets, &synthetic_setup(Some(0), None, 0))
        .unwrap();

    // Defeat close frame keeps the final page active and drawable under game-over fade.
    let mut defeat = synthetic_view(true);
    defeat.close_ready = true;
    let step = stage.observe_snapshot(
        &assets,
        SessionSnapshot {
            game_over_active: true,
            defeated: true,
            ..SessionSnapshot::default()
        },
        Some(sample_frame(defeat, false)),
        Some(psiv_runtime::GameOverFrame {
            frames: 0,
            title_restored: false,
        }),
        |_| unreachable!(),
        |_| unreachable!(),
    );
    assert!(!step.closed);
    assert!(step.updated);
    assert!(stage.active());
    assert!(stage.drawable());
    assert!(stage.holding_game_over());
    assert_eq!(stage.driver(None), BattleDriver::GameOverHold);

    let (mut held, mut repeat) = (Surface::default(), Surface::default());
    stage.draw(&mut held).unwrap();
    assert_eq!(pixel(&held, 72, 112), cram_rgba(FRAME0_WORD));

    // Mid-fade game-over frames preserve the exact defeated picture without advancing clocks.
    let step = stage.observe_snapshot(
        &assets,
        SessionSnapshot {
            game_over_active: true,
            defeated: true,
            ..SessionSnapshot::default()
        },
        None,
        Some(psiv_runtime::GameOverFrame {
            frames: 12,
            title_restored: false,
        }),
        |_| unreachable!(),
        |_| unreachable!(),
    );
    assert!(!step.closed);
    assert!(!step.updated);
    assert!(stage.holding_game_over());
    stage.draw(&mut repeat).unwrap();
    assert_eq!(held.rgba(), repeat.rgba());

    // Negative control: advance_fixture must not move overlay clocks during a game-over hold.
    let fixture_step = stage.advance_fixture(&assets);
    assert!(!fixture_step.updated);
    assert_eq!(stage.overlay_clocks(), [(0, 0)]);

    // Final game-over frame restores the title and tears down the held stage.
    let step = stage.observe_snapshot(
        &assets,
        SessionSnapshot {
            in_title: true,
            ..SessionSnapshot::default()
        },
        None,
        Some(psiv_runtime::GameOverFrame {
            frames: 64,
            title_restored: true,
        }),
        |_| unreachable!(),
        |_| unreachable!(),
    );
    assert!(step.closed);
    assert!(!stage.active());
    assert!(!stage.drawable());
    assert!(!stage.holding_game_over());
    assert!(stage.draw(&mut repeat).is_err());
    assert!(repeat.rgba().iter().all(|&b| b == 0));
}

#[test]
fn fixture_advance_moves_overlay_clock_while_repeat_draw_stays_exact() {
    let assets = SyntheticPictures::new(false);
    let mut stage = synthetic_stage();
    stage
        .begin(&assets, &synthetic_setup(Some(0), None, 0))
        .unwrap();
    stage
        .observe(
            &assets,
            crate::battle::setup::fixture_frame(synthetic_view(true)),
        )
        .unwrap();
    assert_eq!(stage.driver(None), BattleDriver::Fixture);
    assert_eq!(stage.overlay_clocks(), [(0, 0)]);

    let (mut first, mut second) = (Surface::default(), Surface::default());
    stage.draw(&mut first).unwrap();
    stage.draw(&mut second).unwrap();
    assert_eq!(first.rgba(), second.rgba());
    assert_eq!(stage.overlay_clocks(), [(0, 0)]);
    assert_eq!(pixel(&first, 72, 112), cram_rgba(FRAME0_WORD));

    // One fixture tick underflows (0, 0) -> (1, 1) and changes rendered pixels.
    assert!(stage.advance_fixture(&assets).updated);
    assert_eq!(stage.overlay_clocks(), [(1, 1)]);
    stage.draw(&mut second).unwrap();
    assert_ne!(first.rgba(), second.rgba());
    assert_eq!(pixel(&second, 72, 112), cram_rgba(FRAME1_WORD));
    assert_eq!(
        BattleEntered::Start(BattleStart::Encounter(0x8a)).label(),
        "formation 0x08a"
    );
    assert_eq!(
        BattleEntered::Start(BattleStart::EventBattle(7)).label(),
        "boss event 7"
    );
    assert_eq!(BattleEntered::Loading.label(), "loading");
}

#[test]
fn restarted_load_for_same_formation_rebuilds_stage() {
    let assets = SyntheticPictures::new(false);
    let mut stage = synthetic_stage();
    let enemy = FighterId::new(6).unwrap();
    let start = BattleStart::Encounter(1);
    let settled = BattleLoadView::new(start, 14, &[enemy]);
    let restarted = BattleLoadView::new(start, 0, &[enemy]);

    let first = stage.observe_load_with(&assets, settled, || {
        Ok(synthetic_setup(
            Some(0),
            None,
            settled.enemy_animation_phase_ticks,
        ))
    });
    assert_eq!(first.entered, Some(BattleEntered::Loading));
    assert!(first.updated);

    let mut rebuilt = false;
    let second = stage.observe_load_with(&assets, restarted, || {
        rebuilt = true;
        Ok(synthetic_setup(
            Some(1),
            None,
            restarted.enemy_animation_phase_ticks,
        ))
    });
    assert!(
        rebuilt,
        "restarted load sweep (foreground_rows 14 -> 0) must rebuild even for the same formation"
    );
    assert_eq!(second.entered, Some(BattleEntered::Loading));
    assert!(second.updated);
    assert_eq!(stage.loading_view(), Some(restarted));
}
