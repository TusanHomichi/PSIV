use super::*;

#[test]
fn live_cram_palette_and_above_windows_reduce_flashes_perturbations() {
    let scratch = build_synthetic_pack(false);
    // Walk into town or test CRAM transition colour directly through compose_frame
    // using a scripted dialogue scene + camp menu + encounter battle entry.
    let script = "\
scene 0x9010\n\
init_vram\n\
panel_create 0x0001\n\
dma_planes\n\
wait 5\n\
end\n";
    let program = parse_scene_script(script).expect("scene compiles");
    let mut mods = BTreeMap::new();
    mods.insert(0x9010, program);

    let (overlay, assets, mut session, renderer, mut caches, mut state) =
        load_host(scratch.path(), true, mods);
    let _ = state.enter_field(&session);
    for _ in 0..20 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }

    // Start battle encounter -> verify AboveWindows white Screen renders in
    // Retail (opaque white) vs ReduceFlashes (attenuated luma), then transitions
    // seamlessly into loading -> active battle through the single compose_frame!
    let ev = session.debug_encounter_entry(0x0000);
    let _ = state.observe_events(&session, &[ev]);

    let mut saw_screen = false;
    let mut saw_loading = false;
    let mut saw_battle = false;
    for _ in 0..240 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
        let retail = renderer
            .compose_frame(
                &state,
                &mut caches,
                &session,
                &overlay,
                RenderOptions::default(),
            )
            .expect("compose_frame handles entry -> loading -> battle");
        if session.runtime().battle_entry_screen().is_some() && !state.battle_active() {
            saw_screen = true;
            retail.covered(FULL).unwrap();
            let word = session.runtime().battle_entry_screen().unwrap();
            let rgb = cram_rgb(word);
            assert_eq!(retail.pixel(160, 112), Some(rgb));
            let reduced = renderer
                .compose_frame(
                    &state,
                    &mut caches,
                    &session,
                    &overlay,
                    RenderOptions {
                        style: PresentationStyle::ReduceFlashes,
                        debug_camp_receipt: None,
                    },
                )
                .expect("reduced above-windows composes");
            let expected_rgba =
                f32_rgba_to_u8(cram_transition_color(rgb, PresentationStyle::ReduceFlashes));
            if expected_rgba[3] < 255 {
                assert_ne!(
                    reduced.pixel(10, 10),
                    Some(rgb),
                    "bright white screen must attenuate under ReduceFlashes"
                );
            }
        } else if state.stage().loading() {
            saw_loading = true;
            retail.covered(FULL).unwrap();
        } else if state.battle_active() {
            saw_battle = true;
            retail.covered(FULL).unwrap();
            break;
        }
    }
    assert!(saw_screen, "observed pre-load AboveWindows entry screen");
    assert!(saw_loading, "observed battle loading through compose_frame");
    assert!(saw_battle, "observed active battle through compose_frame");

    // Also verify Title mode composes through compose_frame and refuses
    // unobserved title advances!
    let data = GameData::load(scratch.path()).unwrap();
    let mut title_session = Session::start(data).power_on().unwrap();
    let mut title_state = PresentationState::default();
    let _ = title_state.enter_field(&title_session);
    for _ in 0..5 {
        let _ = title_state.step(&mut title_session, Pad::NEUTRAL, &assets);
    }
    let title_frame = renderer
        .compose_frame(
            &title_state,
            &mut caches,
            &title_session,
            &overlay,
            RenderOptions::default(),
        )
        .expect("title composes through compose_frame");
    title_frame.covered(FULL).unwrap();
    assert_eq!(
        renderer
            .compose_frame(
                &title_state,
                &mut caches,
                &title_session,
                &overlay,
                RenderOptions::default(),
            )
            .unwrap(),
        title_frame
    );
    // Negative control: advancing title without observing is refused even though
    // main_frame_count stays 0!
    let _ = title_session.frame(Pad::new(Button::Down));
    assert!(matches!(
        renderer.compose_frame(
            &title_state,
            &mut caches,
            &title_session,
            &overlay,
            RenderOptions::default(),
        ),
        Err(Unsupported::Stage(_))
    ));
}

#[test]
fn missed_dma_frame_cannot_be_hidden_by_a_later_wait_frame() {
    let scratch = build_synthetic_pack(true);
    let mods = BTreeMap::from([(0x9020, parse_scene_script(PANEL_SCENE).unwrap())]);
    let (overlay, assets, mut session, renderer, mut caches, mut state) =
        load_host(scratch.path(), false, mods);
    let _ = state.enter_field(&session);
    for _ in 0..80 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
    }
    assert!(session.debug_start_event(0x9020));
    let _ = state.start_debug_scene(&session, 0x9020);
    let mut discarded_dma = false;
    for _ in 0..120 {
        let token = state.begin_tick(Some(session.activity()));
        let frame = session.frame(Pad::NEUTRAL);
        if state.panels().visible() == [1, 2]
            && frame.events.iter().any(|e| {
                matches!(
                    e,
                    RuntimeEvent::ScenePresentation {
                        op: SceneOp::DmaPlanes,
                        ..
                    }
                )
            })
        {
            token.finish_without_frame();
            discarded_dma = true;
            break;
        }
        let effects = state.observe_frame(token, &session, frame, &assets);
        assert!(effects.errors.is_empty(), "{:?}", effects.errors);
    }
    assert!(discarded_dma, "the second panel transfer must run");
    // Dropping the presenter cannot erase the missing output. An implicit
    // bind is valid only at the start of the session's output sequence.
    let before = session.state_stamp();
    let mut fresh = PresentationState::default();
    assert!(fresh.configure_manifest(&overlay).is_empty());
    assert!(
        !fresh
            .step(&mut session, Pad::NEUTRAL, &assets)
            .errors
            .is_empty()
    );
    assert_eq!(before, session.state_stamp());
    assert!(!fresh.is_synced_with(&session));
    assert!(!fresh.observe_events(&session, &[]).errors.is_empty());
    assert!(!fresh.is_synced_with(&session));
    // Neither an empty fixture tick nor an explicit reset can reproduce the
    // unobserved VRAM transfer while the scene is still waiting.
    assert!(session.runtime().scene_active());
    let mut restarted = PresentationState::default();
    let _ = restarted.enter_field(&session);
    let mut reloaded = PresentationState::default();
    let _ = reloaded.reload_pack(&session, false, &overlay, Stage::default());
    observe_synthetic_frame(&mut state, &session, &assets, RuntimeFrame::default());
    assert_eq!(
        [
            state.is_synced_with(&session),
            restarted.is_synced_with(&session),
            reloaded.is_synced_with(&session),
        ],
        [false; 3],
        "synthetic tick, field entry and reload must all refuse the gap"
    );
    for incomplete in [&state, &restarted, &reloaded] {
        assert!(matches!(
            renderer.compose_frame(
                incomplete,
                &mut caches,
                &session,
                &overlay,
                RenderOptions::default()
            ),
            Err(Unsupported::Stage(_))
        ));
    }
    let token = state.begin_tick(Some(session.activity()));
    let wait = session.frame(Pad::NEUTRAL);
    assert!(wait.events.is_empty());
    let rejected = state.observe_frame(token, &session, wait, &assets);
    assert!(!rejected.errors.is_empty());
    assert!(!state.is_synced_with(&session));
    for incomplete in [&mut restarted, &mut reloaded] {
        assert!(
            !incomplete
                .step(&mut session, Pad::NEUTRAL, &assets)
                .errors
                .is_empty()
        );
        assert!(!incomplete.is_synced_with(&session));
    }
    let before = session.state_stamp();
    assert!(
        !state
            .step(&mut session, Pad::NEUTRAL, &assets)
            .errors
            .is_empty()
    );
    assert_eq!(before, session.state_stamp());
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
    // Re-enter from a settled field with no retained panel history.
    for _ in 0..80 {
        let _ = session.frame(Pad::NEUTRAL);
    }
    let _ = state.enter_field(&session);
    assert!(state.panels().visible().is_empty());
    assert!(
        state
            .step(&mut session, Pad::NEUTRAL, &assets)
            .errors
            .is_empty()
    );
    assert!(state.is_synced_with(&session));
}

const PANEL_SCENE: &str = "\
scene 0x9020\n\
init_vram\n\
panel_create 0x0001\n\
panel_create 0x0002\n\
dma_planes\n\
fade_in\n\
wait 4\n\
panel_create 0x0004\n\
dma_planes\n\
wait 4\n\
end\n";

#[test]
fn live_cram_recolors_backdrop_panels_and_picture_and_honors_palette_perturbations() {
    let scratch = build_synthetic_pack(true);
    let program = parse_scene_script(PANEL_SCENE).expect("live CRAM scene compiles");
    let mut mods = BTreeMap::new();
    mods.insert(0x9020, program);

    let (overlay, assets, mut session, renderer, mut caches, mut state) =
        load_host(scratch.path(), false, mods);
    let _ = state.enter_field(&session);

    // Wait for the sandbox town's live CRAM shadow to settle.
    for _ in 0..80 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
        if session.runtime().cram().live && session.runtime().cram().words[0] == 0x0222 {
            break;
        }
    }
    assert!(session.runtime().cram().live, "lit sandbox activates CRAM");

    assert!(session.debug_start_event(0x9020));
    let _ = state.start_debug_scene(&session, 0x9020);

    let mut saw_before = None;
    let mut saw_after = None;
    for _ in 0..120 {
        let _ = state.step(&mut session, Pad::NEUTRAL, &assets);
        if !session.runtime().cram().display {
            // While display is off during InitVramAndCram, display_off (z=1002)
            // fills all 320x224 pixels with live CRAM[0].
            let off = renderer
                .compose_frame(
                    &state,
                    &mut caches,
                    &session,
                    &overlay,
                    RenderOptions::default(),
                )
                .expect("display_off composes");
            off.covered(FULL).unwrap();
            assert_eq!(
                off.pixel(15, 15),
                Some(cram_rgb(session.runtime().cram().words[0]))
            );
            continue;
        }
        if state.panels().visible().starts_with(&[1, 2]) {
            let drawn = renderer
                .compose_frame(
                    &state,
                    &mut caches,
                    &session,
                    &overlay,
                    RenderOptions::default(),
                )
                .expect("live CRAM panels compose");
            drawn.covered(FULL).unwrap();
            let words = &session.runtime().cram().words;
            assert_eq!(
                drawn.pixel(0, 0),
                Some(cram_rgb(words[0])),
                "CRAM[0] backdrop tracks live fade"
            );
            assert_eq!(
                drawn.pixel(15, 15),
                Some(cram_rgb(words[1])),
                "panel 1 line 0 tracks live CRAM"
            );
            assert_eq!(
                drawn.pixel(50, 30),
                Some(cram_rgb(words[18])),
                "panel 2 line 1 tracks live CRAM"
            );
            if words[0] == 0x0444
                && words[1] == 0x000E
                && words[18] == 0x00E0
                && saw_before.is_none()
            {
                saw_before = Some(drawn);
            } else if words[0] == 0x0888
                && words[1] == 0x00EE
                && words[18] == 0x00E0
                && saw_after.is_none()
            {
                saw_after = Some(drawn);
                break;
            }
        }
    }
    assert!(
        saw_before.is_some(),
        "reached initial live CRAM panel plateau"
    );
    assert!(
        saw_after.is_some(),
        "reached perturbed live CRAM panel plateau"
    );
    assert_ne!(saw_before, saw_after);
}
