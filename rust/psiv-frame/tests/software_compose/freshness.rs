use super::*;

#[test]
fn emitted_and_synthetic_frames_cannot_substitute_for_each_other() {
    let scratch = build_synthetic_pack(false);
    let (overlay, assets, mut session, _, _, mut state) =
        load_host(scratch.path(), false, BTreeMap::new());
    let _ = state.enter_field(&session);
    let token = state.begin_tick(Some(session.activity()));
    let frame = session.frame(Pad::NEUTRAL);
    assert_eq!(frame.session_stamp(), Some(session.state_stamp()));
    let result = state.observe_synthetic_frame(token, &session, frame, &assets);
    assert!(!result.errors.is_empty());
    assert!(!state.is_synced_with(&session));
    let token = state.begin_tick(Some(session.activity()));
    let frame = RuntimeFrame::default();
    assert_eq!(frame.session_stamp(), None);
    let result = state.observe_frame(token, &session, frame, &assets);
    assert!(!result.errors.is_empty());
    assert!(!state.is_synced_with(&session));
    let result = state.reload_pack(&session, false, &overlay, Stage::default());
    assert!(result.errors.is_empty());
    assert!(state.is_synced_with(&session));
}

#[test]
fn frames_are_bound_to_the_session_at_emission() {
    let scratch = build_synthetic_pack(false);
    let (overlay, assets, mut session, renderer, mut caches, mut state) =
        load_host(scratch.path(), false, BTreeMap::new());
    let (_, _, mut other, _, _, _) = load_host(scratch.path(), false, BTreeMap::new());
    let _ = state.enter_field(&session);
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
        let _ = other.frame(Pad::NEUTRAL);
    }

    let token = state.begin_tick(Some(session.activity()));
    let earlier = session.frame(Pad::NEUTRAL);
    assert!(session.open_camp_menu());
    let failure = state.observe_frame(token, &session, earlier, &assets);
    assert!(
        !failure.errors.is_empty(),
        "a mutation followed frame emission"
    );
    assert!(!state.is_synced_with(&session));
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default()
        ),
        Err(Unsupported::Stage(_))
    ));

    let token = state.begin_tick(Some(session.activity()));
    let foreign = other.frame(Pad::NEUTRAL);
    assert!(
        !state
            .observe_frame(token, &session, foreign, &assets)
            .errors
            .is_empty()
    );
    assert!(!state.is_synced_with(&session));
    let token = state.begin_tick(Some(session.activity()));
    assert!(
        !state
            .observe_frame(token, &session, RuntimeFrame::default(), &assets)
            .errors
            .is_empty()
    );
    assert!(!state.is_synced_with(&session));
}

#[test]
fn normal_steps_cannot_carry_visible_planes_across_sessions() {
    let scratch = build_synthetic_pack(false);
    let (overlay, assets, mut first, _, _, mut state) =
        load_host(scratch.path(), false, BTreeMap::new());
    let (_, _, mut next, _, _, _) = load_host(scratch.path(), false, BTreeMap::new());
    let _ = state.enter_field(&first);
    for _ in 0..20 {
        let _ = state.step(&mut first, Pad::NEUTRAL, &assets);
        let _ = next.frame(Pad::NEUTRAL);
    }
    send_scene_ops(
        &mut state,
        &first,
        &assets,
        vec![SceneOp::PanelCreate(1), SceneOp::DmaPlanes],
    );
    assert_eq!(state.panels().visible(), &[1]);
    let before = next.state_stamp();
    let failure = state.step(&mut next, Pad::NEUTRAL, &assets);
    assert!(!failure.errors.is_empty());
    assert_eq!(next.state_stamp(), before);
    assert!(!state.is_synced_with(&next));
    let token = state.begin_tick(Some(next.activity()));
    let frame = next.frame(Pad::NEUTRAL);
    let failure = state.observe_frame(token, &next, frame, &assets);
    assert!(!failure.errors.is_empty());
    assert!(!state.is_synced_with(&next));

    let _ = state.reload_pack(&next, false, &overlay, Stage::default());
    assert!(state.panels().visible().is_empty());
    let _ = state.step(&mut next, Pad::NEUTRAL, &assets);
    assert!(state.is_synced_with(&next));
    assert!(!state.is_synced_with(&first));
}

#[test]
fn opening_camp_or_system_immediately_after_abort_releases_the_old_stage() {
    let scratch = build_synthetic_pack(false);
    for button in [Button::Camp, Button::Start] {
        let (overlay, assets, mut session, renderer, mut caches, mut state) =
            load_host(scratch.path(), true, BTreeMap::new());
        let _ = state.enter_field(&session);
        for _ in 0..20 {
            let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
        }
        let start = session.debug_battle(0);
        assert_eq!(start.fault, None);
        let _ = state.observe_battle_frame(&assets, &session, start);
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
        assert!(session.battle_active() && state.stage().active());
        session.abort_battle();
        assert_eq!(
            state.driver(Some(&session)),
            psiv_frame::battle::stage::BattleDriver::Field
        );
        let effects = state.step(&mut session, Pad::new(button), &assets);
        assert!(session.camp_view().is_some(), "{button:?} opens a menu");
        assert!(effects.battle.closed);
        assert!(!state.stage().active());
        assert!(effects.field_sampled);
        assert_eq!(state.last_observed_mode(), Some(FrameMode::Camp));
        renderer
            .compose_frame(
                &state,
                &mut caches,
                &session,
                &overlay,
                RenderOptions::default(),
            )
            .expect("the menu must replace the dismissed battle");
    }
}

#[test]
fn unobserved_menu_reload_and_direct_mutations_are_refused() {
    let scratch = build_synthetic_pack(false);
    let script = "\
scene 0x9030\n\
wait 4\n\
end\n";
    let mut mods = BTreeMap::new();
    mods.insert(0x9030, parse_scene_script(script).expect("scene compiles"));
    let (overlay, assets, mut session, renderer, mut caches, mut state) =
        load_host(scratch.path(), true, mods);

    let _ = state.enter_field(&session);
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }
    assert!(state.is_synced_with(&session));
    let baseline = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("synced field composes");

    // Positive control: empty `observe_events` with unchanged CRAM is a true
    // no-op observation and preserves frame reuse.
    let _ = state.observe_events(&session, &[]);
    assert!(state.is_synced_with(&session));
    assert_eq!(
        renderer
            .compose_frame(
                &state,
                &mut caches,
                &session,
                &overlay,
                RenderOptions::default(),
            )
            .expect("no-op observe_events preserves synced frame"),
        baseline
    );

    // Positive control: no-op conditional mutators (`abort_battle` out of
    // battle, invalid shop counter, unavailable world map) preserve stamp/sync.
    session.abort_battle();
    assert!(!session.open_shop_counter(usize::MAX));
    assert!(!session.open_world_map());
    assert!(state.is_synced_with(&session));
    assert_eq!(
        renderer
            .compose_frame(
                &state,
                &mut caches,
                &session,
                &overlay,
                RenderOptions::default(),
            )
            .expect("no-op mutators preserve synced frame"),
        baseline
    );

    // Negative 1: unobserved `open_camp_menu` mutates session without advancing
    // `main_frame_count` or CRAM revision; compose_frame and animated_field must refuse it.
    let mfc_before = session.main_frame_count();
    let cram_before = session.runtime().cram().revision;
    assert!(session.open_camp_menu());
    assert_eq!(session.main_frame_count(), mfc_before);
    assert_eq!(session.runtime().cram().revision, cram_before);
    assert!(!state.is_synced_with(&session));
    assert!(state.animated_field(&session).is_none());
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    // Ordinary observed camp composes and differs from field.
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(session.camp_view().is_some());
    assert!(state.is_synced_with(&session));
    let camp_frame = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("observed camp composes");
    assert_ne!(camp_frame, baseline);

    // Negative 2: unobserved early-return camp close leaves `main_frame_count`
    // unchanged and must still be refused.
    let mfc_before_close = session.main_frame_count();
    let _ = session.frame(Pad::new(Button::Cancel));
    assert!(session.camp_view().is_none());
    assert_eq!(session.main_frame_count(), mfc_before_close);
    assert!(!state.is_synced_with(&session));
    assert!(state.animated_field(&session).is_none());
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    // Missing a session output invalidates the retained presentation history.
    // Require a fresh field entry before accepting more observations.
    assert!(
        !state
            .step(&mut session, Pad::NEUTRAL, &assets)
            .errors
            .is_empty()
    );
    assert!(!state.is_synced_with(&session));
    let _ = state.enter_field(&session);
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(state.is_synced_with(&session));
    renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("re-observed field composes");

    // Negative 3: unobserved direct debug mutations (`debug_set_rng_seed`,
    // `debug_start_event`, `debug_encounter_entry`, `abort_battle`, `start_title`,
    // `set_save_store`) invalidate the snapshot immediately.
    session.debug_set_rng_seed(0x1357_2468);
    assert!(!state.is_synced_with(&session));
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(state.is_synced_with(&session));
    assert!(session.debug_start_event(0x9030));
    assert!(!state.is_synced_with(&session));
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));
    // Standalone `start_debug_scene` without a following observed tick must remain unsynced.
    let _ = state.start_debug_scene(&session, 0x9030);
    assert!(!state.is_synced_with(&session));
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));
    for _ in 0..8 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }
    assert!(!session.runtime().scene_active());
    assert!(state.is_synced_with(&session));

    // Negative 4: non-empty `observe_events` mutates presentation outside a full
    // tick and clears `last_observed` even when `session` itself did not change.
    let _ = state.observe_events(&session, &[RuntimeEvent::SceneEnded]);
    assert!(!state.is_synced_with(&session));
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(state.is_synced_with(&session));

    // Negative 5: unobserved `debug_encounter_entry` and `abort_battle` invalidate sync.
    let ev = session.debug_encounter_entry(0x0000);
    assert!(!state.is_synced_with(&session));
    let _ = state.observe_events(&session, &[ev]);
    assert!(!state.is_synced_with(&session));
    for _ in 0..240 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
        if session.battle_active() && state.battle_active() && !state.stage().loading() {
            break;
        }
    }
    assert!(session.battle_active());
    assert!(state.is_synced_with(&session));
    assert!(state.observed_battle(&session).is_some());
    session.abort_battle();
    assert!(!state.is_synced_with(&session));
    assert!(state.observed_battle(&session).is_none());
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    // The first complete field observation after an external abort must
    // close the old stage and expose the recovered field.
    assert_eq!(
        state.driver(Some(&session)),
        psiv_frame::battle::stage::BattleDriver::Field,
        "the shell must advance the field instead of a static fixture"
    );
    let effects = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(effects.battle.closed);
    assert!(!state.stage().active());
    assert!(state.is_synced_with(&session));
    renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("the next field step after abort composes");

    // Negative 6: standalone `observe_battle_frame` clears `last_observed`
    // until a following observed tick runs.
    let start = session.debug_battle(0);
    assert!(!state.is_synced_with(&session));
    let _ = state.observe_battle_frame(&assets, &session, start);
    assert!(!state.is_synced_with(&session));
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));
    session.abort_battle();
    let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    assert!(state.is_synced_with(&session));

    // Negative 7: unobserved `set_save_store` and mismatched `reload_pack`
    // (`on_title = true` while on field) refuse composition.
    let save_dir = psiv_testkit::scratch_dir("compose-freshness-saves");
    session.set_save_store(psiv_runtime::SaveStore::new(&save_dir));
    assert!(!state.is_synced_with(&session));
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    let _ = state.reload_pack(&session, true, &overlay, Stage::default());
    assert!(
        !state.is_synced_with(&session),
        "mismatched on_title in reload_pack must not bind a stale snapshot"
    );
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    // Negative 8: unobserved `start_title` and `set_stage` refuse composition.
    let _ = state.reload_pack(&session, false, &overlay, Stage::default());
    assert!(state.is_synced_with(&session));
    let _ = session.start_title();
    assert!(!state.is_synced_with(&session));
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    let _ = state.reload_pack(&session, true, &overlay, Stage::default());
    assert!(state.is_synced_with(&session));
    state.set_stage(Stage::default());
    assert!(!state.is_synced_with(&session));
}

#[test]
fn swapped_sessions_and_rebound_reload_pack_controls() {
    let scratch = build_synthetic_pack(false);
    let (overlay, assets, mut session_a, renderer, mut caches, mut state_a) =
        load_host(scratch.path(), false, BTreeMap::new());
    let (_, _, mut session_same, _, _, _) = load_host(scratch.path(), false, BTreeMap::new());
    let (_, _, mut session_diff, _, _, _) = load_host(scratch.path(), false, BTreeMap::new());

    let _ = state_a.enter_field(&session_a);
    for _ in 0..20 {
        let _ = state_a.step(&mut session_a, Pad::NEUTRAL, &assets);
        let _ = session_same.frame(Pad::NEUTRAL);
        // Diverge content (party walks south) while keeping the exact same frame count!
        let _ = session_diff.frame(Pad::new(Button::Down));
    }
    assert_eq!(
        session_a.main_frame_count(),
        session_same.main_frame_count()
    );
    assert_eq!(
        session_a.main_frame_count(),
        session_diff.main_frame_count()
    );
    assert_ne!(
        session_a.runtime().state().cell(),
        session_diff.runtime().state().cell(),
        "diverged session must hold different field state at the same tick"
    );
    assert!(state_a.is_synced_with(&session_a));
    renderer
        .compose_frame(
            &state_a,
            &mut caches,
            &session_a,
            &overlay,
            RenderOptions::default(),
        )
        .expect("original session composes");

    // Swapped session with identical content at the same tick is refused.
    assert!(!state_a.is_synced_with(&session_same));
    assert!(state_a.animated_field(&session_same).is_none());
    assert!(matches!(
        renderer.compose_frame(
            &state_a,
            &mut caches,
            &session_same,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    // Swapped session with different content at the same tick is refused.
    assert!(!state_a.is_synced_with(&session_diff));
    assert!(state_a.animated_field(&session_diff).is_none());
    assert!(matches!(
        renderer.compose_frame(
            &state_a,
            &mut caches,
            &session_diff,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    // Unobserved hot-reload rebuild (`snapshot_sram_bytes` -> `from_slot_bytes`)
    // creates a foreign Session that must be refused until `reload_pack` rebinds.
    let sram = session_a.snapshot_sram_bytes().expect("snapshot encodes");
    let reloaded_data = GameData::load(scratch.path()).expect("pack data loads");
    let reloaded = Session::start(reloaded_data)
        .from_slot_bytes(&sram, 0)
        .expect("snapshot restores");
    assert!(!state_a.is_synced_with(&reloaded));
    assert!(matches!(
        renderer.compose_frame(
            &state_a,
            &mut caches,
            &reloaded,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    // Rebinding via `reload_pack` accepts the reloaded session and rejects the old one.
    let _ = state_a.reload_pack(&reloaded, false, &overlay, Stage::default());
    assert!(state_a.is_synced_with(&reloaded));
    assert!(!state_a.is_synced_with(&session_a));
    renderer
        .compose_frame(
            &state_a,
            &mut caches,
            &reloaded,
            &overlay,
            RenderOptions::default(),
        )
        .expect("rebound reloaded session composes");
    assert!(matches!(
        renderer.compose_frame(
            &state_a,
            &mut caches,
            &session_a,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    // Reusing the exact same storage slot for a replacement session must also be refused.
    let mut slot = reloaded;
    assert!(state_a.is_synced_with(&slot));
    slot = session_same;
    assert!(!state_a.is_synced_with(&slot));
    assert!(matches!(
        renderer.compose_frame(
            &state_a,
            &mut caches,
            &slot,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));
}

#[test]
fn repeated_skipped_draws_move_semantics_and_qol_setters_stay_valid() {
    let scratch = build_synthetic_pack(false);
    let (overlay, assets, mut session_a, renderer, mut caches_a, mut state_a) =
        load_host(scratch.path(), false, BTreeMap::new());
    let (_, assets_b, mut session_b, _, mut caches_b, mut state_b) =
        load_host(scratch.path(), false, BTreeMap::new());

    let _ = state_a.enter_field(&session_a);
    let _ = state_b.enter_field(&session_b);

    // Non-presentation QoL settings and input latches (Godot `sync_qol_settings`
    // on boot / Options UI) must not invalidate the observed frame.
    session_a.set_text_speed(psiv_data::TextSpeed::Fast);
    session_a.set_battle_rng(psiv_core::BattleRngMode::Fair);
    session_a.set_scene_dialogue_autoclose(false);
    session_a.set_title_autostart(false);
    session_a.block_accept();
    assert!(state_a.is_synced_with(&session_a));
    let boot_draw = renderer
        .compose_frame(
            &state_a,
            &mut caches_a,
            &session_a,
            &overlay,
            RenderOptions::default(),
        )
        .expect("QoL setters preserve synced boot frame");

    // Repeated draws are bit-identical and leave sync intact.
    let boot_repeat = renderer
        .compose_frame(
            &state_a,
            &mut caches_a,
            &session_a,
            &overlay,
            RenderOptions::default(),
        )
        .expect("repeated draw composes");
    assert_eq!(boot_draw, boot_repeat);

    // Move semantics: stack move, heap boxing, and Option wrapping preserve stamp/sync.
    let moved_session = session_a;
    let moved_state = state_a;
    assert!(moved_state.is_synced_with(&moved_session));
    let after_stack_move = renderer
        .compose_frame(
            &moved_state,
            &mut caches_a,
            &moved_session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("stack-moved session composes");
    assert_eq!(after_stack_move, boot_draw);

    let boxed_session = Box::new(moved_session);
    let boxed_state = Box::new(moved_state);
    assert!(boxed_state.is_synced_with(&boxed_session));
    let after_box_move = renderer
        .compose_frame(
            &boxed_state,
            &mut caches_a,
            &boxed_session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("heap-moved session composes");
    assert_eq!(after_box_move, boot_draw);

    let mut opt_session = Some(*boxed_session);
    let mut opt_state = Some(*boxed_state);
    assert!(
        opt_state
            .as_ref()
            .unwrap()
            .is_synced_with(opt_session.as_ref().unwrap())
    );

    // Skipped vs every-tick draws across field -> camp open -> camp close -> field.
    let sequence = [
        Pad::NEUTRAL,
        Pad::NEUTRAL,
        Pad::new(Button::Camp),
        Pad::NEUTRAL,
        Pad::new(Button::Cancel),
        Pad::NEUTRAL,
        Pad::NEUTRAL,
    ];
    for pad in sequence {
        let _ = opt_state
            .as_mut()
            .unwrap()
            .step(opt_session.as_mut().unwrap(), pad, &assets);
        let _ = state_b.step(&mut session_b, pad, &assets_b);
        let _ = renderer
            .compose_frame(
                opt_state.as_ref().unwrap(),
                &mut caches_a,
                opt_session.as_ref().unwrap(),
                &overlay,
                RenderOptions::default(),
            )
            .expect("every-tick draw succeeds across camp open/close");
    }

    let final_a = renderer
        .compose_frame(
            opt_state.as_ref().unwrap(),
            &mut caches_a,
            opt_session.as_ref().unwrap(),
            &overlay,
            RenderOptions::default(),
        )
        .expect("final draw A succeeds");
    let final_b = renderer
        .compose_frame(
            &state_b,
            &mut caches_b,
            &session_b,
            &overlay,
            RenderOptions::default(),
        )
        .expect("final draw B succeeds");
    assert_eq!(
        final_a, final_b,
        "skipped draws across camp open/close must match every-tick draws bit-for-bit"
    );
}

#[test]
fn battle_fixture_freshness_rejects_swaps_and_mutations_and_allows_moves() {
    use psiv_frame::battle::setup::BattleSetup;
    use psiv_runtime::BattleStart;

    let scratch = build_synthetic_pack(false);
    let (overlay, assets, mut session, renderer, mut caches, mut state) =
        load_host(scratch.path(), true, BTreeMap::new());
    let (_, _, mut foreign_session, _, _, _) = load_host(scratch.path(), true, BTreeMap::new());
    let files = BattleFiles::load_overlay(&overlay).expect("battle files load");

    let _ = state.enter_field(&session);
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
        let _ = foreign_session.frame(Pad::NEUTRAL);
    }

    // 1. Static battle fixture (`begin_battle_fixture` + `advance_battle_fixture`):
    let setup =
        BattleSetup::from_start(&files, session.runtime(), BattleStart::Encounter(0)).unwrap();
    let static_view = setup.command_idle_view();

    state
        .begin_battle_fixture(&assets, Some(&session), &setup, static_view)
        .expect("static fixture binds");
    let tick0 = renderer
        .compose_frame(
            &state,
            &mut caches,
            &session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("static fixture tick 0 composes");
    assert_eq!(
        renderer
            .compose_frame(
                &state,
                &mut caches,
                &session,
                &overlay,
                RenderOptions::default(),
            )
            .expect("static fixture repeat draw composes"),
        tick0
    );

    // Moved session stays valid for static fixture.
    let mut moved_session = session;
    assert_eq!(
        renderer
            .compose_frame(
                &state,
                &mut caches,
                &moved_session,
                &overlay,
                RenderOptions::default(),
            )
            .expect("moved session composes static fixture"),
        tick0
    );

    // Swapped foreign session at identical tick is refused on static fixture.
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &foreign_session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    // Advance static fixture cleanly, then mutate bound session behind state's back.
    let token = state.begin_tick(None);
    let _ = state.advance_battle_fixture(token, Some(&moved_session), &assets);
    renderer
        .compose_frame(
            &state,
            &mut caches,
            &moved_session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("static fixture tick 1 composes");
    assert!(moved_session.open_camp_menu());
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &moved_session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    // 2. Session-backed battle fixture (`begin_session_battle_fixture`):
    let _ = moved_session.frame(Pad::new(Button::Cancel));
    let _ = state.enter_field(&moved_session);
    let mut override_setup = setup;
    override_setup.map_id = moved_session.runtime().map_id().0.wrapping_add(7);
    let start_frame = moved_session.debug_battle(0);
    let _ = foreign_session.debug_battle(0);

    state
        .begin_session_battle_fixture(&assets, &moved_session, &override_setup, start_frame)
        .expect("session fixture binds");
    let sess0 = renderer
        .compose_frame(
            &state,
            &mut caches,
            &moved_session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("session fixture tick 0 composes");

    // Moving the session preserves session-fixture sync.
    let mut boxed_session = Box::new(moved_session);
    assert_eq!(
        renderer
            .compose_frame(
                &state,
                &mut caches,
                &boxed_session,
                &overlay,
                RenderOptions::default(),
            )
            .expect("boxed session composes session fixture"),
        sess0
    );

    // Foreign session running the exact same battle window at the same tick is refused.
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &foreign_session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));

    // Ordinary observed step advances cleanly; unobserved direct mutation is refused.
    let _ = state.step(&mut boxed_session, Pad::NEUTRAL, &assets);
    renderer
        .compose_frame(
            &state,
            &mut caches,
            &boxed_session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("observed session fixture step composes");
    boxed_session.debug_set_rng_seed(0xCAFE_BABE);
    assert!(matches!(
        renderer.compose_frame(
            &state,
            &mut caches,
            &boxed_session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));
}
