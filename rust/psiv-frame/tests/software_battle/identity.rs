use super::*;

fn advance_battle_to_ready(
    session: &mut Session,
    stage: &mut Stage,
    assets: &SandboxPictures,
    formation: u16,
) -> Vec<u8> {
    let start = session.debug_battle(formation);
    let step = stage.observe_battle_frame(assets, session, start);
    assert!(step.updated);
    for _ in 0..120 {
        let frame = session.frame(Pad::NEUTRAL);
        let (step, observed) = stage.observe_battle(assets, session, frame.battle, frame.game_over);
        assert_eq!(step.error, None);
        if observed.stage().view().is_some_and(|view| view.ready) {
            let mut surface = Surface::default();
            observed.stage().draw(&mut surface).unwrap();
            return surface.layer().rgb().to_vec();
        }
    }
    panic!("battle {formation} never reached command-ready");
}

#[test]
fn render_battle_rejects_cursor_clock_and_same_formation_rematch_mismatches_and_allows_fusion() {
    let renderer = sandbox_renderer();

    // 1. Identical fighters, differing cursor:
    //    (a) swapped BattleFrame from another session with cursor=1 vs session cursor=0 is refused;
    //    (b) advancing cursor on the same session without passing frame.battle is refused.
    let (overlay_a, mut session_a) = sandbox_session(true);
    let assets_a = SandboxPictures::new(overlay_a.clone());
    let mut stage_a = Stage::load(&overlay_a, session_a.runtime().dialogue_pack()).unwrap();
    let ready_a = advance_battle_to_ready(&mut session_a, &mut stage_a, &assets_a, 0);

    let (overlay_b, mut session_b) = sandbox_session(true);
    let assets_b = SandboxPictures::new(overlay_b.clone());
    let mut stage_b = Stage::load(&overlay_b, session_b.runtime().dialogue_pack()).unwrap();
    let _ = advance_battle_to_ready(&mut session_b, &mut stage_b, &assets_b, 0);

    let _ = session_a.frame(Pad::NEUTRAL);
    let moved_frame = session_b.frame(Pad::NEUTRAL.with(Button::Down));
    {
        let (_, wrong_cursor_obs) =
            stage_a.observe_battle(&assets_a, &session_a, moved_frame.battle, None);
        assert!(
            matches!(
                renderer.render_battle(&wrong_cursor_obs, FieldDisplay::default()),
                Err(Unsupported::Stage(_))
            ),
            "battle frame with cursor=1 must be refused against session with cursor=0"
        );
    }
    // Positive control: observe a real cursor move on session_b -> renders and pixels differ.
    let moved_frame_2 = session_b.frame(Pad::NEUTRAL);
    {
        let (_, moved_obs) = stage_b.observe_battle(
            &assets_b,
            &session_b,
            moved_frame_2.battle,
            moved_frame_2.game_over,
        );
        // stage_b missed the first moved_frame tick, so continuity refuses it too!
        assert!(matches!(
            renderer.render_battle(&moved_obs, FieldDisplay::default()),
            Err(Unsupported::Stage(_))
        ));
    }

    let (overlay_c, mut session_c) = sandbox_session(true);
    let assets_c = SandboxPictures::new(overlay_c.clone());
    let mut stage_c = Stage::load(&overlay_c, session_c.runtime().dialogue_pack()).unwrap();
    let _ = advance_battle_to_ready(&mut session_c, &mut stage_c, &assets_c, 0);
    let down_frame = session_c.frame(Pad::NEUTRAL.with(Button::Down));
    {
        // Omitting frame.battle after cursor moved must be refused.
        let (_, omitted_obs) = stage_c.observe_battle(&assets_c, &session_c, None, None);
        assert!(matches!(
            renderer.render_battle(&omitted_obs, FieldDisplay::default()),
            Err(Unsupported::Stage(_))
        ));
    }
    {
        let (step, down_obs) = stage_c.observe_battle(
            &assets_c,
            &session_c,
            down_frame.battle,
            down_frame.game_over,
        );
        assert!(step.updated);
        let drawn = renderer
            .render_battle(&down_obs, FieldDisplay::default())
            .expect("observed cursor move renders");
        drawn.covered(FULL).unwrap();
        assert_ne!(drawn.rgb(), ready_a.as_slice());
    }

    // 2. Identical fighters and same cursor, differing clocks (cross-session stage swap).
    let (overlay_early, mut session_early) = sandbox_session(true);
    let assets_early = SandboxPictures::new(overlay_early.clone());
    let mut stage_early =
        Stage::load(&overlay_early, session_early.runtime().dialogue_pack()).unwrap();
    let _ = advance_battle_to_ready(&mut session_early, &mut stage_early, &assets_early, 0);

    let (overlay_late, mut session_late) = sandbox_session(true);
    for _ in 0..10 {
        let _ = session_late.frame(Pad::NEUTRAL);
    }
    let assets_late = SandboxPictures::new(overlay_late.clone());
    let mut stage_late =
        Stage::load(&overlay_late, session_late.runtime().dialogue_pack()).unwrap();
    let _ = advance_battle_to_ready(&mut session_late, &mut stage_late, &assets_late, 0);

    let early_next = session_early.frame(Pad::NEUTRAL);
    {
        let (_, swapped_clock_obs) =
            stage_late.observe_battle(&assets_late, &session_early, early_next.battle, None);
        assert!(
            matches!(
                renderer.render_battle(&swapped_clock_obs, FieldDisplay::default()),
                Err(Unsupported::Stage(_))
            ),
            "stage from a different session clock must be refused even with identical fighters and cursor"
        );
    }

    // 3. Same-formation rematch: dropping Battle 2's start frame is refused; clean rematch draws.
    let (overlay_rm, mut session_rm) = sandbox_session(true);
    let assets_rm = SandboxPictures::new(overlay_rm.clone());
    let mut stage_rm = Stage::load(&overlay_rm, session_rm.runtime().dialogue_pack()).unwrap();
    let _ = advance_battle_to_ready(&mut session_rm, &mut stage_rm, &assets_rm, 0);

    session_rm.abort_battle();
    let _dropped_start = session_rm.debug_battle(0);
    let rematch_cont = session_rm.frame(Pad::NEUTRAL);
    {
        let (_, stale_rematch_obs) = stage_rm.observe_battle(
            &assets_rm,
            &session_rm,
            rematch_cont.battle,
            rematch_cont.game_over,
        );
        assert!(
            matches!(
                renderer.render_battle(&stale_rematch_obs, FieldDisplay::default()),
                Err(Unsupported::Stage(_))
            ),
            "same-formation rematch continuation without observing start must be refused"
        );
    }
    session_rm.abort_battle();
    let clean_start = session_rm.debug_battle(0);
    {
        let (clean_step, clean_obs) =
            stage_rm.observe_battle(&assets_rm, &session_rm, Some(clean_start), None);
        assert!(clean_step.updated);
        let drawn = renderer
            .render_battle(&clean_obs, FieldDisplay::default())
            .expect("clean same-formation rematch renders");
        drawn.covered(FULL).unwrap();
    }

    // 4. Fusion-style enemy replacement (EnemiesFused) must render cleanly even
    //    when view.enemies diverges from runtime.battle_roster().
    let (overlay_fuse, mut session_fuse) = sandbox_session(true);
    let assets_fuse = SandboxPictures::new(overlay_fuse.clone());
    let mut stage_fuse =
        Stage::load(&overlay_fuse, session_fuse.runtime().dialogue_pack()).unwrap();
    let f6 = FighterId::new(6).unwrap();
    let f7 = FighterId::new(7).unwrap();
    let fusion_timeline = BattleTimeline {
        events: vec![BattleEvent::EnemiesFused {
            actor: f6,
            removed: vec![f6, f7],
            fighter: f6,
            enemy_id: 11,
            position: 14,
            name: "Clock Mite".into(),
            hp: 10,
            agility: 5,
        }],
        sounds: Vec::new(),
        animations: Vec::new(),
    };
    let fuse_start = session_fuse.debug_battle_probe(1, fusion_timeline);
    let fuse_step = stage_fuse.observe_battle_frame(&assets_fuse, &session_fuse, fuse_start);
    assert!(fuse_step.updated);
    let mut drew_fused_ready = false;
    for _ in 0..120 {
        let frame = session_fuse.frame(Pad::NEUTRAL);
        let (step, obs) =
            stage_fuse.observe_battle(&assets_fuse, &session_fuse, frame.battle, frame.game_over);
        assert_eq!(step.error, None);
        let drawn = renderer
            .render_battle(&obs, FieldDisplay::default())
            .expect("fused battle renders cleanly across beats and command-ready");
        drawn.covered(FULL).unwrap();
        if obs.stage().view().is_some_and(|view| view.ready) {
            drew_fused_ready = true;
            break;
        }
    }
    assert!(drew_fused_ready, "fused probe must reach command-ready");
}

#[test]
fn render_battle_supports_event_battle_loading_after_plain_event_and_panel_cutscene() {
    let scratch = psiv_testkit::scratch_dir("software-battle-event-load");
    psiv_testkit::editable_copy(&psiv_testkit::sandbox_pack(), scratch.path());
    let formations_path = scratch.join("battle/formations.json");
    let mut formations: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&formations_path).unwrap()).unwrap();
    formations["boss_formation_count"] = serde_json::json!(1);
    formations["boss_formations"] = serde_json::json!([{
        "event_battle_index": 0,
        "ambush_chance": 0,
        "run_chance": 255,
        "can_run": false,
        "drop_rate": 0,
        "drop_item": null,
        "count": 1,
        "count_matches_entries": true,
        "enemies": [{"slot": 1, "enemy_id": 10, "position": 14}]
    }]);
    std::fs::write(
        &formations_path,
        serde_json::to_vec_pretty(&formations).unwrap(),
    )
    .unwrap();

    let overlay = PackOverlay::base(scratch.path());
    let data = GameData::load(scratch.path()).expect("scratch sandbox loads");
    let renderer = Renderer::load(&data, &overlay).expect("scratch renderer loads");
    let files = BattleFiles::load_overlay(&overlay).expect("scratch battle files load");

    for event_id in [0x0042u16, 0x8001u16] {
        let script =
            format!("scene 0x{event_id:04X}\nname \"Event Battle Load\"\nstart_battle 0\nend\n");
        let program = parse_scene_script(&script).expect("event battle script compiles");
        let mut scenes = BTreeMap::new();
        scenes.insert(program.event_id, program);

        let build = || {
            let mut session = Session::start(data.clone())
                .with_mod_scenes(scenes.clone())
                .field()
                .expect("scratch field boots");
            session.enable_battles(&files).expect("battles enable");
            let assets = SandboxPictures::new(overlay.clone());
            let stage = Stage::load(&overlay, session.runtime().dialogue_pack())
                .expect("scratch stage loads");
            let mut animation = FieldAnimation::default();
            let scene = SceneVisuals::default();
            animation.enter_field(&session);
            animation.display.clear();
            (session, assets, stage, animation, scene)
        };

        let (mut session, assets, mut stage, mut animation, mut scene) = build();
        let (mut skip_session, skip_assets, mut skip_stage, mut skip_animation, mut skip_scene) =
            build();

        assert!(session.debug_start_event(event_id));
        assert!(skip_session.debug_start_event(event_id));

        let mut saw_band = false;
        let mut saw_screen = false;
        let mut load_frames = 0usize;
        let mut handed_off = false;
        let mut reached_ready = false;

        for _ in 0..240 {
            animation.begin_tick(&mut scene, Some(session.activity()));
            skip_animation.begin_tick(&mut skip_scene, Some(skip_session.activity()));
            let frame = session.frame(Pad::NEUTRAL);
            let skip_frame = skip_session.frame(Pad::NEUTRAL);
            let _ = animation.observe(&session, &frame);
            let _ = skip_animation.observe(&skip_session, &skip_frame);

            let (step, observed) =
                stage.observe_battle(&assets, &session, frame.battle, frame.game_over);
            let (skip_step, skip_observed) = skip_stage.observe_battle(
                &skip_assets,
                &skip_session,
                skip_frame.battle,
                skip_frame.game_over,
            );
            assert_eq!(step, skip_step);

            if session.runtime().event_battle_entry_band().is_some() {
                saw_band = true;
                assert_eq!(
                    renderer.render_battle(&observed, animation.display),
                    Err(Unsupported::Overlay("a battle's entry band"))
                );
                continue;
            }
            if session.runtime().battle_load_view().is_none()
                && session.runtime().battle_entry_screen().is_some()
            {
                saw_screen = true;
                assert_eq!(
                    renderer.render_battle(&observed, animation.display),
                    Err(Unsupported::Overlay("a battle's entry screen"))
                );
                continue;
            }
            if session.runtime().battle_load_view().is_some() {
                load_frames += 1;
                let drawn = renderer
                    .render_battle(&observed, animation.display)
                    .expect("event battle loading frame renders");
                drawn.covered(FULL).unwrap();
            } else if session.battle_active() {
                if !handed_off {
                    assert_eq!(
                        step.entered, None,
                        "event battle 0x{event_id:04X} must hand off its loaded stage"
                    );
                    handed_off = true;
                }
                let drawn = renderer
                    .render_battle(&observed, animation.display)
                    .expect("event battle active frame renders");
                drawn.covered(FULL).unwrap();
                if observed.stage().view().is_some_and(|view| view.ready) {
                    let skipped = renderer
                        .render_battle(&skip_observed, skip_animation.display)
                        .expect("skipped event battle draws identically");
                    assert_eq!(drawn, skipped);
                    reached_ready = true;
                    break;
                }
            }
        }

        assert!(saw_band, "event 0x{event_id:04X} should run entry bands");
        assert!(
            saw_screen,
            "event 0x{event_id:04X} should run pre-load white screen"
        );
        assert!(
            load_frames >= 14,
            "event 0x{event_id:04X} should render full loading sweep, got {load_frames}"
        );
        assert!(
            handed_off,
            "event 0x{event_id:04X} should hand off to battle"
        );
        assert!(
            reached_ready,
            "event 0x{event_id:04X} should reach command-ready"
        );
    }
}
